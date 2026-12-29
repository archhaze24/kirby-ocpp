//! What the connector and EVSE cards show, read from the `state` of `GET /v1/stations/{id}`.
//! The reader is forgiving: a key it does not find is an unknown value, never an error, because
//! the state follows the station's model and protocol.

use serde_json::Value;

use super::features::{self, Features};
use crate::steps::table::Proto;

/// The link to the CSMS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Link {
    Connected,
    Connecting,
    /// Waiting to reconnect; `attempt` is the number of the next attempt.
    Backoff(u64),
    #[default]
    Disconnected,
}

impl Link {
    pub fn is_connected(&self) -> bool {
        *self == Link::Connected
    }

    /// The link in words.
    pub fn label(&self) -> String {
        match self {
            Link::Connected => "Connected".to_owned(),
            Link::Connecting => "Connecting".to_owned(),
            Link::Backoff(attempt) => format!("Reconnecting (attempt {attempt})"),
            Link::Disconnected => "Disconnected".to_owned(),
        }
    }
}

/// A transaction as the card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tx {
    pub id: String,
    /// `active`, `pending_start` or `stopping` (1.6); the charging state (2.x).
    pub phase: String,
    pub token: Option<String>,
    pub energy_wh: Option<u64>,
    pub started_at: Option<String>,
}

impl Tx {
    /// Whether the station is ending this transaction.
    pub fn is_stopping(&self) -> bool {
        self.phase == "stopping"
    }
}

/// A connector (1.6) or an EVSE (2.x).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Unit {
    pub number: u32,
    pub status: String,
    pub ev_connected: bool,
    /// Whether the EV accepts power, even before plugging in (2.x).
    pub ev_ready: Option<bool>,
    /// Battery swap slots refuse cables even when the slot is empty.
    pub swap_slot: bool,
    /// State of a removable cable at the station end. Fixed cables have no socket.
    pub socket_cable: Option<String>,
    pub faulted: bool,
    pub error_code: Option<String>,
    pub tx: Option<Tx>,
    pub authorization: Option<String>,
    pub connect_by: Option<String>,
    pub meter_wh: u64,
    pub soc: Option<u8>,
    /// Power the charging profiles allow (2.x), in watts.
    pub offered_w: Option<f64>,
    /// 2.x: the connectors of the EVSE with their statuses.
    pub connectors: Vec<(u32, String)>,
    pub reservation: Option<String>,
    /// 2.1 V2X: the operation mode of the running transaction.
    pub operation_mode: Option<String>,
    /// 2.x: the power of the EVSE in watts, below 0 while the EV gives energy back.
    pub power_w: f64,
    /// 2.1 V2X: the export register (energy the EVs gave back), Wh.
    pub export_wh: u64,
    /// ISO 15118: the answer of the CSMS to the charging needs of the transaction.
    pub ev_needs: Option<String>,
    /// The currency of the cost of the transaction, when known.
    pub currency: Option<String>,
    pub total_cost: Option<f64>,
    pub final_cost: Option<String>,
    pub tariff_id: Option<String>,
    /// Driver, payment or CSMS limits in force on an OCPP 2.1 transaction.
    pub transaction_limits: Option<String>,
    pub limit_reached: Option<String>,
    /// 2.1: the card payment of the integrated terminal on this EVSE.
    pub card: Option<CardPayment>,
    /// 2.1: the QR code URL or the web payment hold of this EVSE.
    pub web_payment: Option<WebPayment>,
    /// 2.1 battery swap: the battery in this slot.
    pub battery: Option<Battery>,
}

impl Unit {
    pub fn payment_held(&self) -> bool {
        self.web_payment
            .as_ref()
            .is_some_and(|p| p.held_until.is_some())
    }
}

/// A card payment not settled yet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardPayment {
    pub psp_ref: String,
    /// The amount reserved on the card.
    pub amount: f64,
    /// Authorized by the CSMS (`AuthorizeDirectPayment`) rather than by the terminal.
    pub by_csms: bool,
}

/// The web payment state of an EVSE.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebPayment {
    pub url: Option<String>,
    pub url_valid_until: Option<String>,
    /// Local starts are held until then.
    pub held_until: Option<String>,
}

/// A battery in a swap slot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Battery {
    pub serial: String,
    pub soc: u64,
    pub soh: u64,
    pub capacity_wh: u64,
    /// Charged and ready to hand out.
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub link: Link,
    pub powered_off: bool,
    pub master_pass_evses: Vec<u32>,
    pub master_pass_enabled: bool,
    pub registration: Option<String>,
    pub heartbeat_secs: Option<u64>,
    pub last_heartbeat: Option<String>,
    /// Why the automatic reconnect ended.
    pub reconnect_stopped: Option<String>,
    /// Messages waiting for a connection.
    pub queued: u64,
    pub units: Vec<Unit>,
    /// 2.x: network profiles, certificates, DER, event streams, payments and battery swap.
    pub features: Features,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn link(value: &Value) -> Link {
    match value["state"].as_str() {
        Some("connected") => Link::Connected,
        Some("connecting") => Link::Connecting,
        Some("backoff") => Link::Backoff(value["attempt"].as_u64().unwrap_or(1)),
        _ => Link::Disconnected,
    }
}

/// The number inside an externally tagged id: `{"csms": 5}` is `5`, `{"local": 3}` is `local 3`.
fn tx_id_1_6(value: &Value) -> String {
    if let Some(number) = value["csms"].as_i64() {
        number.to_string()
    } else if let Some(number) = value["local"].as_u64() {
        format!("local {number}")
    } else {
        text(value).unwrap_or_default()
    }
}

