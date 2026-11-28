//! Validation and correlation of CSMS recordings before replay.
//!
//! The whole file is checked before anything binds or sends. The plan keeps the CSMS CALLs in
//! recorded order and, per station, the identities of the transaction starts they refer to.

use std::collections::{BTreeMap, HashMap, HashSet};

use kirby_csms_core::ObservedIdToken;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::frame::{Direction, Frame};
use kirby_ocpp_core::recording::{Entry, Recording, Role, holds_redacted};
use serde_json::Value;

use crate::headless::sanitize;

/// Characters of a recorded protocol name shown in an error.
const MAX_SHOWN_PROTOCOL: usize = 40;

/// Longest station id and `idTag` the plan accepts.
const MAX_STATION_ID: usize = 128;
const MAX_ID_TAG: usize = kirby_csms_core::MAX_OBSERVED_ID_TAG;
const MAX_V2_TRANSACTION_ID: usize = 36;
/// Most transaction starts kept per station: recorded in the plan, live in the runner.
pub(super) const MAX_LIVE_STARTS: usize = 1024;

const TRANSACTION_ID: &str = "/transactionId";
const PROFILE_TRANSACTION_ID: &str = "/chargingProfile/transactionId";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum TransactionId {
    Number(i32),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TransactionMapping {
    pub start: usize,
    pub pointer: &'static str,
}

/// A CALL the CSMS sent in the recording.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub station: String,
    pub elapsed_ms: u64,
    pub action: String,
    /// The recorded payload, unchanged; placeholders such as `${x}` are literal text.
    pub payload: Value,
    /// Which start supplied the recorded transaction id and where to replace it.
    pub transaction: Option<TransactionMapping>,
    /// The recording holds a CALLERROR as the answer.
    pub expect_error: bool,
    /// The station was booted (answer `Accepted`) before this CALL in the recording.
    pub needs_boot: bool,
}

/// The identity of a recorded start, in the order it arrived for its station.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecordedStart {
    V16 {
        connector: u32,
        id_tag: String,
    },
    V2 {
        evse: Option<u32>,
        id_token: ObservedIdToken,
        seq_no: Option<u32>,
    },
}

#[derive(Debug)]
pub(super) struct StationPlan {
    pub protocol: Protocol,
    pub starts: Vec<RecordedStart>,
}

impl StationPlan {
    fn record_start(&mut self, start: RecordedStart) -> Result<usize, String> {
        let position = self.starts.len();
        if position >= MAX_LIVE_STARTS {
            return Err(format!(
                "a station started more than {MAX_LIVE_STARTS} transactions in the recording"
            ));
        }
        self.starts.push(start);
        Ok(position)
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    pub steps: Vec<Step>,
    pub stations: BTreeMap<String, StationPlan>,
    /// Recorded time from the first to the last replayed CALL.
    pub span_ms: u64,
}

struct Pending {
    outbound: bool,
    action: String,
    /// Index into `steps` (outbound) or into the station's starts (a StartTransaction).
    index: Option<usize>,
}

#[derive(Default)]
struct StationScratch {
    session: u64,
    /// Active recorded transaction ids, indexed by their start position.
    active: Vec<Option<TransactionId>>,
    boot_answered: bool,
}

impl StationScratch {
    fn end_transaction(&mut self, id: &TransactionId) {
        for active in &mut self.active {
            if active.as_ref() == Some(id) {
                *active = None;
            }
        }
    }
}

fn transaction_id(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|id| i32::try_from(id).ok())
}

fn v2_transaction_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.chars().take(MAX_V2_TRANSACTION_ID + 1).count() <= MAX_V2_TRANSACTION_ID
    })
}

fn holds_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|item| holds_key(item, key)),
        Value::Object(fields) => {
            fields.contains_key(key) || fields.values().any(|item| holds_key(item, key))
        }
        _ => false,
    }
}

fn holds_unmapped_id(value: &Value, allowed: &[&str]) -> bool {
    let (Some((head, tail)), Some(fields)) = (allowed.split_first(), value.as_object()) else {
        return holds_key(value, "transactionId");
    };
    fields.iter().any(|(key, value)| {
        if key == head {
            holds_unmapped_id(value, tail)
        } else {
            key == "transactionId" || holds_key(value, "transactionId")
        }
    })
}

