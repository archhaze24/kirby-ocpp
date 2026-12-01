//! The registration gate of an OCPP 2.x session (B02.FR.09, B03.FR.07): after a
//! `BootNotification` answered `Pending`, the CSMS answers every other CALL with
//! `SecurityError`, except `NotifyReport` and the messages it asked for with a
//! `TriggerMessage` in that window; after `Rejected`, every CALL but `BootNotification`.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::fault::Reply;
use kirby_ocpp_core::ocpp::{ErrorCode, Protocol};

/// The registration state as the CSMS answered it last, on one session.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum RegistrationGate {
    /// No answer yet, or `Accepted`: nothing is gated.
    #[default]
    Open,
    /// The last answer was `Pending`; the set holds the actions a `TriggerMessage` asked for
    /// since then.
    Pending(BTreeSet<&'static str>),
    Rejected,
}

impl RegistrationGate {
    /// The answer to a CALL `action` the gate refuses, or `None` when it may pass.
    pub(crate) fn refusal(&self, action: &str) -> Option<Reply> {
        let status = match self {
            Self::Open => return None,
            _ if action == "BootNotification" => return None,
            Self::Pending(triggered) => {
                if action == "NotifyReport" || triggered.contains(action) {
                    return None;
                }
                "Pending"
            }
            Self::Rejected => "Rejected",
        };
        Some(Reply::Error(
            ErrorCode::SecurityError,
            format!("the BootNotification was answered {status}; send BootNotification first"),
        ))
    }

    /// Follows the answer the CSMS sent to a `BootNotification`.
    pub(crate) fn boot_answered(&mut self, reply: &Reply) {
        let Reply::Result(payload) = reply else {
            return;
        };
        match payload.get("status").and_then(Value::as_str) {
            Some("Accepted") => *self = Self::Open,
            // A new Pending window starts with no trigger.
            Some("Pending") if !matches!(self, Self::Pending(_)) => {
                *self = Self::Pending(BTreeSet::new());
            }
            Some("Rejected") => *self = Self::Rejected,
            _ => {}
        }
    }

    /// Follows a CALL the CSMS sends: a `TriggerMessage` during `Pending` lets the requested
    /// message through.
    pub(crate) fn csms_call(&mut self, action: &str, payload: &Value) {
        let Self::Pending(triggered) = self else {
            return;
        };
        if action != "TriggerMessage" {
            return;
        }
        if let Some(name) = payload
            .get("requestedMessage")
            .and_then(Value::as_str)
            .and_then(triggered_action)
        {
            triggered.insert(name);
        }
    }
}

/// Is the gate applied to sessions of `protocol`? OCPP 2.0.1 and 2.1 require it.
pub(crate) fn applies_to(protocol: Protocol) -> bool {
    protocol != Protocol::V16
}

/// The CALL a `MessageTrigger` value makes the station send.
fn triggered_action(requested: &str) -> Option<&'static str> {
    Some(match requested {
        "BootNotification" => "BootNotification",
        "LogStatusNotification" => "LogStatusNotification",
        "FirmwareStatusNotification" => "FirmwareStatusNotification",
        "Heartbeat" => "Heartbeat",
        "MeterValues" => "MeterValues",
        "StatusNotification" => "StatusNotification",
        "TransactionEvent" => "TransactionEvent",
        "PublishFirmwareStatusNotification" => "PublishFirmwareStatusNotification",
        "SignChargingStationCertificate"
        | "SignV2GCertificate"
        | "SignCombinedCertificate"
        | "SignV2G20Certificate" => "SignCertificate",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn boot(status: &str) -> Reply {
        Reply::Result(
            json!({"status": status, "interval": 10, "currentTime": "2026-12-01T00:00:00Z"}),
        )
    }

    fn refused(gate: &RegistrationGate, action: &str) -> bool {
        matches!(
            gate.refusal(action),
            Some(Reply::Error(ErrorCode::SecurityError, _))
        )
    }

    #[test]
    fn nothing_is_gated_before_a_boot_answer_and_after_acceptance() {
        let mut gate = RegistrationGate::default();
        assert!(!refused(&gate, "StatusNotification"));
        gate.boot_answered(&boot("Accepted"));
        assert!(!refused(&gate, "StatusNotification"));
        // A CALLERROR or no answer changes nothing.
        gate.boot_answered(&Reply::Error(ErrorCode::InternalError, String::new()));
        gate.boot_answered(&Reply::Silence);
        assert_eq!(gate, RegistrationGate::Open);
    }

    #[test]
    fn pending_lets_boot_reports_and_triggered_messages_through() {
        let mut gate = RegistrationGate::default();
        gate.boot_answered(&boot("Pending"));
        for action in ["BootNotification", "NotifyReport"] {
            assert!(!refused(&gate, action), "{action}");
        }
        for action in [
            "StatusNotification",
            "Heartbeat",
            "TransactionEvent",
            "Authorize",
        ] {
            assert!(refused(&gate, action), "{action}");
        }
        let Some(Reply::Error(_, text)) = gate.refusal("Heartbeat") else {
            panic!();
        };
        assert_eq!(
            text,
            "the BootNotification was answered Pending; send BootNotification first"
        );
        gate.csms_call(
            "TriggerMessage",
            &json!({"requestedMessage": "StatusNotification", "evse": {"id": 1}}),
        );
        gate.csms_call(
            "TriggerMessage",
            &json!({"requestedMessage": "SignV2GCertificate"}),
        );
        gate.csms_call("GetVariables", &json!({"requestedMessage": "Heartbeat"}));
        assert!(!refused(&gate, "StatusNotification"));
        assert!(!refused(&gate, "SignCertificate"));
        assert!(refused(&gate, "Heartbeat"));
        // Another Pending answer keeps the window and its triggers.
        gate.boot_answered(&boot("Pending"));
        assert!(!refused(&gate, "StatusNotification"));
        // Acceptance ends it; a later Pending starts without triggers.
        gate.boot_answered(&boot("Accepted"));
        gate.csms_call("TriggerMessage", &json!({"requestedMessage": "Heartbeat"}));
        gate.boot_answered(&boot("Pending"));
        assert!(refused(&gate, "StatusNotification"));
        assert!(refused(&gate, "Heartbeat"));
    }

    #[test]
    fn rejected_lets_only_the_boot_through() {
        let mut gate = RegistrationGate::default();
        gate.boot_answered(&boot("Rejected"));
        assert!(!refused(&gate, "BootNotification"));
        for action in ["NotifyReport", "StatusNotification", "Heartbeat"] {
            assert!(refused(&gate, action), "{action}");
        }
        // A trigger does not open a rejected session.
        gate.csms_call("TriggerMessage", &json!({"requestedMessage": "Heartbeat"}));
        assert!(refused(&gate, "Heartbeat"));
        gate.boot_answered(&boot("Accepted"));
        assert!(!refused(&gate, "Heartbeat"));
    }

    #[test]
    fn only_2_x_sessions_are_gated() {
        assert!(!applies_to(Protocol::V16));
        assert!(applies_to(Protocol::V201));
        assert!(applies_to(Protocol::V21));
    }
}