fn transaction_limits(limit: &Value, currency: Option<&str>) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(wh) = limit["max_energy_wh"].as_f64() {
        parts.push(format!("{wh} Wh"));
    }
    if let Some(seconds) = limit["max_time_s"].as_i64() {
        parts.push(format!("{seconds} s"));
    }
    if let Some(cost) = limit["max_cost"].as_f64() {
        parts.push(format!("cost {}", money(cost, currency)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn unit_1_6(connector: &Value) -> Unit {
    let tx = &connector["transaction"];
    let phase = tx["state"].as_str().unwrap_or("idle");
    let meter_wh = connector["meter_wh"].as_u64().unwrap_or(0);
    let tx = (phase != "idle").then(|| Tx {
        id: tx_id_1_6(&tx["tx_id"]),
        phase: phase.to_owned(),
        token: text(&tx["id_tag"]),
        energy_wh: tx["meter_start_wh"]
            .as_u64()
            .map(|start| meter_wh.saturating_sub(start))
            .filter(|_| phase != "stopping"),
        started_at: text(&tx["started_at"]),
    });
    let status = connector["status"].as_str().unwrap_or("Unavailable");
    let error_code = text(&connector["error_code"]).filter(|code| code != "NoError");
    Unit {
        number: u32::try_from(connector["id"].as_u64().unwrap_or(0)).unwrap_or(0),
        status: status.to_owned(),
        ev_connected: connector["ev_connected"].as_bool().unwrap_or(false),
        faulted: status == "Faulted",
        error_code,
        tx,
        meter_wh,
        soc: connector["ev_soc"]
            .as_u64()
            .and_then(|soc| u8::try_from(soc).ok()),
        offered_w: None,
        connectors: Vec::new(),
        reservation: text(&connector["reservation"]["id_tag"]),
        ..Unit::default()
    }
}

fn unit_2_x(evse: &Value) -> Unit {
    let connectors: Vec<(u32, String)> = evse["connectors"].as_array().map_or_default(|list| {
        list.iter()
            .map(|c| {
                (
                    u32::try_from(c["id"].as_u64().unwrap_or(0)).unwrap_or(0),
                    c["status"].as_str().unwrap_or("Unavailable").to_owned(),
                )
            })
            .collect()
    });
    let list = evse["connectors"].as_array().cloned().unwrap_or_default();
    let faulted = list.iter().any(|c| c["fault"].as_bool().unwrap_or(false));
    let ev_connected = list
        .iter()
        .any(|c| c["ev_connected"].as_bool().unwrap_or(false));
    let socket_cable = list.first().and_then(|c| text(&c["socket_cable"]));
    let status = if evse["operative"].as_bool() == Some(false) {
        "Unavailable".to_owned()
    } else if faulted {
        "Faulted".to_owned()
    } else {
        connectors
            .iter()
            .map(|(_, status)| status.as_str())
            .find(|status| *status != "Available")
            .unwrap_or("Available")
            .to_owned()
    };
    let tx = &evse["transaction"];
    let tx = tx.is_object().then(|| Tx {
        id: text(&tx["transaction_id"]).unwrap_or_default(),
        phase: text(&tx["charging_state"]).unwrap_or_default(),
        token: text(&tx["id_token"]),
        energy_wh: tx["energy_wh"].as_u64(),
        started_at: text(&tx["started_at"]),
    });
    let currency = text(&evse["cost_currency"]).filter(|c| !c.is_empty());
    let previous = &evse["last_transaction"];
    let final_cost = previous["total_cost"]
        .as_f64()
        .filter(|_| tx.is_none())
        .map(|amount| money(amount, previous["cost_currency"].as_str()));
    Unit {
        number: u32::try_from(evse["id"].as_u64().unwrap_or(0)).unwrap_or(0),
        status,
        ev_connected,
        authorization: evse["pending_authorization"]["id_token"]
            .as_str()
            .map(
                |token| match evse["pending_authorization"]["remote_start_id"].as_i64() {
                    Some(id) => format!("Remote start #{id} for {token}"),
                    None => format!("Authorized token {token}"),
                },
            ),
        connect_by: text(&evse["pending_authorization"]["expires_at"]),
        ev_ready: evse["ev_ready"].as_bool(),
        socket_cable,
        faulted,
        error_code: None,
        tx,
        meter_wh: evse["meter_wh"].as_u64().unwrap_or(0),
        soc: evse["ev_soc"]
            .as_u64()
            .and_then(|soc| u8::try_from(soc).ok()),
        offered_w: evse["offered_w"].as_f64(),
        connectors,
        reservation: text(&evse["reservation"]["id_token"]),
        operation_mode: text(&evse["operation_mode"]).filter(|m| !m.is_empty()),
        power_w: evse["power_w"]
            .as_f64()
            .filter(|w| w.is_finite())
            .unwrap_or(0.0),
        export_wh: evse["export_wh"].as_u64().unwrap_or(0),
        ev_needs: text(&evse["ev_needs_status"]).filter(|s| !s.is_empty()),
        transaction_limits: transaction_limits(&evse["transaction_limit"], currency.as_deref()),
        limit_reached: text(&evse["limit_reached"]),
        total_cost: evse["total_cost"].as_f64(),
        final_cost,
        tariff_id: text(&evse["tariff_id"]),
        currency,
        ..Unit::default()
    }
}

/// The first entry of a station-level list that names EVSE `number`.
fn for_evse(list: &Value, number: u32) -> Option<&Value> {
    list.as_array()?
        .iter()
        .find(|entry| entry["evse"].as_u64() == Some(u64::from(number)))
}

/// Adds what the station keeps per EVSE outside the EVSE object: the card and web payments
/// and the battery of a swap slot.
fn attach_2_x(unit: &mut Unit, state: &Value) {
    unit.swap_slot = state["battery_swap"]["enabled"].as_bool() == Some(true);
    unit.card = for_evse(&state["payment"]["sessions"], unit.number).map(|s| CardPayment {
        psp_ref: text(&s["psp_ref"]).unwrap_or_default(),
        amount: s["authorized_amount"].as_f64().unwrap_or(0.0),
        by_csms: s["authorized_by_csms"].as_bool().unwrap_or(false),
    });
    unit.web_payment = for_evse(&state["payment"]["web_payments"], unit.number)
        .map(|w| WebPayment {
            url: text(&w["url"]).filter(|u| !u.is_empty()),
            url_valid_until: text(&w["url_valid_until"]),
            held_until: text(&w["held_until"]),
        })
        .filter(|w| w.url.is_some() || w.held_until.is_some());
    unit.battery = for_evse(&state["battery_swap"]["batteries"], unit.number).map(|b| Battery {
        serial: text(&b["serial"]).unwrap_or_default(),
        soc: b["soc"].as_u64().unwrap_or(0),
        soh: b["soh"].as_u64().unwrap_or(0),
        capacity_wh: b["capacity_wh"].as_u64().unwrap_or(0),
        ready: b["eligible"].as_bool().unwrap_or(false),
    });
}

/// Reads the state of a station of `proto`.
pub fn read(state: &Value, proto: Proto) -> Overview {
    let (list, queued) = if proto.is_v2() {
        (&state["evses"], state["queued_events"].as_u64())
    } else {
        (
            &state["connectors"],
            state["pending_offline_messages"].as_u64(),
        )
    };
    let master_pass_enabled = state["variables"].as_array().is_some_and(|vars| {
        vars.iter().any(|row| {
            row["component"] == "AuthCtrlr"
                && row["variable"] == "MasterPassGroupId"
                && row["value"].as_str().is_some_and(|group| !group.is_empty())
        })
    });
    let units = list.as_array().map_or_default(|list| {
        list.iter()
            .map(|unit| {
                if proto.is_v2() {
                    let mut read = unit_2_x(unit);
                    attach_2_x(&mut read, state);
                    read
                } else {
                    unit_1_6(unit)
                }
            })
            .collect()
    });
    Overview {
        link: link(&state["connection"]),
        powered_off: state["powered_off"].as_bool() == Some(true),
        master_pass_enabled,
        master_pass_evses: state["master_pass_evses"].as_array().map_or_default(|ids| {
            ids.iter()
                .filter_map(|id| u32::try_from(id.as_u64()?).ok())
                .filter(|id| *id != 0)
                .collect()
        }),
        registration: text(&state["registration"]),
        heartbeat_secs: state["heartbeat_interval_secs"].as_u64(),
        last_heartbeat: text(&state["last_heartbeat_at"]),
        reconnect_stopped: text(&state["reconnect_stopped"]),
        queued: queued.unwrap_or(0),
        units,
        features: if proto.is_v2() {
            features::read(state)
        } else {
            Features::default()
        },
    }
}

/// The CSS tone of a connector status: the part of the status name that decides the color.
pub fn status_tone(status: &str) -> &'static str {
    match status {
        "Available" => "ok",
        "Charging" | "Occupied" => "active",
        "Preparing" | "SuspendedEV" | "SuspendedEVSE" | "Finishing" => "busy",
        "Reserved" => "info",
        "Faulted" => "bad",
        "Unavailable" => "off",
        _ => "idle",
    }
}

/// Whole watt-hours as `12.34 kWh` (or the plain unit below 1000).
pub fn energy(wh: u64) -> String {
    if wh >= 1000 {
        #[allow(clippy::cast_precision_loss)]
        let kwh = wh as f64 / 1000.0;
        format!("{kwh:.2} kWh")
    } else {
        format!("{wh} Wh")
    }
}

/// [`energy`] as the number and its unit apart, for a large value with a small unit.
pub fn energy_parts(wh: u64) -> (String, &'static str) {
    if wh >= 1000 {
        #[allow(clippy::cast_precision_loss)]
        let kwh = wh as f64 / 1000.0;
        (format!("{kwh:.2}"), "kWh")
    } else {
        (wh.to_string(), "Wh")
    }
}

/// What a unit with a transaction is doing, in words, and its tone: the charging state of a 2.x
/// transaction, the connector status (or the transaction phase) in 1.6.
pub fn charge_state(proto: Proto, unit: &Unit) -> (String, &'static str) {
    let Some(tx) = &unit.tx else {
        return (unit.status.clone(), status_tone(&unit.status));
    };
    let state = if proto.is_v2() {
        tx.phase.as_str()
    } else {
        match tx.phase.as_str() {
            "pending_start" => "Starting",
            "stopping" => "Stopping",
            _ => unit.status.as_str(),
        }
    };
    let (words, tone) = match state {
        "Charging" => ("Charging", "active"),
        "SuspendedEV" => ("Suspended by the EV", "busy"),
        "SuspendedEVSE" => ("Suspended by the station", "busy"),
        "EVConnected" => ("EV connected, not charging", "busy"),
        "Idle" => ("Idle", "idle"),
        "Preparing" | "Starting" => ("Starting", "busy"),
        "Finishing" | "Stopping" => ("Stopping", "busy"),
        "Faulted" => ("Faulted", "bad"),
        other => (other, status_tone(other)),
    };
    (words.to_owned(), tone)
}

/// Whether the energy of a running transaction grows only by meter samples: without the EV
/// battery model (`--ev-battery-wh`) the station reports no SoC and its meter stands still.
/// The charging state of the running transaction, only when the status chip of the card does
/// not already say it (a 2.x EVSE is `Occupied` whatever the transaction does).
pub fn state_word(proto: Proto, unit: &Unit) -> Option<(String, &'static str)> {
    unit.tx.as_ref()?;
    let (words, tone) = charge_state(proto, unit);
    (words != unit.status).then_some((words, tone))
}

/// Whether the meter register belongs in the line of facts: always without a transaction,
/// and with one only when it differs from the energy of the transaction.
pub fn meter_in_meta(unit: &Unit) -> bool {
    unit.tx
        .as_ref()
        .is_none_or(|tx| tx.energy_wh != Some(unit.meter_wh))
}

/// The first available unit without an EV, authorization or payment hold.
pub fn free_unit(units: &[Unit]) -> Option<u32> {
    units
        .iter()
        .find(|u| {
            !u.ev_connected
                && u.tx.is_none()
                && !u.faulted
                && u.status == "Available"
                && u.authorization.is_none()
                && u.reservation.is_none()
                && u.card.is_none()
                && !u.payment_held()
        })
        .or_else(|| units.first())
        .map(|u| u.number)
}

pub fn running_unit(units: &[Unit]) -> Option<u32> {
    units
        .iter()
        .find(|u| u.tx.as_ref().is_some_and(|tx| !tx.is_stopping()))
        .map(|u| u.number)
}

/// Whether Present token is the leading action of the card: it starts a transaction, so it
/// leads only while none runs.
pub fn present_leads(unit: &Unit) -> bool {
    unit.tx.is_none()
        && unit.authorization.is_none()
        && !unit.payment_held()
        && unit.socket_cable.as_deref() != Some("lock_failed")
}

pub fn needs_meter_sample(unit: &Unit) -> bool {
    unit.tx.as_ref().is_some_and(|tx| !tx.is_stopping()) && unit.soc.is_none()
}

/// The line a unit without a transaction shows: what it is, or what to do next.
pub fn idle_hint(unit: &Unit) -> &'static str {
    if unit.faulted || unit.status == "Faulted" {
        "Faulted. Clear the fault to use it again."
    } else if unit.status == "Unavailable" {
        "Unavailable. It starts no transaction until it is available again."
    } else if unit.swap_slot {
        "Battery swap is on. This slot takes a battery."
    } else if unit.socket_cable.as_deref() == Some("lock_failed") {
        "The plug failed to lock. Select Remove cable, then plug in again."
    } else if unit.socket_cable.as_deref() == Some("loose") {
        "The plug is loose. Present a token to test the lock or select Remove cable."
    } else if unit.payment_held() {
        "Web payment pending. Wait for a remote start or for the hold to expire."
    } else if unit.authorization.is_some() && !unit.ev_connected {
        "Plug in the EV to continue."
    } else if !unit.ev_connected && unit.socket_cable.as_deref() == Some("locked") {
        "Present the original token to unlock the cable."
    } else if unit.ev_ready == Some(false) && !unit.ev_connected {
        "The EV will refuse power when plugged in. Select Accept power to change it."
    } else if unit.ev_ready == Some(false) {
        "The EV refuses power. Select Accept power to change it."
    } else if unit.authorization.is_some() {
        "Waiting for the transaction to start."
    } else if unit.reservation.is_some() {
        "Reserved. Present the reserved token to start a transaction."
    } else if unit.ev_connected {
        "Present a token to start a transaction."
    } else {
        "Plug in, then present a token to start a transaction."
    }
}

/// Watts as `7.40 kW` (or the plain unit below 1000).
pub fn power(w: f64) -> String {
    if w >= 1000.0 {
        format!("{:.2} kW", w / 1000.0)
    } else {
        format!("{w:.0} W")
    }
}

/// [`power`] with a minus sign while the EV gives energy back: `7.40 kW`, `−5.00 kW`.
pub fn signed_power(w: f64) -> String {
    if w <= -0.5 {
        format!("\u{2212}{}", power(-w))
    } else {
        power(w.max(0.0))
    }
}

/// Which way the energy flows, in words and a tone.
pub fn flow(w: f64) -> (&'static str, &'static str) {
    if w >= 0.5 {
        ("Charging the EV", "active")
    } else if w <= -0.5 {
        ("Discharging to the grid", "info")
    } else {
        ("No power flow", "idle")
    }
}

/// Whether the card shows the power of a running transaction: when there is power, or on a
/// 2.1 station, whose transactions have an operation mode, also at 0 W.
pub fn shows_power(unit: &Unit) -> bool {
    unit.tx.is_some() && (unit.power_w.abs() >= 0.5 || unit.operation_mode.is_some())
}

/// The tone of the answer of the CSMS to the EV's charging needs.
pub fn needs_tone(status: &str) -> &'static str {
    match status {
        "Accepted" => "ok",
        "Processing" | "Pending" => "busy",
        "Rejected" => "bad",
        _ => "idle",
    }
}

