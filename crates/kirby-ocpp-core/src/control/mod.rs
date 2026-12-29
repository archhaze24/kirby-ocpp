//! Protocol-neutral JSON representations for controlling a live station.

pub mod steps;

use serde_json::{Value, json};

use crate::Snapshot2;
use crate::config::redact_url_userinfo;
use crate::ocpp::Protocol;
use crate::scenario::{Step, parse_json_step};
use crate::station::{Event, Snapshot, TransactionState};
use crate::ws::ConnectionState;

/// One event as a JSON object: the serde form plus the extracted `payload` of frames. A
/// `state_changed` event gets the time it is serialized as its `ts`; see [`event_json_at`].
#[must_use]
pub fn event_json(event: &Event) -> Value {
    event_json_at(event, chrono::Utc::now())
}

/// [`event_json`] for an event received at `received`, the `ts` of a `state_changed` event
/// (frames and log lines carry their own).
#[must_use]
pub fn event_json_at(event: &Event, received: chrono::DateTime<chrono::Utc>) -> Value {
    let mut value = serde_json::to_value(event).unwrap_or(Value::Null);
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    match event {
        Event::Frame(record) => {
            object.insert(
                "payload".to_owned(),
                frame_payload(&record.frame).cloned().unwrap_or(Value::Null),
            );
        }
        Event::StateChanged => {
            object.insert(
                "ts".to_owned(),
                serde_json::to_value(received).unwrap_or(Value::Null),
            );
        }
        Event::Log(_) => {}
    }
    value
}

/// The payload of a frame: of a CALL (`[2, id, action, payload]`), a SEND (`[6, id, action,
/// payload]`, OCPP 2.1) or a CALLRESULT (`[3, id, payload]`); `None` for the others.
#[must_use]
pub fn frame_payload(frame: &Value) -> Option<&Value> {
    match frame.get(0).and_then(Value::as_u64) {
        Some(2 | 6) => frame.get(3),
        Some(3) => frame.get(2),
        _ => None,
    }
}

/// A snapshot of a station speaking one of the supported OCPP versions.
#[derive(Debug, Clone, Copy)]
pub enum StationSnapshot<'a> {
    /// An OCPP 1.6 station.
    V16(&'a Snapshot),
    /// An OCPP 2.0.1 or 2.1 station.
    V2(&'a Snapshot2),
}

/// The station's connection, registration and transaction summary.
#[must_use]
pub fn station_summary(id: &str, url: &str, snapshot: StationSnapshot<'_>) -> Value {
    let (protocol, connection, registration, evse_count, active_transactions) = match snapshot {
        StationSnapshot::V16(snap) => (
            Protocol::V16.token(),
            snap.connection,
            json!(snap.registration),
            snap.connectors.len(),
            snap.connectors
                .iter()
                .filter(|c| matches!(c.transaction, TransactionState::Active(_)))
                .count(),
        ),
        StationSnapshot::V2(snap) => (
            snap.protocol.as_str(),
            snap.connection,
            json!(snap.registration),
            snap.evses.len(),
            snap.evses
                .iter()
                .filter(|e| e.transaction.is_some())
                .count(),
        ),
    };
    json!({
        "id": id,
        "protocol": protocol,
        "connected": connection == ConnectionState::Connected,
        "registration": registration,
        "url": redact_url_userinfo(url),
        "evse_count": evse_count,
        "active_transactions": active_transactions,
    })
}

/// A step that cannot be submitted on its own.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum StepError {
    /// The step failed to parse or validate.
    #[error("{0}")]
    Invalid(String),
    /// The step needs a scenario.
    #[error("{0}")]
    Unsupported(String),
    /// A variable expression appeared in the step.
    #[error("variables (`${{...}}`) are not available in API steps")]
    Variables,
}

/// Parses one step from a JSON object with the scenario grammar for the protocol.
///
/// # Errors
/// Returns a StepError if the input is invalid, uses variables or needs a scenario.
pub fn step_from_json(value: &Value, protocol: Protocol) -> Result<Step, StepError> {
    if has_variables(value) {
        return Err(StepError::Variables);
    }
    if let Some(
        action @ ("expect_call" | "expect_reply" | "manual_action" | "set_time"
        | "check_subprotocol" | "repeat"),
    ) = value.get("action").and_then(Value::as_str)
    {
        return Err(StepError::Unsupported(format!(
            "`{action}` needs a scenario; run it with `kirby-ocpp run`"
        )));
    }
    if value.get("action").and_then(Value::as_str) == Some("reply")
        && value.get("must_fire") == Some(&Value::Bool(true))
    {
        return Err(StepError::Invalid(
            "`must_fire` needs a scenario; run it with `kirby-ocpp run`".to_owned(),
        ));
    }
    parse_json_step(value, protocol).map_err(StepError::Invalid)
}

