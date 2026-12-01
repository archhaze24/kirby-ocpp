//! What the station holds besides its EVSEs, read from the `state` of an OCPP 2.x station:
//! network profiles, certificates, DER controls, event streams, payments and battery swap.
//! Each part is empty when the station reports nothing for it, so a plain station shows none.
//! Like `model`, the reader never fails: a missing key is an empty part.

use std::fmt::Write as _;

use serde_json::Value;

/// The most rows one list shows. The station bounds its lists already; this keeps a page of a
/// misbehaving station small.
pub const LIST_CAP: usize = 32;

/// One network connection profile (never a password).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    pub slot: u64,
    /// The slot is the command line (slot 0 until the CSMS writes it).
    pub command_line: bool,
    pub url: String,
    /// The security profile of the slot.
    pub security: u64,
    pub identity: Option<String>,
    pub has_password: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Network {
    pub active_slot: u64,
    pub priority: Vec<u64>,
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Certificate {
    pub kind: String,
    pub subject: String,
    pub not_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DerControl {
    pub id: String,
    pub control_type: String,
    pub is_default: bool,
    pub superseded: bool,
    pub active: bool,
    pub priority: i64,
    pub start_time: Option<String>,
    pub duration_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DerAlarm {
    pub control_type: String,
    pub fault: String,
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stream {
    pub id: u64,
    pub component: String,
    pub variable: String,
    pub instance: Option<String>,
    pub evse: Option<u64>,
    pub connector: Option<u64>,
    pub sample_s: u64,
    pub interval: Option<u64>,
    pub values: Option<u64>,
    /// `opening`, `open` or `monitor`.
    pub state: String,
    pub buffered: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Payments {
    /// Card payments not settled yet.
    pub open_cards: usize,
    /// EVSEs with a QR code URL or a web payment hold.
    pub web: usize,
    pub pending_settlements: u64,
    pub receipt_url: Option<String>,
}

impl Payments {
    pub fn is_empty(&self) -> bool {
        self.open_cards == 0
            && self.web == 0
            && self.pending_settlements == 0
            && self.receipt_url.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Swap {
    pub request_id: i64,
    /// Asked for by the CSMS with `RequestBatterySwap`.
    pub remote: bool,
    /// `waiting_for_batteries` or `offered`.
    pub phase: String,
    pub inserted: Vec<u64>,
    pub offered: Vec<u64>,
    pub until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatterySwap {
    pub batteries: usize,
    /// Batteries charged and ready to hand out.
    pub ready: usize,
    pub swap: Option<Swap>,
    pub pending_messages: u64,
}

/// The station-level parts of a 2.x state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Features {
    /// `None` while the command line is the only profile: the header names its URL already.
    pub network: Option<Network>,
    pub certificates: Vec<Certificate>,
    pub certificate_requests: u64,
    pub security_events: u64,
    pub der_controls: Vec<DerControl>,
    pub der_alarm: Option<DerAlarm>,
    pub streams: Vec<Stream>,
    pub payments: Payments,
    /// `None` while battery swap is off.
    pub battery_swap: Option<BatterySwap>,
}

impl Features {
    pub fn has_security(&self) -> bool {
        !self.certificates.is_empty() || self.certificate_requests > 0 || self.security_events > 0
    }

    pub fn has_der(&self) -> bool {
        !self.der_controls.is_empty() || self.der_alarm.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.network.is_none()
            && !self.has_security()
            && !self.has_der()
            && self.streams.is_empty()
            && self.payments.is_empty()
            && self.battery_swap.is_none()
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten().take(LIST_CAP)
}

fn numbers(value: &Value) -> Vec<u64> {
    list(value).filter_map(Value::as_u64).collect()
}

fn network(value: &Value) -> Option<Network> {
    let profiles: Vec<Profile> = list(&value["profiles"])
        .map(|p| Profile {
            slot: p["slot"].as_u64().unwrap_or(0),
            command_line: p["command_line"].as_bool().unwrap_or(false),
            url: text(&p["url"]).unwrap_or_default(),
            security: p["security_profile"].as_u64().unwrap_or(0),
            identity: text(&p["identity"]).filter(|i| !i.is_empty()),
            has_password: p["has_password"].as_bool().unwrap_or(false),
        })
        .collect();
    let priority = numbers(&value["priority"]);
    let only_command_line = profiles.iter().all(|p| p.command_line) && priority.len() <= 1;
    (!only_command_line).then(|| Network {
        active_slot: value["active_slot"].as_u64().unwrap_or(0),
        priority,
        profiles,
    })
}

fn der_control(c: &Value) -> DerControl {
    DerControl {
        id: text(&c["id"]).unwrap_or_default(),
        control_type: text(&c["control_type"]).unwrap_or_default(),
        is_default: c["is_default"].as_bool().unwrap_or(false),
        superseded: c["is_superseded"].as_bool().unwrap_or(false),
        active: c["active"].as_bool().unwrap_or(false),
        priority: c["priority"].as_i64().unwrap_or(0),
        start_time: text(&c["start_time"]),
        duration_s: c["duration_s"].as_f64(),
    }
}

fn stream(s: &Value) -> Stream {
    Stream {
        id: s["id"].as_u64().unwrap_or(0),
        component: text(&s["component"]).unwrap_or_default(),
        variable: text(&s["variable"]).unwrap_or_default(),
        instance: text(&s["instance"]).filter(|i| !i.is_empty()),
        evse: s["evse"].as_u64(),
        connector: s["connector"].as_u64(),
        sample_s: s["sample_s"].as_u64().unwrap_or(0),
        interval: s["interval"].as_u64().filter(|n| *n > 0),
        values: s["values"].as_u64().filter(|n| *n > 0),
        state: text(&s["state"]).unwrap_or_default(),
        buffered: s["buffered"].as_u64().unwrap_or(0),
    }
}

fn battery_swap(value: &Value) -> Option<BatterySwap> {
    if value["enabled"].as_bool() != Some(true) {
        return None;
    }
    let batteries: Vec<&Value> = list(&value["batteries"]).collect();
    let swap = &value["swap"];
    Some(BatterySwap {
        batteries: batteries.len(),
        ready: batteries
            .iter()
            .filter(|b| b["eligible"].as_bool().unwrap_or(false))
            .count(),
        swap: swap.is_object().then(|| Swap {
            request_id: swap["request_id"].as_i64().unwrap_or(0),
            remote: swap["remote"].as_bool().unwrap_or(false),
            phase: text(&swap["phase"]).unwrap_or_default(),
            inserted: numbers(&swap["inserted"]),
            offered: numbers(&swap["offered"]),
            until: text(&swap["until"]),
        }),
        pending_messages: value["pending_messages"].as_u64().unwrap_or(0),
    })
}

/// Reads the station-level parts of a 2.x `state`.
pub fn read(state: &Value) -> Features {
    let payment = &state["payment"];
    let alarm = &state["der_alarm"];
    Features {
        network: network(&state["network"]),
        certificates: list(&state["certificates"])
            .map(|c| Certificate {
                kind: text(&c["kind"]).unwrap_or_default(),
                subject: text(&c["subject"]).unwrap_or_default(),
                not_after: text(&c["not_after"]),
            })
            .collect(),
        certificate_requests: state["pending_certificate_requests"].as_u64().unwrap_or(0),
        security_events: state["pending_security_events"].as_u64().unwrap_or(0),
        der_controls: list(&state["der_controls"]).map(der_control).collect(),
        der_alarm: alarm.is_object().then(|| DerAlarm {
            control_type: text(&alarm["control_type"]).unwrap_or_default(),
            fault: text(&alarm["grid_event_fault"]).unwrap_or_default(),
            since: text(&alarm["since"]),
        }),
        streams: list(&state["event_streams"]).map(stream).collect(),
        payments: Payments {
            open_cards: list(&payment["sessions"]).count(),
            web: list(&payment["web_payments"]).count(),
            pending_settlements: payment["pending_settlements"].as_u64().unwrap_or(0),
            receipt_url: text(&payment["last_receipt_url"]).filter(|u| !u.is_empty()),
        },
        battery_swap: battery_swap(&state["battery_swap"]),
    }
}

/// `90 s`, `5 min`, `1 h 30 min`, `2 d 3 h`: the two largest units of a duration.
pub fn duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "-".to_owned();
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = seconds.round() as u64;
    let (days, hours, minutes, secs) = (
        total / 86_400,
        total % 86_400 / 3600,
        total % 3600 / 60,
        total % 60,
    );
    let parts = [(days, "d"), (hours, "h"), (minutes, "min"), (secs, "s")];
    let first = parts.iter().position(|(n, _)| *n > 0);
    let Some(first) = first else {
        return "0 s".to_owned();
    };
    parts
        .iter()
        .skip(first)
        .take(2)
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n} {unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a DER control runs, in words and a tone.
pub fn der_state(control: &DerControl) -> (&'static str, &'static str) {
    if control.superseded {
        ("Superseded", "off")
    } else if control.active {
        ("Active", "active")
    } else if control.is_default {
        ("Standby", "idle")
    } else {
        ("Scheduled", "info")
    }
}

/// When a DER control applies: `Default`, or the window of a scheduled one (`for 1 h`; the start
/// is shown as a time next to it).
pub fn der_window(control: &DerControl) -> String {
    if control.is_default {
        return "Default".to_owned();
    }
    match control.duration_s {
        Some(seconds) => format!("for {}", duration(seconds)),
        None => "Scheduled".to_owned(),
    }
}

/// What an event stream does, in words and a tone.
pub fn stream_state(state: &str) -> (&'static str, &'static str) {
    match state {
        "open" => ("Open", "ok"),
        "opening" => ("Opening", "busy"),
        "monitor" => ("NotifyEvent only", "idle"),
        _ => ("Unknown", "idle"),
    }
}

/// The variable a stream reports: `EVSE 1 Power`, `EVSE 1 connector 2 Voltage (L1)`,
/// `ChargingStation Power`.
pub fn stream_target(stream: &Stream) -> String {
    let component = &stream.component;
    let mut target = match stream.evse {
        Some(evse) if component == "EVSE" => format!("EVSE {evse}"),
        Some(evse) => format!("{component} (EVSE {evse})"),
        None => component.clone(),
    };
    if let (Some(_), Some(connector)) = (stream.evse, stream.connector) {
        let _ = write!(target, " connector {connector}");
    }
    let _ = write!(target, " {}", stream.variable);
    if let Some(instance) = &stream.instance {
        let _ = write!(target, " ({instance})");
    }
    target
}

/// How often a stream samples and sends: `every 5 s, sent every 1 min`, `every 5 s, 10 values a
/// message`.
#[allow(clippy::cast_precision_loss)]
pub fn stream_cadence(stream: &Stream) -> String {
    let mut words = format!("every {}", duration(stream.sample_s as f64));
    if let Some(interval) = stream.interval {
        let _ = write!(words, ", sent every {}", duration(interval as f64));
    }
    if let Some(values) = stream.values {
        let noun = if values == 1 { "value" } else { "values" };
        let _ = write!(words, ", {values} {noun} a message");
    }
    words
}

/// The phase of a battery swap in words.
pub fn swap_phase(phase: &str) -> &'static str {
    match phase {
        "waiting_for_batteries" => "Waiting for the driver's batteries",
        "offered" => "Charged batteries offered",
        _ => "In progress",
    }
}

/// `EVSE 1, 3`; `-` for none.
pub fn slots(list: &[u64]) -> String {
    if list.is_empty() {
        return "-".to_owned();
    }
    let numbers: Vec<String> = list.iter().map(u64::to_string).collect();
    format!("EVSE {}", numbers.join(", "))
}

/// The certificate kinds in plain words, the OCPP name for the rest.
pub fn certificate_kind(kind: &str) -> String {
    match kind {
        "CSMSRootCertificate" | "CentralSystemRootCertificate" => "CSMS root".to_owned(),
        "ManufacturerRootCertificate" => "Manufacturer root".to_owned(),
        "MORootCertificate" => "Mobility operator root".to_owned(),
        "V2GRootCertificate" => "V2G root".to_owned(),
        "OEMRootCertificate" => "OEM root".to_owned(),
        "ChargingStationCertificate" | "ChargePointCertificate" => "Station certificate".to_owned(),
        "PreviousChargingStationCertificate" => "Previous station certificate".to_owned(),
        "V2GCertificateChain" | "V2GCertificate" => "V2G certificate".to_owned(),
        "V2GSubCACertificate" => "V2G sub-CA".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn full_state() -> Value {
        json!({
            "network": {"active_slot": 1, "priority": [1, 0], "profiles": [
                {"slot": 0, "command_line": true, "url": "ws://a/ocpp", "security_profile": 0,
                 "identity": null, "has_password": false},
                {"slot": 1, "command_line": false, "url": "wss://b/ocpp", "security_profile": 2,
                 "identity": "CP-1", "has_password": true, "password": "never-read"}
            ]},
            "certificates": [{"kind": "CSMSRootCertificate", "subject": "CN=Root",
                              "serial_number": "01", "not_after": "2027-12-01T00:00:00Z"}],
            "pending_certificate_requests": 1,
            "pending_security_events": 2,
            "der_controls": [
                {"id": "DER-1", "control_type": "FreqDroop", "is_default": true,
                 "is_superseded": false, "active": true, "priority": 1,
                 "start_time": null, "duration_s": null},
                {"id": "DER-2", "control_type": "LimitMaxDischarge", "is_default": false,
                 "is_superseded": false, "active": false, "priority": 2,
                 "start_time": "2026-12-01T20:00:00Z", "duration_s": 3600.0}
            ],
            "der_alarm": {"control_type": "FreqDroop", "grid_event_fault": "OverFrequency",
                          "since": "2026-12-01T17:00:00Z"},
            "event_streams": [{"id": 1, "variable_monitoring_id": 1, "component": "EVSE",
                               "evse": 1, "connector": null, "variable": "Power",
                               "instance": null, "sample_s": 5, "interval": 60, "values": null,
                               "state": "open", "buffered": 3}],
            "payment": {"sessions": [{"evse": 2, "psp_ref": "P1"}],
                        "web_payments": [{"evse": 1, "url": "https://pay"}],
                        "pending_settlements": 1, "last_receipt_url": "https://r/1"},
            "battery_swap": {"enabled": true, "pending_messages": 2,
                "batteries": [{"evse": 1, "eligible": true}, {"evse": 2, "eligible": false}],
                "swap": {"request_id": 4, "remote": true, "phase": "offered",
                         "inserted": [2], "offered": [1], "until": "2026-12-01T17:05:00Z"}}
        })
    }

    #[test]
    fn a_full_state_reads_every_part() {
        let f = read(&full_state());
        let network = f.network.as_ref().unwrap();
        assert_eq!(network.active_slot, 1);
        assert_eq!(network.priority, [1, 0]);
        assert_eq!(network.profiles.len(), 2);
        assert_eq!(network.profiles[1].identity.as_deref(), Some("CP-1"));
        assert!(network.profiles[1].has_password);
        assert_eq!(f.certificates[0].subject, "CN=Root");
        assert_eq!((f.certificate_requests, f.security_events), (1, 2));
        assert!(f.has_security() && f.has_der());
        assert_eq!(f.der_controls.len(), 2);
        assert_eq!(f.der_alarm.as_ref().unwrap().fault, "OverFrequency");
        assert_eq!(f.streams[0].buffered, 3);
        assert_eq!(f.streams[0].interval, Some(60));
        assert_eq!(f.streams[0].values, None);
        assert_eq!(f.payments.open_cards, 1);
        assert_eq!(f.payments.web, 1);
        assert_eq!(f.payments.receipt_url.as_deref(), Some("https://r/1"));
        let swap = f.battery_swap.as_ref().unwrap();
        assert_eq!(
            (swap.batteries, swap.ready, swap.pending_messages),
            (2, 1, 2)
        );
        let current = swap.swap.as_ref().unwrap();
        assert!(current.remote);
        assert_eq!(
            (current.inserted.as_slice(), current.offered.as_slice()),
            (&[2][..], &[1][..])
        );
        assert!(!f.is_empty());
    }

    #[test]
    fn a_plain_station_shows_nothing() {
        // What a fresh 2.0.1 station reports: the command line slot only, nothing else.
        let state = json!({
            "network": {"active_slot": 0, "priority": [0], "profiles": [
                {"slot": 0, "command_line": true, "url": "ws://a/ocpp", "security_profile": 0,
                 "identity": null, "has_password": false}]},
            "certificates": [], "pending_certificate_requests": 0, "pending_security_events": 0,
            "der_controls": [], "der_alarm": null, "event_streams": [],
            "payment": {"sessions": [], "web_payments": [], "pending_settlements": 0,
                        "last_receipt_url": null},
            "battery_swap": {"enabled": false, "batteries": [], "swap": null, "pending_messages": 0}
        });
        assert!(read(&state).is_empty());
        // A 1.6 state or no state at all has none of the keys.
        assert!(read(&json!({"connectors": []})).is_empty());
        assert!(read(&Value::Null).is_empty());
    }

    #[test]
    fn battery_swap_without_a_swap_still_shows_when_on() {
        let f = read(&json!({"battery_swap": {"enabled": true, "batteries": [], "swap": null}}));
        let swap = f.battery_swap.unwrap();
        assert_eq!(swap.batteries, 0);
        assert!(swap.swap.is_none());
    }

    #[test]
    fn long_lists_are_capped() {
        let many: Vec<Value> = (0..100)
            .map(|i| json!({"id": i, "component": "EVSE", "variable": "Power", "state": "open"}))
            .collect();
        assert_eq!(
            read(&json!({"event_streams": many})).streams.len(),
            LIST_CAP
        );
    }

    #[test]
    fn durations_read_in_two_units() {
        assert_eq!(duration(0.0), "0 s");
        assert_eq!(duration(5.0), "5 s");
        assert_eq!(duration(90.0), "1 min 30 s");
        assert_eq!(duration(3600.0), "1 h");
        assert_eq!(duration(5400.0), "1 h 30 min");
        assert_eq!(duration(90_061.0), "1 d 1 h");
        assert_eq!(duration(-1.0), "-");
        assert_eq!(duration(f64::NAN), "-");
    }

    #[test]
    fn der_controls_read_as_words() {
        let f = read(&full_state());
        assert_eq!(der_state(&f.der_controls[0]), ("Active", "active"));
        assert_eq!(der_window(&f.der_controls[0]), "Default");
        assert_eq!(der_state(&f.der_controls[1]), ("Scheduled", "info"));
        assert_eq!(der_window(&f.der_controls[1]), "for 1 h");
        let mut standby = f.der_controls[0].clone();
        standby.active = false;
        assert_eq!(der_state(&standby).0, "Standby");
        standby.superseded = true;
        assert_eq!(der_state(&standby).0, "Superseded");
    }

    #[test]
    fn streams_name_their_variable_and_cadence() {
        let f = read(&full_state());
        let stream = &f.streams[0];
        assert_eq!(stream_target(stream), "EVSE 1 Power");
        assert_eq!(stream_cadence(stream), "every 5 s, sent every 1 min");
        assert_eq!(stream_state("open"), ("Open", "ok"));
        assert_eq!(stream_state("monitor").0, "NotifyEvent only");
        let other = Stream {
            component: "ChargingStation".to_owned(),
            variable: "Voltage".to_owned(),
            instance: Some("L1".to_owned()),
            evse: Some(2),
            connector: Some(1),
            sample_s: 1,
            values: Some(1),
            ..Stream::default()
        };
        assert_eq!(
            stream_target(&other),
            "ChargingStation (EVSE 2) connector 1 Voltage (L1)"
        );
        assert_eq!(stream_cadence(&other), "every 1 s, 1 value a message");
    }

    #[test]
    fn swap_words_and_slots() {
        assert_eq!(
            swap_phase("waiting_for_batteries"),
            "Waiting for the driver's batteries"
        );
        assert_eq!(swap_phase("offered"), "Charged batteries offered");
        assert_eq!(slots(&[]), "-");
        assert_eq!(slots(&[1, 3]), "EVSE 1, 3");
    }

    #[test]
    fn certificate_kinds_read_as_words() {
        assert_eq!(certificate_kind("CSMSRootCertificate"), "CSMS root");
        assert_eq!(
            certificate_kind("ChargingStationCertificate"),
            "Station certificate"
        );
        assert_eq!(certificate_kind("Custom"), "Custom");
    }
}