/// An amount with two decimals and its currency when known: `50.00 EUR`, `50.00`.
pub fn money(amount: f64, currency: Option<&str>) -> String {
    match currency {
        Some(currency) => format!("{amount:.2} {currency}"),
        None => format!("{amount:.2}"),
    }
}

/// A battery in a slot: `BAT-1 · 80 % · SoH 96 % · 40.00 kWh`.
pub fn battery_text(battery: &Battery) -> String {
    format!(
        "{} · {} % · SoH {} % · {}",
        battery.serial,
        battery.soc,
        battery.soh,
        energy(battery.capacity_wh)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_1_6_connector_with_a_running_transaction() {
        let state = json!({
            "connection": {"state": "connected"},
            "registration": "Accepted",
            "heartbeat_interval_secs": 300,
            "last_heartbeat_at": null,
            "pending_offline_messages": 2,
            "connectors": [{
                "id": 1, "status": "Charging", "error_code": "NoError", "ev_connected": true,
                "transaction": {"state": "active", "tx_id": {"csms": 42}, "id_tag": "TAG1",
                                "started_at": "2026-11-29T10:00:00Z", "meter_start_wh": 1000},
                "meter_wh": 3500, "ev_soc": 61, "reservation": null
            }, {
                "id": 2, "status": "Available", "error_code": "NoError", "ev_connected": false,
                "transaction": {"state": "idle"}, "meter_wh": 0
            }]
        });
        let view = read(&state, Proto::V16);
        assert_eq!(view.link, Link::Connected);
        assert_eq!(view.registration.as_deref(), Some("Accepted"));
        assert_eq!(view.queued, 2);
        assert_eq!(view.units.len(), 2);
        let first = &view.units[0];
        assert_eq!(first.number, 1);
        assert_eq!(first.status, "Charging");
        assert!(first.ev_connected && !first.faulted);
        assert_eq!(first.soc, Some(61));
        let tx = first.tx.as_ref().unwrap();
        assert_eq!(tx.id, "42");
        assert_eq!(tx.token.as_deref(), Some("TAG1"));
        assert_eq!(tx.energy_wh, Some(2500));
        assert!(view.units[1].tx.is_none());
    }

    #[test]
    fn an_unacknowledged_1_6_transaction_has_a_local_id() {
        let state = json!({"connectors": [{
            "id": 1, "status": "Charging", "ev_connected": true,
            "transaction": {"state": "pending_start", "tx_id": {"local": 3}, "id_tag": "T",
                            "meter_start_wh": 0},
            "meter_wh": 10
        }]});
        let tx = read(&state, Proto::V16).units[0].tx.clone().unwrap();
        assert_eq!(tx.id, "local 3");
        assert_eq!(tx.phase, "pending_start");
        // A stopping transaction has no running energy count.
        let state = json!({"connectors": [{
            "id": 1, "status": "Finishing", "transaction": {"state": "stopping", "tx_id": {"csms": 1}}
        }]});
        let tx = read(&state, Proto::V16).units[0].tx.clone().unwrap();
        assert!(tx.is_stopping());
        assert_eq!(tx.energy_wh, None);
    }

    #[test]
    fn a_faulted_1_6_connector_names_the_error() {
        let state = json!({"connectors": [{
            "id": 1, "status": "Faulted", "error_code": "GroundFailure",
            "transaction": {"state": "idle"}
        }]});
        let unit = &read(&state, Proto::V16).units[0];
        assert!(unit.faulted);
        assert_eq!(unit.error_code.as_deref(), Some("GroundFailure"));
    }

    #[test]
    fn an_evse_takes_its_status_from_its_connectors() {
        let state = json!({
            "connection": {"state": "backoff", "attempt": 3},
            "registration": null,
            "queued_events": 1,
            "evses": [{
                "id": 1, "operative": true,
                "connectors": [{"id": 1, "status": "Occupied", "ev_connected": true, "socket_cable": "locked", "fault": false}],
                "transaction": {"transaction_id": "abc", "charging_state": "Charging",
                                "id_token": "TAG1", "energy_wh": 120, "started_at": "2026-11-29T10:00:00Z"},
                "meter_wh": 5000, "offered_w": 7400.0
            }, {
                "id": 2, "operative": true,
                "connectors": [{"id": 1, "status": "Available", "ev_connected": false, "fault": true}],
                "transaction": null, "meter_wh": 0
            }, {
                "id": 3, "operative": false, "connectors": [], "transaction": null
            }]
        });
        let view = read(&state, Proto::V201);
        assert_eq!(view.link, Link::Backoff(3));
        assert_eq!(view.registration, None);
        assert_eq!(view.queued, 1);
        let [one, two, three] = &view.units[..] else {
            panic!("three EVSEs");
        };
        assert_eq!(one.status, "Occupied");
        assert_eq!(one.socket_cable.as_deref(), Some("locked"));
        assert!(two.socket_cable.is_none());
        assert!(one.ev_connected);
        assert_eq!(one.offered_w, Some(7400.0));
        let tx = one.tx.as_ref().unwrap();
        assert_eq!((tx.id.as_str(), tx.phase.as_str()), ("abc", "Charging"));
        assert_eq!(tx.energy_wh, Some(120));
        assert_eq!(two.status, "Faulted");
        assert!(two.faulted && two.tx.is_none());
        assert_eq!(three.status, "Unavailable");
    }

    #[test]
    fn a_state_without_the_keys_reads_as_nothing() {
        for proto in [Proto::V16, Proto::V201] {
            let view = read(&json!({}), proto);
            assert_eq!(view.link, Link::Disconnected);
            assert_eq!(view.units, []);
            assert_eq!(read(&Value::Null, proto), view);
        }
    }

    #[test]
    fn numbers_read_in_the_right_unit() {
        assert_eq!(energy(0), "0 Wh");
        assert_eq!(energy(999), "999 Wh");
        assert_eq!(energy(12_345), "12.35 kWh");
        assert_eq!(power(500.0), "500 W");
        assert_eq!(power(7400.0), "7.40 kW");
    }

    fn v21_state() -> Value {
        json!({
            "evses": [{
                "id": 1, "operative": true,
                "connectors": [{"id": 1, "status": "Occupied", "ev_connected": true, "fault": false}],
                "transaction": {"transaction_id": "t1", "charging_state": "Charging", "energy_wh": 10},
                "meter_wh": 10, "operation_mode": "CentralSetpoint", "power_w": -5000.0,
                "export_wh": 1200, "ev_needs_status": "Accepted", "cost_currency": "EUR"
            }, {
                "id": 2, "operative": true,
                "connectors": [{"id": 1, "status": "Available", "ev_connected": false, "fault": false}],
                "transaction": null, "meter_wh": 0, "operation_mode": null, "power_w": 0.0,
                "export_wh": 0, "ev_needs_status": null
            }],
            "payment": {
                "sessions": [{"evse": 1, "psp_ref": "PSP-1", "authorized_by_csms": true,
                              "authorized_amount": 50.0, "settlement": "Settled"}],
                "web_payments": [
                    {"evse": 2, "url": "https://pay/2", "url_valid_until": "2026-12-01T17:00:00Z",
                     "held_until": null},
                    {"evse": 1, "url": null, "url_valid_until": null, "held_until": null}
                ],
                "pending_settlements": 0, "last_receipt_url": null
            },
            "battery_swap": {"enabled": true, "batteries": [
                {"evse": 2, "serial": "BAT-1", "soc": 80, "soh": 96, "capacity_wh": 40000,
                 "eligible": true}
            ], "swap": null, "pending_messages": 0}
        })
    }

    #[test]
    fn a_2_1_evse_reads_its_mode_power_needs_payments_and_battery() {
        let view = read(&v21_state(), Proto::V21);
        let [one, two] = &view.units[..] else {
            panic!("two EVSEs");
        };
        assert_eq!(one.operation_mode.as_deref(), Some("CentralSetpoint"));
        assert!((one.power_w + 5000.0).abs() < f64::EPSILON);
        assert_eq!(one.export_wh, 1200);
        assert_eq!(one.ev_needs.as_deref(), Some("Accepted"));
        assert_eq!(one.currency.as_deref(), Some("EUR"));
        let card = one.card.as_ref().unwrap();
        assert_eq!(card.psp_ref, "PSP-1");
        assert!(card.by_csms);
        // An entry with neither a URL nor a hold says nothing.
        assert!(one.web_payment.is_none());
        assert!(one.battery.is_none());
        assert_eq!(two.operation_mode, None);
        assert_eq!(two.ev_needs, None);
        assert!(two.card.is_none());
        let web = two.web_payment.as_ref().unwrap();
        assert_eq!(web.url.as_deref(), Some("https://pay/2"));
        assert_eq!(web.held_until, None);
        assert_eq!(two.battery.as_ref().unwrap().serial, "BAT-1");
        assert!(two.battery.as_ref().unwrap().ready);
        // The station-level parts come with it.
        assert_eq!(view.features.payments.open_cards, 1);
        assert!(view.features.battery_swap.is_some());
    }

    #[test]
    fn a_1_6_state_has_no_2_x_parts() {
        let mut state = v21_state();
        state["connectors"] =
            json!([{"id": 1, "status": "Available", "transaction": {"state": "idle"}}]);
        let view = read(&state, Proto::V16);
        assert!(view.features.is_empty());
        assert!(view.units[0].card.is_none() && view.units[0].battery.is_none());
    }

    #[test]
    fn power_reads_with_its_sign_and_direction() {
        assert_eq!(signed_power(7400.0), "7.40 kW");
        assert_eq!(signed_power(-5000.0), "\u{2212}5.00 kW");
        assert_eq!(signed_power(-300.0), "\u{2212}300 W");
        assert_eq!(signed_power(0.0), "0 W");
        assert_eq!(signed_power(-0.2), "0 W");
        assert_eq!(flow(7400.0), ("Charging the EV", "active"));
        assert_eq!(flow(-1.0), ("Discharging to the grid", "info"));
        assert_eq!(flow(0.0).0, "No power flow");
    }

    #[test]
    fn every_text_tone_has_a_style() {
        let css = include_str!("../ui/ui.css");
        let flows = [7400.0, -5000.0, 0.0].map(|w| flow(w).1);
        let needs = ["Accepted", "Processing", "Rejected", "NoChargingProfile"].map(needs_tone);
        for tone in flows.into_iter().chain(needs) {
            assert!(css.contains(&format!(".tone-{tone} {{")), "tone-{tone}");
        }
    }

    #[test]
    fn power_shows_while_a_transaction_has_power_or_a_mode() {
        let mut unit = charging_unit("Charging", "Occupied", None);
        assert!(!shows_power(&unit));
        unit.power_w = 7400.0;
        assert!(shows_power(&unit));
        unit.power_w = 0.0;
        unit.operation_mode = Some("Idle".to_owned());
        assert!(shows_power(&unit));
        unit.tx = None;
        assert!(!shows_power(&unit));
    }

    #[test]
    fn payments_and_batteries_read_as_text() {
        assert_eq!(needs_tone("Accepted"), "ok");
        assert_eq!(needs_tone("Processing"), "busy");
        assert_eq!(needs_tone("Rejected"), "bad");
        assert_eq!(needs_tone("NoChargingProfile"), "idle");
        assert_eq!(money(50.0, Some("EUR")), "50.00 EUR");
        assert_eq!(money(12.345, None), "12.35");
        let battery = Battery {
            serial: "BAT-1".to_owned(),
            soc: 80,
            soh: 96,
            capacity_wh: 40_000,
            ready: true,
        };
        assert_eq!(
            battery_text(&battery),
            "BAT-1 · 80 % · SoH 96 % · 40.00 kWh"
        );
    }

    #[test]
    fn statuses_have_tones() {
        assert_eq!(status_tone("Available"), "ok");
        assert_eq!(status_tone("Charging"), "active");
        assert_eq!(status_tone("Occupied"), "active");
        assert_eq!(status_tone("SuspendedEV"), "busy");
        assert_eq!(status_tone("Preparing"), "busy");
        assert_eq!(status_tone("Faulted"), "bad");
        assert_eq!(status_tone("Reserved"), "info");
        assert_eq!(status_tone("Unavailable"), "off");
        assert_eq!(status_tone("???"), "idle");
    }

    #[test]
    fn energy_splits_into_value_and_unit() {
        assert_eq!(energy_parts(0), ("0".to_owned(), "Wh"));
        assert_eq!(energy_parts(999), ("999".to_owned(), "Wh"));
        assert_eq!(energy_parts(12_345), ("12.35".to_owned(), "kWh"));
    }

    fn charging_unit(phase: &str, status: &str, soc: Option<u8>) -> Unit {
        Unit {
            number: 1,
            status: status.to_owned(),
            ev_connected: true,
            tx: Some(Tx {
                id: "1".to_owned(),
                phase: phase.to_owned(),
                token: None,
                energy_wh: Some(0),
                started_at: None,
            }),
            soc,
            ..Unit::default()
        }
    }

    #[test]
    fn the_charging_state_reads_in_words() {
        let v2 = charging_unit("Charging", "Occupied", None);
        assert_eq!(
            charge_state(Proto::V201, &v2),
            ("Charging".to_owned(), "active")
        );
        let v2 = charging_unit("SuspendedEV", "Occupied", None);
        assert_eq!(
            charge_state(Proto::V21, &v2),
            ("Suspended by the EV".to_owned(), "busy")
        );
        let v2 = charging_unit("EVConnected", "Occupied", None);
        assert_eq!(
            charge_state(Proto::V21, &v2).0,
            "EV connected, not charging"
        );
        let v16 = charging_unit("active", "Charging", None);
        assert_eq!(
            charge_state(Proto::V16, &v16),
            ("Charging".to_owned(), "active")
        );
        let v16 = charging_unit("active", "SuspendedEVSE", None);
        assert_eq!(charge_state(Proto::V16, &v16).0, "Suspended by the station");
        let v16 = charging_unit("pending_start", "Preparing", None);
        assert_eq!(charge_state(Proto::V16, &v16).0, "Starting");
        let v16 = charging_unit("stopping", "Finishing", None);
        assert_eq!(charge_state(Proto::V16, &v16).0, "Stopping");
    }

    #[test]
    fn energy_waits_for_a_meter_sample_without_the_ev_model() {
        assert!(needs_meter_sample(&charging_unit(
            "Charging", "Occupied", None
        )));
        assert!(!needs_meter_sample(&charging_unit(
            "Charging",
            "Occupied",
            Some(40)
        )));
        assert!(!needs_meter_sample(&charging_unit(
            "stopping",
            "Finishing",
            None
        )));
        assert!(!needs_meter_sample(&Unit::default()));
    }

    #[test]
    fn the_charging_state_shows_only_when_the_status_does_not_say_it() {
        // 1.6: the connector status already says Charging.
        let v16 = charging_unit("active", "Charging", None);
        assert_eq!(state_word(Proto::V16, &v16), None);
        let v16 = charging_unit("pending_start", "Preparing", None);
        assert_eq!(
            state_word(Proto::V16, &v16),
            Some(("Starting".to_owned(), "busy"))
        );
        // 2.x: the EVSE is Occupied, the transaction says what it does.
        let v2 = charging_unit("Charging", "Occupied", None);
        assert_eq!(
            state_word(Proto::V201, &v2),
            Some(("Charging".to_owned(), "active"))
        );
        assert_eq!(state_word(Proto::V201, &Unit::default()), None);
    }

    #[test]
    fn the_meter_joins_the_facts_only_when_it_adds_something() {
        // No transaction: the meter is the only energy figure.
        assert!(meter_in_meta(&Unit::default()));
        // The transaction energy equals the meter: said once, in the transaction block.
        let mut unit = charging_unit("active", "Charging", None);
        assert!(!meter_in_meta(&unit));
        // The meter started above zero: the register differs from the transaction energy.
        unit.meter_wh = 3500;
        assert!(meter_in_meta(&unit));
    }

    #[test]
    fn the_step_runner_starts_on_a_free_unit() {
        let busy = charging_unit("Charging", "Charging", None);
        let free = Unit {
            number: 2,
            status: "Available".to_owned(),
            ..Unit::default()
        };
        assert_eq!(free_unit(&[busy.clone(), free]), Some(2));
        // Nothing free: the first unit.
        assert_eq!(free_unit(std::slice::from_ref(&busy)), Some(1));
        let faulted = Unit {
            number: 3,
            status: "Faulted".to_owned(),
            faulted: true,
            ..Unit::default()
        };
        assert_eq!(free_unit(&[busy, faulted]), Some(1));
        assert_eq!(free_unit(&[]), None);
    }

    #[test]
    fn only_an_idle_evse_shows_its_last_total() {
        let mut state = json!({"evses": [{"id":1,"last_transaction":{
            "transaction_id":"prev", "total_cost":0, "cost_currency":"EUR"
        }}]});
        for protocol in [Proto::V201, Proto::V21] {
            let view = read(&state, protocol);
            assert_eq!(view.units[0].final_cost.as_deref(), Some("0.00 EUR"));
            assert_eq!(view.units[0].total_cost, None);
        }
        state["evses"][0]["transaction"] = json!({"transaction_id":"next"});
        assert_eq!(read(&state, Proto::V201).units[0].final_cost, None);
    }

    #[test]
    fn the_limit_form_and_card_use_the_running_evse_and_its_cost() {
        let state = json!({"evses": [
            {"id": 1},
            {"id": 2, "transaction": {"charging_state": "SuspendedEVSE"},
             "transaction_limit": {"max_energy_wh": 725.5, "max_cost": 2.5, "max_time_s": 180},
             "limit_reached": "TimeLimitReached", "total_cost": 1.25, "cost_currency": "EUR",
             "tariff_id": "EV-2"}
        ]});
        let view = read(&state, Proto::V21);
        assert_eq!(free_unit(&view.units), Some(1));
        assert_eq!(running_unit(&view.units), Some(2));
        assert!(view.units[0].transaction_limits.is_none());
        let active = &view.units[1];
        assert_eq!(
            active.transaction_limits.as_deref(),
            Some("725.5 Wh · 180 s · cost 2.50 EUR")
        );
        assert_eq!(active.tariff_id.as_deref(), Some("EV-2"));
        assert_eq!(active.total_cost, Some(1.25));
        assert_eq!(active.limit_reached.as_deref(), Some("TimeLimitReached"));
    }

    #[test]
    fn a_reserved_socket_or_pending_authorization_is_not_a_free_evse() {
        let state = json!({
            "evses": [
                {"id": 1, "pending_authorization": {"id_token": "ABC"}},
                {"id": 2, "connectors": [{"id": 1, "status": "Occupied", "socket_cable": "unlocked"}]},
                {"id": 3, "reservation": {"id_token": "RESERVED"}},
                {"id": 4},
                {"id": 5}
            ],
            "payment": {"web_payments": [{"evse": 4, "held_until": "2026-03-01T10:00:00Z"}]}
        });
        let view = read(&state, Proto::V21);
        assert_eq!(free_unit(&view.units), Some(5));
        assert!(idle_hint(&view.units[3]).contains("Web payment"));
    }

    #[test]
    fn socket_hints_distinguish_a_loose_plug_a_failed_lock_and_a_retained_cable() {
        let mut unit = Unit {
            ev_connected: true,
            socket_cable: Some("loose".to_owned()),
            ..Unit::default()
        };
        assert!(idle_hint(&unit).contains("lock"));
        unit.socket_cable = Some("lock_failed".to_owned());
        assert!(idle_hint(&unit).contains("Remove cable"));
        unit.ev_connected = false;
        unit.socket_cable = Some("locked".to_owned());
        assert!(idle_hint(&unit).contains("unlock"));
    }

    #[test]
    fn present_token_leads_only_without_a_transaction() {
        assert!(present_leads(&Unit::default()));
        assert!(!present_leads(&charging_unit("Charging", "Occupied", None)));
    }

    #[test]
    fn ev_readiness_explains_why_power_will_be_refused_before_plugging_in() {
        let state = json!({"evses": [
            {"id": 2, "ev_ready": false, "connectors": [
                {"id": 1, "status": "Available", "ev_connected": false}
            ]},
            {"id": 3, "ev_ready": false, "connectors": [
                {"id": 1, "status": "Occupied", "ev_connected": true}
            ]}
        ]});
        for proto in [Proto::V201, Proto::V21] {
            let view = read(&state, proto);
            assert!(idle_hint(&view.units[0]).contains("will refuse power"));
            assert!(idle_hint(&view.units[1]).contains("refuses power"));
        }
    }

    #[test]
    fn pending_authorizations_and_master_pass_choices_come_from_the_snapshot() {
        let state = json!({
            "variables": [{"component":"AuthCtrlr", "variable":"MasterPassGroupId","value":"GROUP"}],
            "master_pass_evses": [1, 0, "x", 2],
            "evses": [{"id":3, "pending_authorization":{
                "id_token":"CARD","remote_start_id":42,"expires_at":"2026-03-01T10:00:00Z"
            }}]
        });
        let view = read(&state, Proto::V21);
        assert_eq!(view.master_pass_evses, [1, 2]);
        assert!(view.master_pass_enabled);
        assert_eq!(
            view.units[0].authorization.as_deref(),
            Some("Remote start #42 for CARD")
        );
        assert!(idle_hint(&view.units[0]).contains("Plug in the EV"));
        assert!(!present_leads(&view.units[0]));
        assert_eq!(
            view.units[0].connect_by.as_deref(),
            Some("2026-03-01T10:00:00Z")
        );
        assert!(read(&json!({"powered_off":true}), Proto::V21).powered_off);
    }

    #[test]
    fn an_idle_unit_says_what_to_do_next() {
        let mut unit = Unit {
            status: "Available".to_owned(),
            ..Unit::default()
        };
        assert_eq!(
            idle_hint(&unit),
            "Plug in, then present a token to start a transaction."
        );
        unit.ev_connected = true;
        assert_eq!(idle_hint(&unit), "Present a token to start a transaction.");
        unit.status = "Faulted".to_owned();
        unit.faulted = true;
        assert_eq!(
            idle_hint(&unit),
            "Faulted. Clear the fault to use it again."
        );
        unit.status = "Unavailable".to_owned();
        unit.faulted = false;
        assert_eq!(
            idle_hint(&unit),
            "Unavailable. It starts no transaction until it is available again."
        );
    }
}
