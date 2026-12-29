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

/// One cable action at unit `n`.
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
/// snapshot: no stop without a transaction, no second fault, no cables in battery slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gates {
    pub cable: Reason,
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

/// The readiness shown on the card and the next setting for this EV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readiness {
    pub state: &'static str,
    pub label: &'static str,
    ready: bool,
}

impl Readiness {
    pub fn step(self, evse: u32) -> Value {
        json!({ "action": "ev_ready", "evse": evse, "ready": !self.ready })
    }
}

pub fn readiness(unit: &Unit) -> Option<Readiness> {
    let ready = unit.ev_ready?;
    Some(Readiness {
        state: if ready { "EV ready" } else { "EV not ready" },
        label: if ready {
            "Refuse power"
        } else {
            "Accept power"
        },
        ready,
    })
}

/// What the station socket holds and the optional action for its current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Socket {
    pub state: &'static str,
    pub action: &'static str,
    pub label: &'static str,
    pub reason: Reason,
}

pub fn socket(unit: &Unit) -> Option<Socket> {
    let state = match unit.socket_cable.as_deref()? {
        "empty" => {
            return Some(Socket {
                state: "Empty",
                action: "plug_loose",
                label: "Insert loose plug",
                reason: None,
            });
        }
        "locked" => "Locked",
        "unlocked" => "Unlocked",
        "loose" => "Loose plug",
        "lock_failed" => "Lock failed",
        _ => return None,
    };
    Some(Socket {
        state,
        action: "unplug_station",
        label: "Remove cable",
        reason: (state == "Locked").then_some("Unlock the cable before removing it."),
    })
}

/// Which buttons of a card work, for the station in its state.
pub fn gates(proto: Proto, unit: &Unit) -> Gates {
    let has_tx = unit.tx.is_some();
    let stopping = unit.tx.as_ref().is_some_and(super::model::Tx::is_stopping);
    // Each text is the tooltip of a disabled button.
    let no_tx = "No transaction is running.";
    let ending = "The transaction is stopping.";
    Gates {
        cable: unit
            .swap_slot
            .then_some("Battery swap is on. Slots take batteries."),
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

/// The connection button of the header. After a power loss, the station must
/// restart before it can connect.
pub fn connection(link: &Link, powered_off: bool) -> (&'static str, &'static str, &'static str) {
    if powered_off {
        ("power_on", "Power on", "Restart the simulated station")
    } else if *link == Link::Disconnected {
        ("connect", "Connect", "Open the WebSocket to the CSMS")
    } else {
        ("disconnect", "Disconnect", "Close the WebSocket")
    }
}

/// Why a station-level action cannot run on a link in this state.
pub fn header_gate(action: &str, link: &Link, powered_off: bool) -> Reason {
    if powered_off {
        return Some("Power on the station first.");
    }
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
    fn ev_readiness_toggles_the_card_evse_and_respects_battery_swap() {
        use crate::station::model::read;

        let state = json!({"evses": [
            {"id": 3, "ev_ready": true},
            {"id": 4, "ev_ready": false},
            {"id": 5}
        ]});
        for proto in [Proto::V201, Proto::V21] {
            let view = read(&state, proto);
            let [ready, waiting, unknown] = &view.units[..] else {
                panic!("three EVSEs")
            };
            let refuse = readiness(ready).unwrap();
            assert_eq!(refuse.label, "Refuse power");
            assert_eq!(refuse.state, "EV ready");
            assert_eq!(
                refuse.step(ready.number),
                json!({"action": "ev_ready", "evse": 3, "ready": false})
            );
            let accept = readiness(waiting).unwrap();
            assert_eq!(accept.label, "Accept power");
            assert_eq!(accept.state, "EV not ready");
            assert_eq!(
                accept.step(waiting.number),
                json!({"action": "ev_ready", "evse": 4, "ready": true})
            );
            assert!(readiness(unknown).is_none());
            assert!(gates(proto, waiting).cable.is_none());
        }
        let swap = read(
            &json!({"evses": [{"id": 1, "ev_ready": true}], "battery_swap": {"enabled": true}}),
            Proto::V21,
        );
        assert!(gates(Proto::V21, &swap.units[0]).cable.is_some());
        let legacy = read(&json!({"connectors": [{"id": 1}]}), Proto::V16);
        assert!(readiness(&legacy.units[0]).is_none());
    }

    #[test]
    fn socket_controls_keep_the_ev_and_station_ends_separate() {
        let mut u = unit(false, false, false);
        assert!(socket(&u).is_none());
        u.socket_cable = Some("locked".into());
        assert!(socket(&u).unwrap().reason.is_some());
        assert_eq!(cable(&u).0, "plug");
        for state in ["lock_failed", "unlocked", "loose"] {
            u.socket_cable = Some(state.into());
            assert_eq!(socket(&u).unwrap().action, "unplug_station");
            assert!(socket(&u).unwrap().reason.is_none());
        }
        u.socket_cable = Some("empty".into());
        assert_eq!(socket(&u).unwrap().action, "plug_loose");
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
        assert_eq!(connection(&Link::Disconnected, false).0, "connect");
        assert_eq!(connection(&Link::Connected, false).0, "disconnect");
        assert_eq!(connection(&Link::Connecting, false).0, "disconnect");
        assert_eq!(connection(&Link::Backoff(2), false).1, "Disconnect");
    }

    #[test]
    fn the_header_actions_follow_the_link() {
        assert!(header_gate("reconnect", &Link::Disconnected, false).is_none());
        assert!(header_gate("boot", &Link::Disconnected, false).is_some());
        assert!(header_gate("heartbeat", &Link::Connected, false).is_none());
    }

    #[test]
    fn a_power_cut_requires_a_restart_before_connection_actions() {
        assert_eq!(connection(&Link::Disconnected, true).0, "power_on");
        for action in ["reconnect", "boot", "heartbeat"] {
            assert_eq!(
                header_gate(action, &Link::Disconnected, true),
                Some("Power on the station first.")
            );
        }
    }
}