fn active_start(
    active: &[Option<TransactionId>],
    id: &TransactionId,
    missing: impl FnOnce() -> String,
) -> Result<usize, String> {
    let mut matching = active
        .iter()
        .enumerate()
        .filter(|(_, tx)| tx.as_ref() == Some(id));
    let first = matching.next().map(|(position, _)| position);
    if matching.next().is_some() {
        return Err("a recorded transaction id is active more than once".into());
    }
    first.ok_or_else(missing)
}

fn v2_mapping(
    action: &str,
    payload: &Value,
    scratch: &StationScratch,
) -> Result<Option<TransactionMapping>, String> {
    let (pointer, allowed): (Option<&str>, &[&str]) = match action {
        "RequestStopTransaction"
        | "GetTransactionStatus"
        | "CostUpdated"
        | "ChangeTransactionTariff"
        | "UsePriorityCharging" => (Some(TRANSACTION_ID), &["transactionId"]),
        "SetChargingProfile" => (
            Some(PROFILE_TRANSACTION_ID),
            &["chargingProfile", "transactionId"],
        ),
        _ => (None, &[]),
    };
    if holds_unmapped_id(payload, allowed) {
        return Err(format!(
            "a recorded {} carries a transaction id where the replay cannot map it",
            kirby_ocpp_core::text::escape_unsafe(action)
        ));
    }
    let Some((pointer, value)) =
        pointer.and_then(|pointer| Some((pointer, payload.pointer(pointer)?)))
    else {
        return Ok(None);
    };
    let missing = || {
        format!(
            "a recorded {} names a transaction that was not started earlier in the recording",
            kirby_ocpp_core::text::escape_unsafe(action)
        )
    };
    let id = TransactionId::Text(v2_transaction_id(value).ok_or_else(missing)?.to_owned());
    let start = active_start(&scratch.active, &id, missing)?;
    Ok(Some(TransactionMapping { start, pointer }))
}

