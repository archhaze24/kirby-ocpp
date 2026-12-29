//! The outbound queue of transaction events: ordering, offline delivery and retries.
//!
//! One FIFO holds every `TransactionEvent` of the station, in the order the events were
//! generated (the `seqNo` order of each transaction depends on it). At most one entry is in
//! flight and only the head is ever sent, so a stalled head blocks the events behind it.
//!
//! * A delivered event is removed. Limits and cost in its answer go to the transaction
//!   engine, and `idTokenInfo` goes to the authorization module.
//! * A failure while the link is up (CALLERROR, timeout, bad answer) counts as an attempt: the
//!   head waits `attempts x MessageAttemptInterval` and is sent again unchanged, and it is
//!   discarded after `MessageAttempts` failures (E13).
//! * An event that fails request schema validation is discarded before transmission.
//! * A closed link is not a failed attempt. The queue closes and the entries stay; every
//!   undelivered entry is flagged `offline` (E11.FR.07). Delivery starts again when the boot
//!   or the reconnect has been accepted ([`Station2Actor::flush_queue`]).
//! * At [`QUEUE_CAP`] entries the queue drops every second ordinary `Updated` event
//!   (E12.FR.04/05). It keeps identifiers, the `Transaction.Begin` sample, limit changes,
//!   reached limits and reset or resume events.
//! * Close to twice [`QUEUE_CAP`] entries the station refuses new transactions until the
//!   CSMS takes events again. Above that threshold the queue discards ordinary updates
//!   before repeated fields and finally repeated limit or reset triggers. It always keeps
//!   the head, `Started`, `Ended`, the pending reset checkpoint and the first occurrence
//!   of each protected field or trigger per transaction.

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::actor::{Station2Actor, TimerKey2};
use super::types::{IdTokenRef, Origin2};
use crate::error::CallError;
use crate::ocpp::Protocol;
use crate::ocpp::schema::PayloadKind;
use crate::ocpp::v2::messages::TransactionEventKind;
use crate::ocpp::v2::types::IdToken;
use crate::station::LogLevel;

/// Entries the queue holds before it starts dropping `Updated` events.
const QUEUE_CAP: usize = 4096;

/// A finished `TransactionEvent` waiting for delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedEvent {
    /// The request payload as it goes on the wire.
    pub payload: Value,
    pub evse: u32,
    pub transaction_id: String,
    pub kind: TransactionEventKind,
    pub seq_no: i32,
    /// Delivery attempts that failed so far.
    pub attempts: u32,
    /// The event was generated or queued while the link was down.
    pub offline: bool,
}

/// The queued events, as persisted.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QueuePersist {
    pub events: Vec<QueuedEvent>,
}

/// The queue of transaction events.
#[derive(Debug)]
pub(crate) struct TxQueue {
    events: VecDeque<QueuedEvent>,
    /// Delivery is allowed: the registration was accepted and the link has not dropped since.
    open: bool,
    /// The head has been handed to the call engine and not answered yet.
    in_flight: bool,
    cap: usize,
}

impl Default for TxQueue {
    fn default() -> Self {
        Self {
            events: VecDeque::new(),
            open: false,
            in_flight: false,
            cap: QUEUE_CAP,
        }
    }
}

/// Sets `offline: true` in a request payload.
fn set_offline(payload: &mut Value) {
    if let Some(object) = payload.as_object_mut() {
        object.insert("offline".to_owned(), Value::Bool(true));
    }
}

/// The token a `TransactionEvent` payload carries, if any.
fn event_token(payload: &Value) -> Option<IdTokenRef> {
    let token: IdToken = serde_json::from_value(payload.get("idToken")?.clone()).ok()?;
    // The EVCCID of an ISO 15118-20 EV (Q01.FR.02) is not part of the token.
    Some(super::iso15118::without_evccid(IdTokenRef::from_wire(
        token,
    )))
}

/// One flag per field and trigger, independent of how many distinct values the CSMS sends.
type Priorities = ([bool; 5], [bool; 7]);

