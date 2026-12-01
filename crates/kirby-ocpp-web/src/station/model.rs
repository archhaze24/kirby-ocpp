//! What the connector and EVSE cards show, read from the `state` of `GET /v1/stations/{id}`.
//! The reader is forgiving: a key it does not find is an unknown value, never an error, because
//! the state follows the station's model and protocol.

use serde_json::Value;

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
    pub faulted: bool,
    pub error_code: Option<String>,
    pub tx: Option<Tx>,
    pub meter_wh: u64,
    pub soc: Option<u8>,
    /// Power the charging profiles allow (2.x), in watts.
    pub offered_w: Option<f64>,
    /// 2.x: the connectors of the EVSE with their statuses.
    pub connectors: Vec<(u32, String)>,
    pub reservation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub link: Link,
    pub registration: Option<String>,
    pub heartbeat_secs: Option<u64>,
    pub last_heartbeat: Option<String>,
    /// Why the automatic reconnect ended.
    pub reconnect_stopped: Option<String>,
    /// Messages waiting for a connection.
    pub queued: u64,
    pub units: Vec<Unit>,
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
    Unit {
        number: u32::try_from(evse["id"].as_u64().unwrap_or(0)).unwrap_or(0),
        status,
        ev_connected,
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
    }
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
    let units = list.as_array().map_or_default(|list| {
        list.iter()
            .map(|unit| {
                if proto.is_v2() {
                    unit_2_x(unit)
                } else {
                    unit_1_6(unit)
                }
            })
            .collect()
    });
    Overview {
        link: link(&state["connection"]),
        registration: text(&state["registration"]),
        heartbeat_secs: state["heartbeat_interval_secs"].as_u64(),
        last_heartbeat: text(&state["last_heartbeat_at"]),
        reconnect_stopped: text(&state["reconnect_stopped"]),
        queued: queued.unwrap_or(0),
        units,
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

/// The unit the step runner starts on: the first one without an EV, a transaction or a fault,
/// else the first one.
pub fn free_unit(units: &[Unit]) -> Option<u32> {
    units
        .iter()
        .find(|u| {
            !u.ev_connected
                && u.tx.is_none()
                && !u.faulted
                && !matches!(u.status.as_str(), "Faulted" | "Unavailable")
        })
        .or_else(|| units.first())
        .map(|u| u.number)
}

/// Whether Present token is the leading action of the card: it starts a transaction, so it
/// leads only while none runs.
pub fn present_leads(unit: &Unit) -> bool {
    unit.tx.is_none()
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
                "connectors": [{"id": 1, "status": "Occupied", "ev_connected": true, "fault": false}],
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
            assert!(view.units.is_empty());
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
    fn present_token_leads_only_without_a_transaction() {
        assert!(present_leads(&Unit::default()));
        assert!(!present_leads(&charging_unit("Charging", "Occupied", None)));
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
