//! Protocol-neutral JSON representations for controlling a live station.

pub mod steps;

use serde_json::{Value, json};

use crate::Snapshot2;
use crate::config::redact_url_userinfo;
use crate::ocpp::Protocol;
use crate::scenario::{Step, parse_json_step};
use crate::station::{Event, Snapshot, TransactionState};
use crate::ws::ConnectionState;

/// One event as a JSON object: the serde form plus the extracted `payload` of frames.
#[must_use]
pub fn event_json(event: &Event) -> Value {
    let mut value = serde_json::to_value(event).unwrap_or(Value::Null);
    if let (Event::Frame(record), Some(object)) = (event, value.as_object_mut()) {
        let index = match record.frame.get(0).and_then(Value::as_u64) {
            Some(2) => 3,
            Some(3) => 2,
            _ => 99,
        };
        object.insert(
            "payload".to_owned(),
            record.frame.get(index).cloned().unwrap_or(Value::Null),
        );
    }
    value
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
    if let Some(action @ ("expect_call" | "expect_reply" | "manual_action" | "repeat")) =
        value.get("action").and_then(Value::as_str)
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
        for action in ["expect_call", "expect_reply", "manual_action", "repeat"] {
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
