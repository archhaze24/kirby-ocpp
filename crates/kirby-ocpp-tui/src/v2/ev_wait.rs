//! Remote starts that wait for the EV: the CSMS asked for a transaction, the station
//! accepted, and no cable is plugged in yet. The snapshot does not carry such an
//! authorization, so the UI follows the `RequestStartTransaction` frames and the station's
//! log lines, and drops a wait once the EVSE has a transaction, an EV or a fault, or its
//! timeout (`TxCtrlr.EVConnectionTimeOut`) passed.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use kirby_ocpp_core::ocpp::v2::messages::ConnectorStatus;
use kirby_ocpp_core::station::{Direction, FrameRecord, LogRecord};
use serde_json::Value;

use super::app::App2;
use crate::app::NoticeLevel;
use crate::text::{sanitize, truncate};

/// Unanswered inbound `RequestStartTransaction` CALLs the UI remembers (oldest dropped).
const SEEN_CAP: usize = 16;

/// Characters of the idToken shown in a wait.
const TOKEN_CHARS: usize = 24;

/// An authorization at an EVSE that waits for the EV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvWait {
    pub evse: u32,
    /// What it is, e.g. `remote start #7 for RTAG21`.
    pub what: String,
    /// When the station drops the authorization, if the timeout is known.
    pub until: Option<Instant>,
}

/// An inbound `RequestStartTransaction` not answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStartSeen {
    pub msg_id: String,
    /// The requested EVSE; `None` lets the station choose.
    pub evse: Option<u32>,
    pub token: String,
    pub remote_start_id: i64,
}

/// The waits and the remote starts in flight of one station.
#[derive(Debug, Default)]
pub struct EvWaits {
    pub waits: Vec<EvWait>,
    pub seen: VecDeque<RemoteStartSeen>,
}

impl EvWaits {
    /// The wait at `evse`, if there is one.
    pub fn at(&self, evse: u32) -> Option<&EvWait> {
        self.waits.iter().find(|w| w.evse == evse)
    }

    fn end(&mut self, evse: u32) {
        self.waits.retain(|w| w.evse != evse);
    }
}

/// Seconds left of `wait` at `now`, if its timeout is known.
pub fn seconds_left(wait: &EvWait, now: Instant) -> Option<u64> {
    wait.until
        .map(|until| until.saturating_duration_since(now).as_secs())
}

/// The text of a wait in the EVSE details and the status line.
pub fn wait_text(wait: &EvWait, now: Instant) -> String {
    match seconds_left(wait, now) {
        Some(s) => format!("waiting for the EV: {} ({s} s left)", wait.what),
        None => format!("waiting for the EV: {}", wait.what),
    }
}

/// Follows one frame: remembers a remote start request and opens a wait when the station
/// accepted it without starting a transaction.
pub fn observe_frame(app: &mut App2, frame: &FrameRecord) {
    if frame.action.as_deref() != Some("RequestStartTransaction") {
        return;
    }
    let Some(msg_id) = frame.frame.get(1).and_then(Value::as_str) else {
        return;
    };
    let kind = frame.frame.get(0).and_then(Value::as_u64);
    match (frame.direction, kind) {
        (Direction::In, Some(2)) => {
            let payload = frame.frame.get(3).unwrap_or(&Value::Null);
            let seen = RemoteStartSeen {
                msg_id: msg_id.to_owned(),
                evse: payload
                    .get("evseId")
                    .and_then(Value::as_u64)
                    .and_then(|id| u32::try_from(id).ok()),
                token: payload
                    .pointer("/idToken/idToken")
                    .and_then(Value::as_str)
                    .map(|t| truncate(&sanitize(t), TOKEN_CHARS))
                    .unwrap_or_default(),
                remote_start_id: payload
                    .get("remoteStartId")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            };
            let waits = &mut app.ev_waits;
            if waits.seen.len() >= SEEN_CAP {
                waits.seen.pop_front();
            }
            waits.seen.push_back(seen);
        }
        (Direction::Out, Some(3 | 4)) => {
            let waits = &mut app.ev_waits;
            let Some(i) = waits.seen.iter().position(|s| s.msg_id == msg_id) else {
                return;
            };
            let Some(seen) = waits.seen.remove(i) else {
                return;
            };
            let payload = frame.frame.get(2).unwrap_or(&Value::Null);
            let accepted = kind == Some(3)
                && payload.get("status").and_then(Value::as_str) == Some("Accepted");
            if accepted {
                accepted_start(app, &seen);
            }
        }
        _ => {}
    }
}

/// An accepted remote start: a wait at its EVSE unless a transaction runs there already.
fn accepted_start(app: &mut App2, seen: &RemoteStartSeen) {
    // Without a requested EVSE the station chooses; with one EVSE there is no choice.
    let only = match app.snapshot.evses.as_slice() {
        [only] => Some(only.id),
        _ => None,
    };
    let evse = seen.evse.or(only);
    let what = format!("remote start #{} for {}", seen.remote_start_id, seen.token);
    let Some(evse) = evse else {
        app.notify(
            NoticeLevel::Info,
            format!("{what} accepted: the transaction starts when an EV is plugged in"),
        );
        return;
    };
    let busy = app
        .snapshot
        .evse(evse)
        .is_some_and(|e| e.transaction.is_some() || e.connectors.iter().any(|c| c.ev_connected));
    if busy {
        return;
    }
    let until = ev_connection_timeout(app).map(|t| app.now + t);
    app.ev_waits.end(evse);
    app.ev_waits.waits.push(EvWait {
        evse,
        what: what.clone(),
        until,
    });
    app.notify(
        NoticeLevel::Info,
        format!(
            "{what} accepted on EVSE {evse}: waiting for the EV (p plugs it in on the EVSE tab)"
        ),
    );
}

/// `TxCtrlr.EVConnectionTimeOut`, when the snapshot has it.
fn ev_connection_timeout(app: &App2) -> Option<Duration> {
    app.snapshot
        .variables
        .iter()
        .find(|v| {
            v.component == "TxCtrlr" && v.variable == "EVConnectionTimeOut" && v.instance.is_none()
        })
        .and_then(|v| v.value.as_deref())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

/// Follows one log line of the station: a remote start that failed or an authorization
/// the station dropped ends the wait at that EVSE.
pub fn observe_log(app: &mut App2, record: &LogRecord) {
    let evse_after = |prefix: &str| -> Option<u32> {
        let rest = record.text.split_once(prefix)?.1;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let evse = if record.text.starts_with("remote start on EVSE ") {
        evse_after("remote start on EVSE ")
    } else if record.text.starts_with("EV did not connect to EVSE ") {
        evse_after("EV did not connect to EVSE ")
    } else {
        None
    };
    if let Some(evse) = evse {
        app.ev_waits.end(evse);
    }
}

/// Drops the waits that are over: the EVSE has a transaction or an EV, is faulted (the
/// station drops the authorization on a fault without a log line), is gone, or the timeout
/// passed. Returns whether anything changed.
pub fn prune(app: &mut App2) -> bool {
    let before = app.ev_waits.waits.len();
    let (snapshot, now) = (&app.snapshot, app.now);
    app.ev_waits.waits.retain(|w| {
        let open = snapshot.evse(w.evse).is_some_and(|e| {
            e.transaction.is_none()
                && !e
                    .connectors
                    .iter()
                    .any(|c| c.ev_connected || c.fault || c.status == ConnectorStatus::Faulted)
        });
        open && w.until.is_none_or(|until| until > now)
    });
    app.ev_waits.waits.len() != before
}