fn priorities(payload: &Value) -> Priorities {
    let reason = payload.get("triggerReason").and_then(Value::as_str);
    let begin = payload
        .get("meterValue")
        .and_then(Value::as_array)
        .is_some_and(|values| {
            values.iter().any(|value| {
                value
                    .get("sampledValue")
                    .and_then(Value::as_array)
                    .is_some_and(|samples| {
                        samples.iter().any(|sample| {
                            sample.get("context").and_then(Value::as_str)
                                == Some("Transaction.Begin")
                        })
                    })
            })
        });
    let fields = [
        payload.get("evse").is_some(),
        payload.get("idToken").is_some(),
        payload.pointer("/transactionInfo/remoteStartId").is_some(),
        payload.pointer("/transactionInfo/tariffId").is_some(),
        begin,
    ];
    let triggers = [
        reason == Some("LimitSet"),
        reason == Some("EnergyLimitReached"),
        reason == Some("TimeLimitReached"),
        reason == Some("CostLimitReached"),
        reason == Some("SoCLimitReached"),
        reason == Some("TxResumed"),
        reason == Some("ResetCommand"),
    ];
    (fields, triggers)
}

/// Drops every second `Updated` event after the first one, never the head (it may be in
/// flight). Keeps once-only fields and limit or reset/resume events. Returns how many were dropped.
fn thin_updated(events: &mut VecDeque<QueuedEvent>) -> usize {
    let updated: Vec<usize> = events
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, event)| {
            event.kind == TransactionEventKind::Updated
                && priorities(&event.payload) == Priorities::default()
        })
        .map(|(index, _)| index)
        .collect();
    let mut dropped = 0;
    // From the back, so the remaining indices stay valid.
    for index in updated.into_iter().skip(1).step_by(2).rev() {
        if events.remove(index).is_some() {
            dropped += 1;
        }
    }
    dropped
}

impl Station2Actor {
    /// Whether events of transaction `id` (any transaction for `None`) are queued.
    pub(super) fn queue_has_messages_for(&self, id: Option<&str>) -> bool {
        match id {
            Some(id) => self
                .queue
                .events
                .iter()
                .any(|event| event.transaction_id == id),
            None => !self.queue.events.is_empty(),
        }
    }

    /// Leave room for the two events (`Started` and `Ended`) a new transaction adds at least.
    pub(super) fn queue_full(&self) -> bool {
        self.queue.events.len().saturating_add(2) > self.queue.cap.saturating_mul(2)
    }

    /// The queued events, oldest first.
    #[cfg(test)]
    pub(super) fn queued_events(&self) -> Vec<QueuedEvent> {
        self.queue.events.iter().cloned().collect()
    }

    /// Lowers the capacity so a test can reach it.
    #[cfg(test)]
    pub(super) fn set_queue_cap(&mut self, cap: usize) {
        self.queue.cap = cap;
    }

