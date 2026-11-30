//! The quick actions of the cards and of the header, as scenario steps. Every body is a step of
//! `docs/scenarios.md` in the grammar of the station's protocol: 1.6 names a `connector` and an
//! `id_tag`, 2.x an `evse` and an `id_token` with its `type`.

use serde_json::{Value, json};

use super::model::{Link, Unit};
use crate::steps::table::Proto;

/// A step that takes no fields, such as `connect` or `heartbeat`.
pub fn plain(action: &str) -> Value {
    json!({ "action": action })
}

/// The EV plugs in (`plug`) or out (`unplug`) at unit `n`.
pub fn plug(proto: Proto, action: &str, n: u32) -> Value {
    json!({ "action": action, proto.unit_key(): n })
}

/// What it takes to present `token` at unit `n`, in order; later steps run only when the
/// earlier ones passed. 1.6: Authorize, then StartTransaction. 2.x: one `present_token` (it also
/// stops a transaction that the token started).
pub fn present_token(proto: Proto, n: u32, token: &str, token_type: &str) -> Vec<Value> {
    if proto.is_v2() {
        vec![json!({
            "action": "present_token",
            "evse": n,
            "id_token": token,
            "type": token_type,
        })]
    } else {
        vec![
            json!({ "action": "authorize", "id_tag": token }),
            json!({ "action": "start_tx", "connector": n, "id_tag": token }),
        ]
    }
}

/// Stops the transaction of unit `n`.
pub fn stop(proto: Proto, n: u32) -> Value {
    json!({ "action": "stop_tx", proto.unit_key(): n, "reason": "Local" })
}

/// Advances the meter of unit `n` by `wh` and sends a sample.
pub fn meter(proto: Proto, n: u32, wh: u64) -> Value {
    json!({ "action": "meter", proto.unit_key(): n, "wh_delta": wh })
}

/// Sets the status of connector `n` (1.6) or sends the status of EVSE `n` again (2.x).
pub fn status(proto: Proto, n: u32, status: &str) -> Value {
    if proto.is_v2() {
        json!({ "action": "status_notification", "evse": n, "connector": 1 })
    } else {
        json!({ "action": "status", "connector": n, "status": status })
    }
}

/// Faults unit `n`; 1.6 names the error code, 2.x has none.
pub fn fault(proto: Proto, n: u32, error_code: &str) -> Value {
    if proto.is_v2() {
        json!({ "action": "fault", "evse": n })
    } else {
        json!({ "action": "fault", "connector": n, "error_code": error_code })
    }
}

/// Clears the fault of unit `n`.
pub fn clear_fault(proto: Proto, n: u32) -> Value {
    json!({ "action": "clear_fault", proto.unit_key(): n })
}

/// Why a control cannot be used right now, or `None` when it can.
pub type Reason = Option<&'static str>;

/// The state of the buttons of one card: for each, what stops it. The rules follow the
/// snapshot: no stop without a transaction, no second fault. Plug in and Unplug are one button
/// that follows the cable, so it never waits for anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gates {
    pub token: Reason,
    pub stop: Reason,
    pub meter: Reason,
    pub fault: Reason,
    pub clear_fault: Reason,
}

/// The cable button of a card: `(action, label, tooltip)` of the step it runs now.
pub fn cable(unit: &Unit) -> (&'static str, &'static str, &'static str) {
    if unit.ev_connected {
        ("unplug", "Unplug", "The EV plugs out")
    } else {
        ("plug", "Plug in", "The EV plugs in")
    }
}

/// Which buttons of a card work, for the station in its state.
pub fn gates(proto: Proto, unit: &Unit) -> Gates {
    let has_tx = unit.tx.is_some();
    let stopping = unit.tx.as_ref().is_some_and(super::model::Tx::is_stopping);
    // Each text is the tooltip of a disabled button.
    let no_tx = "No transaction is running.";
    let ending = "The transaction is stopping.";
    Gates {
        // 1.6 starts a transaction with the token; 2.x also stops one with it.
        token: (!proto.is_v2() && has_tx).then_some("A transaction is already running."),
        stop: if !has_tx {
            Some(no_tx)
        } else if stopping {
            Some(ending)
        } else {
            None
        },
        meter: if !has_tx {
            Some(no_tx)
        } else if stopping {
            Some(ending)
        } else {
            None
        },
        fault: unit.faulted.then_some("Already faulted."),
        clear_fault: (!unit.faulted).then_some("There is no fault to clear."),
    }
}

/// The connection button of the header: `(action, label, tooltip)`. Connect while the station
/// is disconnected; Disconnect while it is connected, connecting or waiting to reconnect.
pub fn connection(link: &Link) -> (&'static str, &'static str, &'static str) {
    if *link == Link::Disconnected {
        ("connect", "Connect", "Open the WebSocket to the CSMS")
    } else {
        ("disconnect", "Disconnect", "Close the WebSocket")
    }
}