fn has_variables(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains("${"),
        Value::Array(items) => items.iter().any(has_variables),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.contains("${") || has_variables(value)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_summary_hides_url_credentials_and_has_null_registration_before_boot() {
        let config = crate::StationConfig::new("ws://user:test-secret@example.test/ocpp");
        let snapshot = Snapshot::initial(&config);
        let summary = station_summary("CP-1", &config.url, StationSnapshot::V16(&snapshot));
        assert_eq!(
            summary,
            json!({
                "id": "CP-1",
                "protocol": "ocpp1.6",
                "connected": false,
                "registration": null,
                "url": "ws://example.test/ocpp",
                "evse_count": 1,
                "active_transactions": 0,
            })
        );
    }

    fn frame_event(frame: Value) -> Event {
        Event::Frame(crate::station::FrameRecord {
            ts: chrono::Utc::now(),
            direction: crate::station::Direction::Out,
            msg_id: frame.get(1).and_then(Value::as_str).map(str::to_owned),
            action: None,
            frame,
        })
    }

    #[test]
    fn event_json_extracts_the_payload_of_calls_sends_and_results() {
        let stream = json!({"id": 1, "pending": 0, "data": [{"t": 0, "v": "7.2"}]});
        for (frame, payload) in [
            (json!([2, "1", "Heartbeat", {}]), json!({})),
            (json!([3, "1", {"t": "x"}]), json!({"t": "x"})),
            (
                json!([6, "5", "NotifyPeriodicEventStream", stream]),
                stream.clone(),
            ),
            (json!([4, "1", "InternalError", "", {}]), Value::Null),
            (json!([5, "1", "InternalError", "", {}]), Value::Null),
        ] {
            let value = event_json(&frame_event(frame.clone()));
            assert_eq!(value["type"], "frame");
            assert_eq!(value["payload"], payload, "{frame}");
        }
    }

    #[test]
    fn state_changed_events_carry_a_time() {
        let value = event_json(&Event::StateChanged);
        assert_eq!(value["type"], "state_changed");
        let ts = value["ts"].as_str().unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(ts).is_ok(), "{ts}");
    }

    #[test]
    fn accepts_steps_in_each_protocol_grammar() {
        for (protocol, step) in [
            (Protocol::V16, json!({"action":"plug","connector":1})),
            (Protocol::V201, json!({"action":"plug","evse":1})),
        ] {
            assert_eq!(
                step_from_json(&step, protocol).unwrap().action.name(),
                "plug"
            );
        }
    }

    #[test]
    fn reports_parser_errors_and_rejects_null() {
        for value in [
            json!([]),
            json!({"action":"plug","connector":0}),
            json!({"action":"plug","extra":true}),
            json!({"action":"send_raw","call":"DataTransfer","payload":{"data":[null]}}),
        ] {
            let error = parse_json_step(&value, Protocol::V16).unwrap_err();
            assert_eq!(
                step_from_json(&value, Protocol::V16).unwrap_err(),
                StepError::Invalid(error)
            );
        }
    }

    #[test]
    fn reply_must_fire_needs_a_scenario() {
        let step = json!({"action":"reply","call":"Reset","result":{"status":"Rejected"}});
        assert!(step_from_json(&step, Protocol::V16).is_ok());
        let mut must_fire = step.clone();
        must_fire["must_fire"] = json!(true);
        assert_eq!(
            step_from_json(&must_fire, Protocol::V16),
            Err(StepError::Invalid(
                "`must_fire` needs a scenario; run it with `kirby-ocpp run`".to_owned()
            ))
        );
        must_fire["must_fire"] = json!(false);
        assert!(step_from_json(&must_fire, Protocol::V16).is_ok());
    }

    #[test]
    fn rejects_steps_that_need_a_scenario() {
        for action in [
            "expect_call",
            "expect_reply",
            "manual_action",
            "set_time",
            "check_subprotocol",
            "repeat",
        ] {
            let error = step_from_json(&json!({"action":action}), Protocol::V16).unwrap_err();
            assert!(matches!(error, StepError::Unsupported(_)));
            assert_eq!(
                error.to_string(),
                format!("`{action}` needs a scenario; run it with `kirby-ocpp run`")
            );
        }
    }

    #[test]
    fn rejects_nested_variable_expressions() {
        let step = json!({"action":"send_raw","call":"DataTransfer","payload":{"data":["${id}"]}});
        let error = step_from_json(&step, Protocol::V16).unwrap_err();
        assert_eq!(error, StepError::Variables);
        assert_eq!(
            error.to_string(),
            "variables (`${...}`) are not available in API steps"
        );
    }
}