    /// A trigger can repeat an identifier, and a running transaction can change limits
    /// indefinitely. Keep the first occurrence of each kind per transaction, even if it
    /// comes after the threshold. Only discard repeats when ordinary updates run out.
    fn trim_excess(&mut self) -> usize {
        let events = &mut self.queue.events;
        let excess = events
            .len()
            .saturating_sub(self.queue.cap.saturating_mul(2));
        if excess == 0 {
            return 0;
        }
        let mut seen = BTreeMap::<&str, Priorities>::new();
        let mut ordinary = Vec::new();
        let mut repeated_fields = Vec::new();
        let mut repeated_triggers = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let (fields, triggers) = priorities(&event.payload);
            let (seen_fields, seen_triggers) = seen.entry(&event.transaction_id).or_default();
            let previous = seen_fields.iter_mut().chain(seen_triggers);
            let mut first = false;
            for (known, present) in previous.zip(fields.into_iter().chain(triggers)) {
                first |= present && !*known;
                *known |= present;
            }
            if index == 0
                || event.kind != TransactionEventKind::Updated
                || first
                || self.persistence.reset_checkpoint_blocks(event)
            {
                continue;
            }
            if triggers.contains(&true) {
                repeated_triggers.push(index);
            } else if fields.contains(&true) {
                repeated_fields.push(index);
            } else {
                ordinary.push(index);
            }
        }
        let mut candidates: Vec<_> = ordinary
            .into_iter()
            .chain(repeated_fields)
            .chain(repeated_triggers)
            .take(excess)
            .collect();
        candidates.sort_unstable();
        let dropped = candidates.len();
        let mut remove = candidates.into_iter().peekable();
        let mut index = 0;
        events.retain(|_| {
            let keep = remove.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
        dropped
    }

    /// Adds an event at the end without writing the state file or sending anything.
    pub(super) fn queue_enqueue(&mut self, event: QueuedEvent) {
        let full = self.queue.events.len() >= self.queue.cap;
        let mut dropped = if full {
            thin_updated(&mut self.queue.events)
        } else {
            0
        };
        self.queue.events.push_back(event);
        if full {
            dropped += self.trim_excess();
            if dropped > 0 {
                self.log(
                    LogLevel::Warn,
                    format!("transaction event queue full: dropped {dropped} Updated event(s)"),
                );
            } else {
                self.log(
                    LogLevel::Warn,
                    "transaction event queue full: nothing can be dropped, keeping every event"
                        .to_owned(),
                );
            }
        }
        self.sync_queue_count();
    }

    /// Adds an event, keeps it on disk and sends it when delivery is open.
    pub(super) fn queue_push(&mut self, event: QueuedEvent) {
        self.persistence.track_reset_checkpoint_event(&event);
        self.queue_enqueue(event);
        self.flush_now();
        self.queue_pump();
    }

    fn sync_queue_count(&mut self) {
        self.state.queued_events = u32::try_from(self.queue.events.len()).unwrap_or(u32::MAX);
    }

    /// Starts delivering the queue. Called after an accepted boot and after a reconnect with
    /// an accepted registration.
    pub(super) fn flush_queue(&mut self) {
        self.queue.open = true;
        self.queue_pump();
    }

    /// The link went down: marks every undelivered event as generated offline and stops
    /// delivery until the next flush.
    pub(super) fn queue_mark_offline(&mut self) {
        self.queue.open = false;
        self.timers.cancel(&TimerKey2::TxRetry);
        let mut changed = false;
        for event in &mut self.queue.events {
            if !event.offline {
                event.offline = true;
                set_offline(&mut event.payload);
                changed = true;
            }
        }
        if changed {
            self.mark_dirty();
        }
    }

    /// Sends the head of the queue if delivery is open and nothing is in flight or waiting
    /// for a retry.
    pub(super) fn queue_pump(&mut self) {
        if !self.queue.open
            || self.queue.in_flight
            || self.link.conn.is_none()
            || !self.registration_accepted()
            || self.timers.is_armed(&TimerKey2::TxRetry)
        {
            return;
        }
        let Some(head) = self.queue.events.front() else {
            return;
        };
        if self.persistence.reset_checkpoint_blocks(head) {
            return;
        }
        let payload = head.payload.clone();
        // Set before the call: a refused call runs the continuation before it returns.
        self.queue.in_flight = true;
        self.call_raw(
            Origin2::Station,
            "TransactionEvent",
            payload,
            true,
            Box::new(Station2Actor::on_tx_event_result),
        );
    }

    fn on_tx_event_result(&mut self, result: Result<Value, CallError>) {
        self.queue.in_flight = false;
        match result {
            Ok(answer) => {
                let Some(done) = self.queue.events.pop_front() else {
                    return;
                };
                self.sync_queue_count();
                // The delivered event is gone. Apply the answer before flushing because the
                // hooks can change or end the transaction and queue more events.
                self.on_tx_event_limits(done.evse, &done.transaction_id, &answer);
                if let Some(info) = answer.get("idTokenInfo") {
                    let token = event_token(&done.payload);
                    self.on_id_token_info(done.evse, &done.transaction_id, token, info);
                }
                if done.kind == TransactionEventKind::Ended {
                    if let Some(cost) = answer.get("totalCost").and_then(Value::as_f64) {
                        self.on_ended_cost(done.evse, &done.transaction_id, cost);
                    }
                    // C20, C21, C22: a card payment is settled once its transaction ended.
                    self.payment_on_ended(&done.transaction_id, &done.payload, &answer);
                }
                // ISO 15118: charging needs wait for the events of their transaction.
                self.iso_flush_needs();
                self.flush_now();
                self.queue_pump();
            }
            Err(
                CallError::Closed { .. }
                | CallError::NotConnected
                | CallError::NotRegistered { .. },
            ) => {
                // Not a failed attempt: the entry waits for the next flush.
                self.queue.open = false;
            }
            Err(error) => self.on_tx_event_failed(&error),
        }
    }

    /// The head was not accepted: waits and retries, or discards it after the last attempt.
    fn on_tx_event_failed(&mut self, error: &CallError) {
        let Some(head) = self.queue.events.front_mut() else {
            return;
        };
        head.attempts += 1;
        let attempts = head.attempts;
        let seq_no = head.seq_no;
        let limit = self.tx_attempts().max(1);
        if attempts >= limit
            || matches!(error, CallError::Schema(violation) if violation.kind == PayloadKind::Request)
        {
            let discarded = self.queue.events.pop_front();
            self.sync_queue_count();
            self.log(
                LogLevel::Error,
                format!(
                    "TransactionEvent seqNo {seq_no} discarded after {attempts} failed attempt(s): {error}"
                ),
            );
            if let Some(done) = discarded.filter(|done| done.kind == TransactionEventKind::Ended) {
                // The payment is settled all the same, with the cost the station knows.
                self.payment_on_ended(&done.transaction_id, &done.payload, &Value::Null);
            }
            self.iso_flush_needs();
            self.flush_now();
            self.queue_pump();
        } else {
            let delay = self.tx_attempt_interval() * attempts;
            self.log(
                LogLevel::Warn,
                format!(
                    "TransactionEvent seqNo {seq_no} not accepted (attempt {attempts} of {limit}), retrying in {}s",
                    delay.as_secs()
                ),
            );
            self.timers.set(TimerKey2::TxRetry, delay);
            self.mark_dirty();
        }
    }

    /// The retry delay of the event at the head of the queue elapsed.
    pub(super) fn on_tx_retry_timer(&mut self) {
        self.queue_pump();
    }

    /// The queued events, for the state file.
    pub(super) fn queue_persist(&self) -> QueuePersist {
        QueuePersist {
            events: self.queue.events.iter().cloned().collect(),
        }
    }

    /// Takes back the persisted queue at start. The restored events go in front of anything
    /// queued before (an ended transaction), and every one of them counts as offline: the
    /// process was down.
    pub(super) fn queue_restore(&mut self, queue: QueuePersist) {
        let v21 = self.protocol() == Protocol::V21;
        for mut event in queue.events.into_iter().rev() {
            event.offline = true;
            set_offline(&mut event.payload);
            if !v21 && let Some(payload) = event.payload.as_object_mut() {
                payload.remove("costDetails");
                if let Some(info) = payload
                    .get_mut("transactionInfo")
                    .and_then(Value::as_object_mut)
                {
                    info.remove("tariffId");
                    info.remove("transactionLimit");
                }
            }
            self.queue.events.push_front(event);
        }
        let dropped = self.trim_excess();
        if dropped > 0 {
            self.queue.events.shrink_to_fit();
            self.log(
                LogLevel::Warn,
                format!("dropped {dropped} Updated event(s) while restoring the queue"),
            );
        }
        self.sync_queue_count();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tokio::sync::{broadcast, mpsc};

    use super::*;
    use crate::clock::SystemClock;
    use crate::config::StationConfig;
    use crate::ocpp::v2::messages::TriggerReason;
    use crate::ocpp::v2::types::{IdTokenType, StopReason};

    fn actor() -> Station2Actor {
        let (_commands_tx, commands) = mpsc::channel(1);
        let (events, _) = broadcast::channel(16);
        let config = StationConfig::new("ws://127.0.0.1:1/").without_persistence();
        Station2Actor::new(config, Arc::new(SystemClock), commands, events, None).0
    }

    fn event(kind: TransactionEventKind, seq_no: i32) -> QueuedEvent {
        QueuedEvent {
            payload: json!({"seqNo": seq_no}),
            evse: 1,
            transaction_id: "tx".to_owned(),
            kind,
            seq_no,
            attempts: 0,
            offline: false,
        }
    }

    fn seqs(events: &VecDeque<QueuedEvent>) -> Vec<i32> {
        events.iter().map(|e| e.seq_no).collect()
    }

    #[test]
    fn tariff_review_restore_strips_only_2_1_cost_and_limit_fields() {
        let mut actor = actor();
        let mut queued = event(TransactionEventKind::Ended, 1);
        queued.payload = json!({
            "seqNo":1,"costDetails":{},
            "transactionInfo":{"transactionId":"tx","tariffId":"tariff","transactionLimit":{}}
        });
        actor.queue_restore(QueuePersist {
            events: vec![queued],
        });
        assert_eq!(
            actor.queue_persist().events[0].payload,
            json!({"seqNo":1,"offline":true,"transactionInfo":{"transactionId":"tx"}})
        );
    }

    #[test]
    fn thinning_drops_every_second_updated_and_keeps_the_head() {
        let mut events: VecDeque<_> = [
            event(TransactionEventKind::Started, 0),
            event(TransactionEventKind::Updated, 1),
            event(TransactionEventKind::Updated, 2),
            event(TransactionEventKind::Updated, 3),
            event(TransactionEventKind::Updated, 4),
            event(TransactionEventKind::Updated, 5),
            event(TransactionEventKind::Ended, 6),
        ]
        .into();
        // Updated after the head: 1, 2, 3, 4, 5; the second, fourth go: 2 and 4.
        assert_eq!(thin_updated(&mut events), 2);
        assert_eq!(seqs(&events), [0, 1, 3, 5, 6]);
    }

    #[test]
    fn thinning_never_drops_the_head_even_when_it_is_updated() {
        let mut events: VecDeque<_> = [
            event(TransactionEventKind::Updated, 1),
            event(TransactionEventKind::Updated, 2),
            event(TransactionEventKind::Updated, 3),
        ]
        .into();
        // The head is excluded: the candidates are 2 and 3; 3 is the second.
        assert_eq!(thin_updated(&mut events), 1);
        assert_eq!(seqs(&events), [1, 2]);
    }

    #[test]
    fn thinning_never_drops_started_or_ended() {
        let mut events: VecDeque<_> = [
            event(TransactionEventKind::Started, 0),
            event(TransactionEventKind::Ended, 1),
            event(TransactionEventKind::Started, 0),
            event(TransactionEventKind::Ended, 1),
        ]
        .into();
        assert_eq!(thin_updated(&mut events), 0);
        assert_eq!(events.len(), 4);
    }

    #[test]
    fn thinning_keeps_updated_events_with_once_only_fields() {
        let carrying = |seq_no: i32, extra: Value| {
            let mut e = event(TransactionEventKind::Updated, seq_no);
            if let (Some(payload), Some(extra)) = (e.payload.as_object_mut(), extra.as_object()) {
                payload.extend(extra.clone());
            }
            e
        };
        let mut events: VecDeque<_> = [
            event(TransactionEventKind::Started, 0),
            event(TransactionEventKind::Updated, 1),
            carrying(2, json!({"evse": {"id": 1}})),
            carrying(3, json!({"idToken": {"idToken": "T", "type": "Local"}})),
            carrying(4, json!({"transactionInfo": {"remoteStartId": 7}})),
            carrying(
                5,
                json!({"meterValue": [{"sampledValue": [{"context": "Transaction.Begin"}]}]}),
            ),
            carrying(6, json!({"transactionInfo": {"tariffId": "A"}})),
            carrying(
                7,
                json!({"triggerReason": "RunningCost", "costDetails": {}}),
            ),
            event(TransactionEventKind::Updated, 8),
            event(TransactionEventKind::Ended, 9),
        ]
        .into();
        // The second candidate is a running cost update.
        assert_eq!(thin_updated(&mut events), 1);
        assert_eq!(seqs(&events), [0, 1, 2, 3, 4, 5, 6, 8, 9]);
    }

    #[test]
    fn thinning_keeps_limit_and_resume_events() {
        let reasons = [
            "LimitSet",
            "LimitSet",
            "EnergyLimitReached",
            "TimeLimitReached",
            "CostLimitReached",
            "SoCLimitReached",
            "TxResumed",
            "ResetCommand",
        ];
        let mut events = VecDeque::from([event(TransactionEventKind::Started, 0)]);
        for (seq, reason) in (1..).zip(reasons) {
            let mut protected = event(TransactionEventKind::Updated, seq * 2);
            protected.payload["triggerReason"] = json!(reason);
            events.push_back(event(TransactionEventKind::Updated, seq * 2 - 1));
            events.push_back(protected);
        }
        assert_eq!(thin_updated(&mut events), 4);
        assert_eq!(seqs(&events), [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 16]);
    }

    #[test]
    fn repeated_priority_updates_cannot_grow_one_transaction_without_bound() {
        let mut payloads = vec![
            json!({"triggerReason":"CablePluggedIn","evse":{"id":1}}),
            json!({"triggerReason":"Trigger","evse":{"id":1}}),
            json!({"idToken":{"idToken":"T","type":"Local"}}),
            json!({"transactionInfo":{"remoteStartId":7}}),
            json!({"transactionInfo":{"tariffId":"A"}}),
            json!({"meterValue":[{"sampledValue":[{"context":"Transaction.Begin"}]}]}),
        ];
        for reason in [
            "LimitSet",
            "EnergyLimitReached",
            "TimeLimitReached",
            "CostLimitReached",
            "SoCLimitReached",
            "TxResumed",
            "ResetCommand",
        ] {
            payloads.push(json!({"triggerReason": reason}));
        }
        for payload in payloads {
            let mut actor = actor();
            actor.set_queue_cap(2);
            actor.queue_enqueue(event(TransactionEventKind::Started, 0));
            for seq in 1..=64 {
                let mut update = event(TransactionEventKind::Updated, seq);
                update.payload = payload.clone();
                if payload["triggerReason"] == "LimitSet" {
                    update.payload["transactionInfo"] = json!({"transactionLimit":{"maxCost":seq}});
                }
                actor.queue_enqueue(update);
                assert!(actor.state.queued_events <= 4, "{payload}: {seq}");
            }
            actor.queue_enqueue(event(TransactionEventKind::Ended, 65));
            let kept = seqs(&actor.queue.events);
            assert!(kept.len() <= 4, "{payload}: {kept:?}");
            assert!(kept.starts_with(&[0, 1]), "{payload}: {kept:?}");
            assert!(kept.ends_with(&[64, 65]), "{payload}: {kept:?}");
        }
    }

    #[test]
    fn the_first_essential_fields_are_kept_for_each_transaction() {
        let mut actor = actor();
        actor.set_queue_cap(3);
        for seq in 0..64 {
            let mut update = event(TransactionEventKind::Updated, seq);
            update.transaction_id = format!("tx-{}", seq % 2);
            update.payload["evse"] = json!({"id":seq % 2 + 1});
            if seq >= 2 {
                update.payload["idToken"] = json!({"idToken":"T","type":"Local"});
            }
            actor.queue_enqueue(update);
        }
        let kept = seqs(&actor.queue.events);
        assert!(kept.len() <= 6, "{kept:?}");
        assert!(kept.starts_with(&[0, 1, 2, 3]), "{kept:?}");
        assert!(kept.windows(2).all(|pair| pair[0] < pair[1]), "{kept:?}");
    }

    #[test]
    fn restoring_an_oversized_queue_drops_repeats_before_limits() {
        let mut actor = actor();
        actor.set_queue_cap(3);
        let mut events = vec![event(TransactionEventKind::Started, 0)];
        for seq in 1..=6 {
            let mut update = event(TransactionEventKind::Updated, seq);
            if seq <= 2 {
                update.payload["triggerReason"] = json!("LimitSet");
            } else if seq != 5 {
                update.payload["evse"] = json!({"id":1});
            }
            events.push(update);
        }
        events.push(event(TransactionEventKind::Ended, 7));
        actor.queue_restore(QueuePersist { events });
        assert_eq!(seqs(&actor.queue.events), [0, 1, 2, 3, 6, 7]);
        assert_eq!(actor.state.queued_events, 6);
        assert!(actor.queue.events.iter().all(|e| e.offline));
    }

    #[test]
    fn a_single_updated_event_is_kept() {
        let mut events: VecDeque<_> = [
            event(TransactionEventKind::Started, 0),
            event(TransactionEventKind::Updated, 1),
        ]
        .into();
        assert_eq!(thin_updated(&mut events), 0);
    }

    #[tokio::test]
    async fn the_queue_stays_bounded_and_refuses_new_transactions_when_full() {
        let mut actor = actor();
        actor.set_queue_cap(4);
        let (reply, _answer) = tokio::sync::oneshot::channel();
        actor.cmd_plug_in(1, reply);
        let token = IdTokenRef::new("TAG", IdTokenType::KeyCode);
        // The CSMS never answers: every session leaves a `Started` and an `Ended` event.
        let mut started = 0;
        for _ in 0..20 {
            if actor
                .on_authorized(1, token.clone(), None, TriggerReason::Authorized)
                .is_ok()
            {
                started += 1;
                actor.on_deauthorized(1, TriggerReason::StopAuthorized, StopReason::Local);
            }
        }
        let queued = actor.queued_events();
        assert!(queued.len() <= 8, "the queue grew to {}", queued.len());
        assert!(started < 20, "every session started: {started}");
        assert!(actor.queue_full());
        assert!(actor.active_tx(1).is_none());
        let refused = actor.on_authorized(1, token, None, TriggerReason::Authorized);
        assert!(
            refused.is_err(),
            "a new transaction started on a full queue"
        );
        assert!(actor.active_tx(1).is_none());
        assert_eq!(actor.queued_events().len(), queued.len());
    }

    #[test]
    fn offline_flag_is_written_into_the_payload() {
        let mut payload = json!({"seqNo": 3});
        set_offline(&mut payload);
        assert_eq!(payload, json!({"seqNo": 3, "offline": true}));
        // A payload that is not an object is left alone.
        let mut odd = json!(7);
        set_offline(&mut odd);
        assert_eq!(odd, json!(7));
    }
}