/// Why a station-level action cannot run on a link in this state.
pub fn header_gate(action: &str, link: &Link) -> Reason {
    match action {
        "boot" | "heartbeat" if !link.is_connected() => Some("Needs a connection."),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::station::model::Tx;

    fn unit(ev_connected: bool, tx: bool, faulted: bool) -> Unit {
        Unit {
            number: 1,
            status: "Available".to_owned(),
            ev_connected,
            faulted,
            tx: tx.then(|| Tx {
                id: "1".to_owned(),
                phase: "active".to_owned(),
                token: None,
                energy_wh: None,
                started_at: None,
            }),
            ..Unit::default()
        }
    }

    #[test]
    fn plug_and_stop_name_the_unit_the_way_the_protocol_does() {
        assert_eq!(
            plug(Proto::V16, "plug", 2),
            json!({"action": "plug", "connector": 2})
        );
        assert_eq!(
            plug(Proto::V201, "unplug", 2),
            json!({"action": "unplug", "evse": 2})
        );
        assert_eq!(
            stop(Proto::V16, 1),
            json!({"action": "stop_tx", "connector": 1, "reason": "Local"})
        );
        assert_eq!(
            stop(Proto::V21, 1),
            json!({"action": "stop_tx", "evse": 1, "reason": "Local"})
        );
    }

    #[test]
    fn a_1_6_token_is_authorized_and_then_used_to_start() {
        assert_eq!(
            present_token(Proto::V16, 1, "TAG1", "ISO14443"),
            [
                json!({"action": "authorize", "id_tag": "TAG1"}),
                json!({"action": "start_tx", "connector": 1, "id_tag": "TAG1"}),
            ]
        );
    }

    #[test]
    fn a_2_x_token_is_one_present_token_with_its_type() {
        assert_eq!(
            present_token(Proto::V201, 1, "TAG1", "eMAID"),
            [json!({"action": "present_token", "evse": 1, "id_token": "TAG1", "type": "eMAID"})]
        );
    }

    #[test]
    fn meter_status_and_faults_follow_the_grammar() {
        assert_eq!(
            meter(Proto::V16, 1, 500),
            json!({"action": "meter", "connector": 1, "wh_delta": 500})
        );
        assert_eq!(
            meter(Proto::V201, 1, 500),
            json!({"action": "meter", "evse": 1, "wh_delta": 500})
        );
        assert_eq!(
            status(Proto::V16, 2, "Faulted"),
            json!({"action": "status", "connector": 2, "status": "Faulted"})
        );
        // `status` is a load error in a 2.x file: the status is sent again instead.
        assert_eq!(
            status(Proto::V201, 2, "Faulted"),
            json!({"action": "status_notification", "evse": 2, "connector": 1})
        );
        assert_eq!(
            fault(Proto::V16, 1, "GroundFailure"),
            json!({"action": "fault", "connector": 1, "error_code": "GroundFailure"})
        );
        assert_eq!(
            fault(Proto::V201, 1, "x"),
            json!({"action": "fault", "evse": 1})
        );
        assert_eq!(
            clear_fault(Proto::V201, 1),
            json!({"action": "clear_fault", "evse": 1})
        );
        assert_eq!(
            clear_fault(Proto::V16, 1),
            json!({"action": "clear_fault", "connector": 1})
        );
    }

    #[test]
    fn buttons_follow_the_snapshot() {
        let idle = gates(Proto::V16, &unit(false, false, false));
        assert_eq!(cable(&unit(false, false, false)).0, "plug");
        assert!(idle.token.is_none());
        assert!(idle.stop.is_some() && idle.meter.is_some());
        assert!(idle.fault.is_none() && idle.clear_fault.is_some());

        let charging = gates(Proto::V16, &unit(true, true, false));
        assert_eq!(
            cable(&unit(true, true, false)),
            ("unplug", "Unplug", "The EV plugs out")
        );
        assert!(charging.token.is_some());
        assert!(charging.stop.is_none() && charging.meter.is_none());

        // 2.x lets the token end a transaction.
        assert!(gates(Proto::V201, &unit(true, true, false)).token.is_none());

        let faulted = gates(Proto::V16, &unit(false, false, true));
        assert!(faulted.fault.is_some() && faulted.clear_fault.is_none());
    }

    #[test]
    fn a_stopping_transaction_cannot_be_stopped_again() {
        let mut stopping = unit(true, true, false);
        if let Some(tx) = stopping.tx.as_mut() {
            "stopping".clone_into(&mut tx.phase);
        }
        let gates = gates(Proto::V16, &stopping);
        assert!(gates.stop.is_some() && gates.meter.is_some());
    }

    #[test]
    fn the_connection_button_follows_the_link() {
        assert_eq!(connection(&Link::Disconnected).0, "connect");
        assert_eq!(connection(&Link::Connected).0, "disconnect");
        assert_eq!(connection(&Link::Connecting).0, "disconnect");
        assert_eq!(connection(&Link::Backoff(2)).1, "Disconnect");
    }

    #[test]
    fn the_header_actions_follow_the_link() {
        assert!(header_gate("reconnect", &Link::Disconnected).is_none());
        assert!(header_gate("boot", &Link::Disconnected).is_some());
        assert!(header_gate("heartbeat", &Link::Connected).is_none());
    }
}