fn record_transaction_event(
    payload: &Value,
    station: &mut StationPlan,
    scratch: &mut StationScratch,
) -> Result<(), String> {
    let id = payload
        .pointer("/transactionInfo/transactionId")
        .and_then(v2_transaction_id);
    match payload.get("eventType").and_then(Value::as_str) {
        Some("Started") => {
            let id = id.ok_or("a recorded TransactionEvent has no valid transaction identity")?;
            let id = TransactionId::Text(id.to_owned());
            let seq_no = payload
                .get("seqNo")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            if let Some(index) = scratch
                .active
                .iter()
                .position(|active| active.as_ref() == Some(&id))
            {
                if seq_no.is_some()
                    && matches!(station.starts.get(index), Some(RecordedStart::V2 { seq_no: first, .. }) if *first == seq_no)
                {
                    return Ok(());
                }
                return Err("a recorded TransactionEvent Started repeats an active transaction with another seqNo".into());
            }
            station.record_start(RecordedStart::V2 {
                evse: payload
                    .pointer("/evse/id")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                id_token: ObservedIdToken::from_transaction_event(payload),
                seq_no,
            })?;
            scratch.active.push(Some(id));
        }
        Some("Ended") => {
            if let Some(id) = id {
                scratch.end_transaction(&TransactionId::Text(id.to_owned()));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate the entire file before the runner sends any CALL.
#[allow(clippy::too_many_lines)]
pub(super) fn plan(recording: &Recording) -> Result<Plan, String> {
    if recording.header.role != Role::Csms || recording.header.ocpp_version != "1.6" {
        return Err("expected an OCPP 1.6 CSMS recording".into());
    }
    if !recording.is_complete() || recording.ignored_lines != 0 {
        return Err("the recording is incomplete or contains unknown lines".into());
    }
    let Some(end) = &recording.end else {
        return Err("the recording has no end line".into());
    };
    if end.commands != 0 || end.frames != recording.entries.len() as u64 {
        return Err("the recording frame count does not match its end line".into());
    }
    let mut pending = HashMap::<(String, bool, String), Pending>::new();
    let mut steps = Vec::<Step>::new();
    let mut stations = BTreeMap::<String, StationPlan>::new();
    let mut scratch = HashMap::<String, StationScratch>::new();
    let mut previous_ms = 0;
    for (index, entry) in recording.entries.iter().enumerate() {
        let Entry::Frame(line) = entry else {
            return Err("a CSMS recording cannot contain commands".into());
        };
        if line.seq != index as u64
            || line.elapsed_ms < previous_ms
            || line.elapsed_ms > end.elapsed_ms
        {
            return Err("the recording sequence or elapsed time is invalid".into());
        }
        previous_ms = line.elapsed_ms;
        let Some(station) = line.station.as_ref().filter(|s| {
            !s.is_empty()
                && s.len() <= MAX_STATION_ID
                && !s.chars().any(kirby_ocpp_core::text::is_unsafe_char)
        }) else {
            return Err("a frame has an invalid station id".into());
        };
        if line.session == 0 {
            return Err("a frame has an invalid session".into());
        }
        // A recording without the key (or with null) predates it or has no subprotocol: 1.6.
        let token = line.protocol.as_deref().unwrap_or(Protocol::V16.token());
        let Some(protocol) = Protocol::from_token(token) else {
            let shown: String = kirby_ocpp_core::text::escape_unsafe(token)
                .chars()
                .take(MAX_SHOWN_PROTOCOL)
                .collect();
            return Err(format!(
                "a session used the protocol \"{shown}\"; only ocpp1.6, ocpp2.0.1 and ocpp2.1 sessions can be replayed"
            ));
        };
        let scratch_entry = scratch.entry(station.clone()).or_default();
        if scratch_entry.session == 0 {
            scratch_entry.session = line.session;
        } else if scratch_entry.session != line.session {
            return Err(
                "a station has more than one session in the recording; record one connection per station"
                    .into(),
            );
        }
        let station_plan = stations
            .entry(station.clone())
            .or_insert_with(|| StationPlan {
                protocol,
                starts: Vec::new(),
            });
        if station_plan.protocol != protocol {
            return Err(format!(
                "a session of station {} changes its protocol",
                sanitize(station)
            ));
        }
        let Some(value) = &line.frame else {
            return Err("a recording frame is missing or truncated".into());
        };
        if line.truncated_bytes.is_some() || line.invalid_bytes.is_some() {
            return Err("a recording frame is truncated or invalid".into());
        }
        let frame = Frame::parse_for(protocol, &value.to_string())
            .map_err(|_| "a recording frame is malformed")?;
        if frame.id().is_empty() {
            return Err("a recording frame has an empty message id".into());
        }
        let outbound = line.direction == Direction::Out;
        match frame {
            Frame::Call {
                id,
                action,
                payload,
            } => {
                if action.is_empty() {
                    return Err("a recording CALL has an empty action".into());
                }
                let mut slot = None;
                if outbound {
                    if holds_redacted(&payload) {
                        return Err(
                            "a recorded CALL holds a redacted value (a credential is never replayed)"
                                .into(),
                        );
                    }
                    let transaction = if protocol != Protocol::V16 {
                        v2_mapping(&action, &payload, scratch_entry)?
                    } else if action == "RemoteStopTransaction" {
                        if payload.as_object().is_some_and(|fields| {
                            fields.values().any(|v| holds_key(v, "transactionId"))
                        }) {
                            return Err(
                                "a recorded RemoteStopTransaction carries a nested transaction id; only the top-level one is supported"
                                    .into(),
                            );
                        }
                        let id = payload
                            .get("transactionId")
                            .and_then(transaction_id)
                            .ok_or(
                                "a recorded RemoteStopTransaction has no valid transaction id",
                            )?;
                        let start = active_start(
                            &scratch_entry.active,
                            &TransactionId::Number(id),
                            || {
                                "a recorded RemoteStopTransaction names a transaction that was not started and answered earlier in the recording".into()
                            },
                        )?;
                        Some(TransactionMapping {
                            start,
                            pointer: TRANSACTION_ID,
                        })
                    } else if holds_key(&payload, "transactionId") {
                        return Err(format!(
                            "a recorded {} carries a transaction id; only RemoteStopTransaction is supported",
                            kirby_ocpp_core::text::escape_unsafe(&action)
                        ));
                    } else {
                        None
                    };
                    slot = Some(steps.len());
                    steps.push(Step {
                        station: station.clone(),
                        elapsed_ms: line.elapsed_ms,
                        action: action.clone(),
                        payload,
                        transaction,
                        expect_error: false,
                        needs_boot: scratch_entry.boot_answered,
                    });
                } else if protocol != Protocol::V16 {
                    if action == "TransactionEvent" {
                        record_transaction_event(&payload, station_plan, scratch_entry)?;
                    }
                } else if action == "StartTransaction" {
                    let connector = payload
                        .get("connectorId")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok());
                    let id_tag = payload
                        .get("idTag")
                        .and_then(Value::as_str)
                        .filter(|tag| tag.len() <= MAX_ID_TAG);
                    let (Some(connector), Some(id_tag)) = (connector, id_tag) else {
                        return Err("a recorded StartTransaction has no valid identity".into());
                    };
                    slot = Some(station_plan.record_start(RecordedStart::V16 {
                        connector,
                        id_tag: id_tag.to_owned(),
                    })?);
                    scratch_entry.active.push(None);
                } else if action == "StopTransaction" {
                    let id = payload
                        .get("transactionId")
                        .and_then(transaction_id)
                        .ok_or("a recorded StopTransaction has no valid transaction id")?;
                    scratch_entry.end_transaction(&TransactionId::Number(id));
                }
                let key = (station.clone(), outbound, id);
                if pending
                    .insert(
                        key,
                        Pending {
                            outbound,
                            action,
                            index: slot,
                        },
                    )
                    .is_some()
                {
                    return Err("a recording contains ambiguous concurrent CALL ids".into());
                }
            }
            Frame::Send { .. } | Frame::CallResultError { .. } => {}
            reply => {
                let key = (station.clone(), !outbound, reply.id().to_owned());
                let Some(call) = pending.remove(&key) else {
                    return Err("a recording reply has no matching CALL".into());
                };
                if call.outbound {
                    if let Some(step) = call.index.and_then(|index| steps.get_mut(index)) {
                        step.expect_error = !matches!(reply, Frame::CallResult { .. });
                    }
                } else if let Frame::CallResult { payload, .. } = &reply {
                    match call.action.as_str() {
                        "StartTransaction" if protocol == Protocol::V16 => {
                            let id = payload.get("transactionId").and_then(transaction_id);
                            if id.is_none()
                                || payload
                                    .pointer("/idTagInfo/status")
                                    .and_then(Value::as_str)
                                    .is_none()
                            {
                                return Err(
                                    "a recorded StartTransaction reply is missing transaction identity"
                                        .into(),
                                );
                            }
                            if let Some(slot) = call
                                .index
                                .and_then(|index| scratch_entry.active.get_mut(index))
                            {
                                *slot = id.map(TransactionId::Number);
                            }
                        }
                        "BootNotification"
                            if payload.get("status").and_then(Value::as_str)
                                == Some("Accepted") =>
                        {
                            scratch_entry.boot_answered = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    // An unanswered station CALL (a fault that stayed silent) changes nothing for the replay,
    // except a start, whose live counterpart could not be tied to a recorded answer.
    if pending
        .values()
        .any(|call| call.outbound || call.index.is_some())
    {
        return Err("a recorded CSMS CALL or StartTransaction has no matching reply".into());
    }
    let (Some(first), Some(last)) = (steps.first(), steps.last()) else {
        return Err("the recording contains no CSMS CALLs".into());
    };
    let span_ms = last.elapsed_ms - first.elapsed_ms;
    // Only stations that receive a CALL are waited for.
    let recipients: HashSet<_> = steps.iter().map(|step| step.station.as_str()).collect();
    stations.retain(|station, _| recipients.contains(station.as_str()));
    Ok(Plan {
        steps,
        stations,
        span_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn recording(frames: Vec<Value>) -> Recording {
        let count = frames.len();
        let mut lines = vec![
            json!({"type":"header", "schema":1, "ocpp_version":"1.6", "role":"csms"}).to_string(),
        ];
        for (seq, mut frame) in frames.into_iter().enumerate() {
            frame["type"] = json!("frame");
            frame["seq"] = json!(seq);
            frame["elapsed_ms"] = json!(seq);
            lines.push(frame.to_string());
        }
        lines.push(
            json!({"type":"end", "frames":count, "commands":0, "elapsed_ms":count}).to_string(),
        );
        Recording::parse(format!("{}\n", lines.join("\n")).as_bytes()).unwrap()
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "call sites pass json! literals"
    )]
    fn frame(direction: &str, session: u64, value: Value) -> Value {
        json!({"station":"CP-1", "session":session, "direction":direction, "frame":value})
    }

    fn sample() -> Recording {
        recording(vec![
            frame(
                "in",
                1,
                json!([2,"s","StartTransaction",{"connectorId":1,"idTag":"${literal}"}]),
            ),
            frame(
                "out",
                1,
                json!([3,"s",{"transactionId":7,"idTagInfo":{"status":"Accepted"}}]),
            ),
            frame(
                "out",
                1,
                json!([2,"x","RemoteStopTransaction",{"transactionId":7}]),
            ),
            frame("in", 1, json!([3,"x",{"status":"Accepted"}])),
        ])
    }

    fn renumber(record: &mut Recording) {
        for (seq, entry) in record.entries.iter_mut().enumerate() {
            if let Entry::Frame(line) = entry {
                line.seq = seq as u64;
                line.elapsed_ms = seq as u64;
            }
        }
        let end = record.end.as_mut().unwrap();
        end.frames = record.entries.len() as u64;
        end.elapsed_ms = record.entries.len() as u64;
    }

    #[test]
    fn ties_a_stop_to_its_start_and_keeps_payloads_literal() {
        let result = plan(&sample()).unwrap();
        assert_eq!(result.steps.len(), 1);
        assert_eq!(
            result.steps[0].transaction,
            Some(TransactionMapping {
                start: 0,
                pointer: TRANSACTION_ID
            })
        );
        assert_eq!(result.steps[0].payload["transactionId"], 7);
        assert_eq!(
            result.stations["CP-1"].starts[0],
            RecordedStart::V16 {
                connector: 1,
                id_tag: "${literal}".to_owned()
            }
        );
        assert!(!result.steps[0].expect_error);
    }

    #[test]
    fn accepts_1_6_sessions_with_or_without_a_recorded_protocol() {
        for protocol in [None, Some(json!(null)), Some(json!("ocpp1.6"))] {
            let mut record = sample();
            for entry in &mut record.entries {
                if let Entry::Frame(line) = entry {
                    line.protocol = protocol.as_ref().and_then(Value::as_str).map(str::to_owned);
                }
            }
            plan(&record).unwrap();
        }
    }

    #[test]
    fn rejects_an_unsupported_session_protocol_with_a_clean_message() {
        for protocol in ["OCPP1.6", "ocpp1.6 ", ""] {
            let mut record = sample();
            if let Entry::Frame(line) = &mut record.entries[2] {
                line.protocol = Some(protocol.to_owned());
            }
            let error = plan(&record).unwrap_err();
            assert_eq!(
                error,
                format!(
                    "a session used the protocol \"{protocol}\"; only ocpp1.6, ocpp2.0.1 and ocpp2.1 sessions can be replayed"
                )
            );
        }
        let hostile = format!("ocpp2.0.1\u{1b}[31m\n{}", "x".repeat(10_000));
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[0] {
            line.protocol = Some(hostile);
        }
        let error = plan(&record).unwrap_err();
        assert!(
            !error.chars().any(kirby_ocpp_core::text::is_unsafe_char),
            "{error:?}"
        );
        assert!(error.len() < 300, "{}", error.len());
    }

    #[test]
    fn rejects_protocol_changes_in_one_session() {
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[2] {
            line.protocol = Some("ocpp2.0.1".into());
        }
        assert_eq!(
            plan(&record).unwrap_err(),
            "a session of station CP-1 changes its protocol"
        );
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "call sites pass json! literals"
    )]
    fn v2_frame(direction: &str, value: Value) -> Value {
        let mut line = frame(direction, 1, value);
        line["station"] = json!("CP-2");
        line["protocol"] = json!("ocpp2.0.1");
        line
    }

    fn event(id: &str, kind: &str, tx: &str) -> Value {
        v2_frame(
            "in",
            json!([2,id,"TransactionEvent",{
                "eventType":kind,"transactionInfo":{"transactionId":tx},
                "evse":{"id":2},"idToken":{"idToken":"A","type":"Central"}
            }]),
        )
    }

    #[test]
    fn replay_v2_keeps_multibyte_start_tokens() {
        let token = "é".repeat(255);
        let mut start = event("s", "Started", "tx");
        start["frame"][3]["idToken"]["idToken"] = json!(token);
        let frames = [
            start,
            v2_frame(
                "out",
                json!([2,"r","RequestStopTransaction",{"transactionId":"tx"}]),
            ),
            v2_frame("in", json!([3,"r",{"status":"Accepted"}])),
        ];
        let plan = plan(&recording(
            frames
                .into_iter()
                .map(|mut frame| {
                    frame["protocol"] = json!("ocpp2.1");
                    frame
                })
                .collect(),
        ))
        .unwrap();
        let RecordedStart::V2 { id_token, .. } = &plan.stations["CP-2"].starts[0] else {
            panic!("expected a 2.x start");
        };
        assert_eq!(id_token, &ObservedIdToken::Present(token));
    }

    #[test]
    fn replay_v2_counts_a_retried_recorded_start_once() {
        let mut start = event("s", "Started", "tx");
        start["frame"][3]["seqNo"] = json!(0);
        let mut retry = start.clone();
        retry["frame"][1] = json!("retry");
        let plan = plan(&recording(vec![
            start,
            v2_frame("out", json!([4, "s", "InternalError", "", {}])),
            retry,
            v2_frame("out", json!([3, "retry", {}])),
            v2_frame(
                "out",
                json!([2,"r","RequestStopTransaction",{"transactionId":"tx"}]),
            ),
            v2_frame("in", json!([3,"r",{"status":"Accepted"}])),
        ]))
        .unwrap();
        assert_eq!(plan.stations["CP-2"].starts.len(), 1);
        assert_eq!(plan.steps[0].transaction.unwrap().start, 0);
    }

    #[test]
    fn maps_v2_calls_in_a_mixed_recording() {
        for protocol in ["ocpp2.0.1", "ocpp2.1"] {
            let mut frames = vec![
                frame("out", 1, json!([2,"r","Reset",{"type":"Soft"}])),
                frame("in", 1, json!([3,"r",{"status":"Accepted"}])),
            ];
            let mut v2 = vec![event("s", "Started", "old"), event("e", "Ended", "old")];
            if protocol == "ocpp2.1" {
                v2.push(v2_frame("in", json!([6, "send", "NotifyEvent", {}])));
            }
            for (index, (action, payload)) in [
                ("RequestStopTransaction", json!({"transactionId":"tx"})),
                ("GetTransactionStatus", json!({"transactionId":"tx"})),
                ("CostUpdated", json!({"transactionId":"tx"})),
                ("ChangeTransactionTariff", json!({"transactionId":"tx"})),
                ("UsePriorityCharging", json!({"transactionId":"tx"})),
                (
                    "SetChargingProfile",
                    json!({"evseId":2,"chargingProfile":{
                        "chargingProfilePurpose":"TxProfile","transactionId":"tx"
                    }}),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                v2.push(event(&format!("s{index}"), "Started", "tx"));
                v2.push(v2_frame(
                    "out",
                    json!([2, index.to_string(), action, payload]),
                ));
                v2.push(v2_frame("in", json!([3, index.to_string(), {}])));
                v2.push(event(&format!("e{index}"), "Ended", "tx"));
            }
            frames.extend(v2.into_iter().map(|mut line| {
                line["protocol"] = json!(protocol);
                line
            }));
            let planned = plan(&recording(frames)).unwrap();
            assert_eq!(planned.stations.len(), 2);
            assert_eq!(planned.steps.len(), 7);
            assert_eq!(planned.stations["CP-1"].protocol, Protocol::V16);
            assert_eq!(planned.stations["CP-2"].protocol.token(), protocol);
            assert_eq!(
                planned.stations["CP-2"].starts[1],
                RecordedStart::V2 {
                    evse: Some(2),
                    id_token: ObservedIdToken::Present("A".into()),
                    seq_no: None,
                }
            );
            for (index, pointer) in [TRANSACTION_ID; 5]
                .into_iter()
                .chain([PROFILE_TRANSACTION_ID])
                .enumerate()
            {
                assert_eq!(
                    planned.steps[index + 1].transaction,
                    Some(TransactionMapping {
                        start: index + 1,
                        pointer
                    })
                );
            }
        }
    }

    #[test]
    fn rejects_invalid_v2_transaction_correlation() {
        let missing = v2_frame(
            "in",
            json!([2,"s","TransactionEvent",{"eventType":"Started"}]),
        );
        let mut start = event("s", "Started", "tx");
        start["frame"][3]["seqNo"] = json!(0);
        let stop = v2_frame(
            "out",
            json!([2,"r","RequestStopTransaction",{"transactionId":"tx"}]),
        );
        let end = event("e", "Ended", "tx");
        let another = event("s2", "Started", "tx");
        let mut other_seq = another.clone();
        other_seq["frame"][3]["seqNo"] = json!(1);
        let no_start = "a recorded RequestStopTransaction names a transaction that was not started earlier in the recording";
        let wrong_seq =
            "a recorded TransactionEvent Started repeats an active transaction with another seqNo";
        for (frames, message) in [
            (
                vec![missing],
                "a recorded TransactionEvent has no valid transaction identity",
            ),
            (vec![stop.clone()], no_start),
            (vec![start.clone(), end, stop.clone()], no_start),
            (vec![start.clone(), another, stop.clone()], wrong_seq),
            (vec![start, other_seq, stop], wrong_seq),
        ] {
            assert_eq!(plan(&recording(frames)).unwrap_err(), message);
        }
        for (action, payload) in [
            ("GetVariables", json!({"transactionId":"tx"})),
            (
                "RequestStopTransaction",
                json!({"transactionId":"tx","customData":[{"transactionId":"tx"}]}),
            ),
            (
                "SetChargingProfile",
                json!({"chargingProfile":[{"transactionId":"tx"}]}),
            ),
            (
                "SetChargingProfile",
                json!({"chargingProfile":{"transactionId":"tx"},"transactionId":"tx"}),
            ),
        ] {
            let call = v2_frame("out", json!([2, "r", action, payload]));
            assert_eq!(
                plan(&recording(vec![call])).unwrap_err(),
                format!(
                    "a recorded {action} carries a transaction id where the replay cannot map it"
                )
            );
        }
    }

    #[test]
    fn caps_recorded_v2_starts_even_when_they_are_unanswered_and_ended() {
        let mut frames = Vec::new();
        for index in 0..MAX_LIVE_STARTS {
            frames.push(event(&format!("s{index}"), "Started", "tx"));
            frames.push(event(&format!("e{index}"), "Ended", "tx"));
        }
        frames.push(v2_frame("out", json!([2, "r", "GetTransactionStatus", {}])));
        frames.push(v2_frame("in", json!([3, "r", {"messagesInQueue":false}])));
        let planned = plan(&recording(frames.clone())).unwrap();
        assert_eq!(planned.stations["CP-2"].starts.len(), MAX_LIVE_STARTS);
        assert_eq!(planned.steps[0].transaction, None);
        frames.push(event("excess", "Started", "tx"));
        assert_eq!(
            plan(&recording(frames)).unwrap_err(),
            format!("a station started more than {MAX_LIVE_STARTS} transactions in the recording")
        );
    }

    #[test]
    fn rejects_gaps_missing_frames_and_incomplete_files() {
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[1] {
            line.seq = 4;
        }
        assert!(plan(&record).is_err());
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[1] {
            line.frame = None;
        }
        assert!(plan(&record).is_err());
        let mut record = sample();
        record.ignored_lines = 1;
        assert!(plan(&record).is_err());
        record.ignored_lines = 0;
        record.end.as_mut().unwrap().incomplete = Some("overflow".into());
        assert!(plan(&record).is_err());
    }

    #[test]
    fn redaction_only_matters_for_replayed_calls() {
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[0] {
            line.frame = Some(json!([2,"s","StartTransaction",{"connectorId":1,"idTag":"***"}]));
        }
        assert!(
            plan(&record).is_ok(),
            "an inbound masked value is never sent"
        );
        let masked = recording(vec![
            frame(
                "out",
                1,
                json!([2,"c","ChangeConfiguration",{"key":"AuthorizationKey","value":"***"}]),
            ),
            frame("in", 1, json!([3,"c",{"status":"Accepted"}])),
        ]);
        assert!(plan(&masked).unwrap_err().contains("redacted"));
    }

    #[test]
    fn rejects_ambiguous_ids_and_several_sessions_of_a_station() {
        let mut record = sample();
        record.entries.insert(1, record.entries[0].clone());
        renumber(&mut record);
        assert!(plan(&record).is_err());
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[2] {
            line.session = 2;
        }
        assert!(plan(&record).unwrap_err().contains("more than one session"));
    }

    #[test]
    fn rejects_unknown_stopped_and_duplicate_transactions() {
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[2] {
            line.frame = Some(json!([2,"x","RemoteStopTransaction",{"transactionId":8}]));
        }
        assert!(plan(&record).is_err());
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[2] {
            line.frame = Some(json!([2, "x", "RemoteStopTransaction", {}]));
        }
        assert!(plan(&record).is_err());
        // The same id twice in a row: ambiguous, whichever start a stop means.
        let mut record = sample();
        let again: Vec<_> = vec![
            frame(
                "in",
                1,
                json!([2,"t","StartTransaction",{"connectorId":2,"idTag":"B"}]),
            ),
            frame(
                "out",
                1,
                json!([3,"t",{"transactionId":7,"idTagInfo":{"status":"Accepted"}}]),
            ),
        ];
        for (offset, value) in again.into_iter().enumerate() {
            let mut line = record.entries[0].clone();
            if let Entry::Frame(frame_line) = &mut line {
                frame_line.frame = Some(value["frame"].clone());
                frame_line.direction = if offset == 0 {
                    Direction::In
                } else {
                    Direction::Out
                };
            }
            record.entries.insert(2 + offset, line);
        }
        renumber(&mut record);
        assert!(plan(&record).unwrap_err().contains("more than once"));
    }

    #[test]
    fn rejects_a_nested_transaction_id_in_a_remote_stop() {
        let mut record = sample();
        if let Entry::Frame(line) = &mut record.entries[2] {
            line.frame = Some(json!([2,"x","RemoteStopTransaction",{
                "transactionId":7,"x":{"transactionId":99}
            }]));
        }
        let error = plan(&record).unwrap_err();
        assert!(error.contains("nested"), "{error}");
    }

    #[test]
    fn rejects_more_recorded_starts_than_the_runner_keeps() {
        let start = |id: u32| {
            [
                frame(
                    "in",
                    1,
                    json!([2,format!("s{id}"),"StartTransaction",{"connectorId":1,"idTag":"A"}]),
                ),
                frame(
                    "out",
                    1,
                    json!([3,format!("s{id}"),{"transactionId":id,"idTagInfo":{"status":"Accepted"}}]),
                ),
            ]
        };
        let build = |count: u32| {
            let mut frames: Vec<Value> = (1..=count).flat_map(start).collect();
            frames.push(frame(
                "out",
                1,
                json!([2,"x","RemoteStopTransaction",{"transactionId":1}]),
            ));
            frames.push(frame("in", 1, json!([3,"x",{"status":"Accepted"}])));
            recording(frames)
        };
        #[allow(clippy::cast_possible_truncation, reason = "the limit is 1024")]
        let limit = MAX_LIVE_STARTS as u32;
        assert!(plan(&build(limit)).is_ok());
        let error = plan(&build(limit + 1)).unwrap_err();
        assert!(error.contains("more than"), "{error}");
    }

    #[test]
    fn rejects_foreign_transaction_ids_in_other_calls() {
        let record = recording(vec![
            frame(
                "out",
                1,
                json!([2,"p","SetChargingProfile",{"connectorId":1,"csChargingProfiles":{"transactionId":3}}]),
            ),
            frame("in", 1, json!([3,"p",{"status":"Accepted"}])),
        ]);
        assert!(plan(&record).unwrap_err().contains("transaction id"));
    }

    #[test]
    fn unanswered_outbound_calls_are_refused_but_unanswered_inbound_ones_are_not() {
        let silent = recording(vec![frame(
            "out",
            1,
            json!([2,"r","Reset",{"type":"Soft"}]),
        )]);
        assert!(plan(&silent).is_err());
        let heartbeat = recording(vec![
            frame("in", 1, json!([2, "h", "Heartbeat", {}])),
            frame("out", 1, json!([2,"r","Reset",{"type":"Soft"}])),
            frame("in", 1, json!([4, "r", "NotSupported", "", {}])),
        ]);
        let planned = plan(&heartbeat).unwrap();
        assert!(planned.steps[0].expect_error);
    }

    #[test]
    fn a_boot_before_the_call_becomes_a_prerequisite() {
        let record = recording(vec![
            frame("out", 1, json!([2,"a","Reset",{"type":"Soft"}])),
            frame("in", 1, json!([3,"a",{"status":"Accepted"}])),
            frame(
                "in",
                1,
                json!([2,"b","BootNotification",{"chargePointVendor":"V","chargePointModel":"M"}]),
            ),
            frame(
                "out",
                1,
                json!([3,"b",{"status":"Accepted","currentTime":"2026-01-01T00:00:00Z","interval":60}]),
            ),
            frame("out", 1, json!([2,"c","Reset",{"type":"Hard"}])),
            frame("in", 1, json!([3,"c",{"status":"Accepted"}])),
        ]);
        let planned = plan(&record).unwrap();
        assert_eq!(
            planned
                .steps
                .iter()
                .map(|s| s.needs_boot)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(planned.span_ms, 4);
    }
}
