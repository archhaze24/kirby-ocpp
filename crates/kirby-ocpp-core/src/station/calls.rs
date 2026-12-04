//! Outbound CALLs of the station actor.
//!
//! # Design: reply future + continuation
//!
//! The actor never awaits a CSMS round trip. [`StationActor::call_raw`] stores a future
//! that polls the connection's reply channel and returns `Internal::CallDone{token, ..}`.
//! The actor polls those futures alongside its event sources and keeps the *continuation*
//! for that token in a map: a boxed `FnOnce(&mut StationActor, Result<Value, CallError>)`. When
//! `CallDone` arrives the actor looks the continuation up and runs it **inside the
//! actor loop**, so it may mutate any state and answer a waiting command without locks.
//! Continuations capture what they need (a command's `oneshot` reply, a connector id).
//!
//! * Exactly-once: a continuation is removed from the map before it runs; it runs
//!   either from `CallDone` or from [`StationActor::fail_pending_calls`] (connection lost,
//!   disconnect, shutdown), never both.
//! * The connection serializes CALLs on the wire, so the continuations of two calls run
//!   in the order the calls were sent.
//! * **Retries** for `StartTransaction` / `StopTransaction` / `MeterValues`
//!   ([`is_transaction_message`]): the reply future loops
//!   `TransactionMessageAttempts` times, waiting `TransactionMessageRetryInterval` times the
//!   number of transmissions so far before each retry (values read when the call is made). A retry is queued behind CALLs made
//!   since the first attempt, so retries may reorder; only a `MeterValues` retry is dropped
//!   once the `StopTransaction` of its transaction was queued ([`RetryGuard`]). CALLERROR, timeout and schema violations
//!   are retried, a closed connection is not. The future is aborted when the connection
//!   goes away and the continuation then gets `Closed`, so retries never outlive a link.
//! * **Gating** ([`Origin`]): until `BootNotification` was `Accepted` only `BootNotification`
//!   may be sent. While `Pending`, messages the CSMS asked for with `TriggerMessage`
//!   ([`Origin::Triggered`]) are allowed as well (OCPP 1.6 section 4.2). [`Origin::Raw`]
//!   (the `SendRaw` command, for negative testing) bypasses the gate.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{AbortHandle, Abortable};
use futures_util::stream::FuturesUnordered;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::actor::{Internal, StationActor};
use super::command::Outcome;
use crate::error::{CallError, StationError};
use crate::ocpp::action::OutboundAction;
use crate::ocpp::types::RegistrationStatus;
use crate::platform::time;
use crate::station::event::LogLevel;
use crate::ws::{Connection, PendingReply};

/// Answer channel of a command.
pub(super) type Reply = oneshot::Sender<Result<Outcome, StationError>>;

/// Runs once, inside the actor, when a CALL has been answered or failed.
pub(super) type Continuation = Box<dyn FnOnce(&mut StationActor, Result<Value, CallError>) + Send>;

/// Why a message is being sent; decides whether the registration gate lets it through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Spontaneous or user-initiated.
    Station,
    /// Asked for by the CSMS with `TriggerMessage`.
    Triggered,
    /// `SendRaw`: no gating, no retries.
    Raw,
}

/// A CALL that has been handed to the connection and not completed yet.
pub(super) struct PendingCall {
    pub(super) action: String,
    pub(super) origin: Origin,
    pub(super) task: AbortHandle,
    pub(super) continuation: Continuation,
    /// `MeterValues` with retries: set once the transaction's `StopTransaction` was queued.
    pub(super) retry_guard: Option<RetryGuard>,
}

/// Lets the actor stop the retries of a transaction's `MeterValues` once its stop is sent.
/// The retry future holds the lock while it checks the flag and queues the retry, so a retry
/// is either queued before the `StopTransaction` or not at all.
#[derive(Clone)]
pub(super) struct RetryGuard {
    tx: i32,
    stopped: Arc<Mutex<bool>>,
}

/// The actions that are retried (TS `isTransactionMessage`).
pub fn is_transaction_message(action: &str) -> bool {
    matches!(
        action,
        "StartTransaction" | "StopTransaction" | "MeterValues"
    )
}

/// `true` if a failed attempt of a transaction message should be tried again.
fn retryable(error: &CallError) -> bool {
    !matches!(
        error,
        CallError::NotConnected | CallError::Closed { .. } | CallError::NotRegistered { .. }
    )
}

/// Retry plan of one CALL.
struct Attempts {
    connection: Connection,
    name: String,
    payload: Value,
    timeout: Duration,
    validate: bool,
    tries: u32,
    interval: Duration,
    guard: Option<RetryGuard>,
    log: mpsc::UnboundedSender<Internal>,
}

impl Attempts {
    /// Waits for `first`, then retries retryable failures. A request that cannot be queued
    /// (schema, serialisation, closed link) would fail the same way again: no retry.
    async fn run(self, first: Result<PendingReply, CallError>) -> Result<Value, CallError> {
        let Self {
            connection,
            name,
            payload,
            timeout,
            validate,
            tries: attempts,
            interval,
            guard,
            log,
        } = self;
        let name = name.as_str();
        let mut attempt = 1;
        let mut queued = first;
        loop {
            let outcome = queued?.wait().await;
            match outcome {
                Err(error) if attempt < attempts && retryable(&error) => {
                    let delay = interval.saturating_mul(attempt);
                    let _ = log.send(Internal::Log(
                        LogLevel::Warn,
                        format!(
                            "{name} attempt {attempt}/{attempts} failed: {error}; retrying in {}s",
                            delay.as_secs()
                        ),
                    ));
                    time::sleep(delay).await;
                    if !connection.is_open() {
                        return Err(CallError::Closed { code: None });
                    }
                    attempt += 1;
                    let enqueue =
                        || connection.enqueue(name, payload.clone(), Some(timeout), validate);
                    let retry = match &guard {
                        Some(guard) => {
                            let stopped = guard
                                .stopped
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if *stopped { None } else { Some(enqueue()) }
                        }
                        None => Some(enqueue()),
                    };
                    let Some(retry) = retry else {
                        let _ = log.send(Internal::Log(
                            LogLevel::Info,
                            format!("{name} retry dropped: the transaction was already stopped"),
                        ));
                        return Err(error);
                    };
                    queued = retry;
                }
                other => return other,
            }
        }
    }
}

impl StationActor {
    /// Whether a message `action` of `origin` may be sent in the current registration state.
    pub(super) fn may_send(&self, action: &str, origin: Origin) -> Result<(), CallError> {
        let allowed = match (origin, self.state.registration) {
            (Origin::Raw, _) => true,
            (_, _) if action == "BootNotification" => true,
            (_, Some(RegistrationStatus::Accepted))
            | (Origin::Triggered, Some(RegistrationStatus::Pending)) => true,
            _ => false,
        };
        if allowed {
            return Ok(());
        }
        Err(CallError::NotRegistered {
            action: action.to_owned(),
            state: self
                .state
                .registration
                .map_or_else(|| "unregistered".to_owned(), |s| s.as_str().to_owned()),
        })
    }

    /// Sends a CALL and runs `continuation` with its outcome. Never blocks. If the
    /// message cannot be sent at all, the continuation runs immediately with the error.
    pub(super) fn call_raw(
        &mut self,
        origin: Origin,
        action: &str,
        payload: Value,
        validate: bool,
        continuation: Continuation,
    ) {
        let Some(connection) = self.link.conn.clone() else {
            continuation(self, Err(CallError::NotConnected));
            return;
        };
        if let Err(error) = self.may_send(action, origin) {
            continuation(self, Err(error));
            return;
        }

        let token = self.next_call_token;
        self.next_call_token += 1;
        let generation = self.link.generation;
        let (attempts, interval) = if origin != Origin::Raw && is_transaction_message(action) {
            (
                self.registry.transaction_message_attempts(),
                self.registry.transaction_message_retry_interval(),
            )
        } else {
            (1, Duration::ZERO)
        };
        let timeout = self.config.call_timeout();
        let results = self.internal_tx.clone();
        let name = action.to_owned();

        if action == "StopTransaction" {
            // A retried sample must not overtake the stop of its transaction.
            if let Some(tx) = payload.get("transactionId").and_then(Value::as_i64) {
                for call in self.calls.values() {
                    if let Some(guard) = call.retry_guard.as_ref().filter(|g| i64::from(g.tx) == tx)
                    {
                        *guard
                            .stopped
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                    }
                }
            }
        }
        let retry_guard = (attempts > 1 && action == "MeterValues")
            .then(|| {
                let tx = payload.get("transactionId").and_then(Value::as_i64)?;
                Some(RetryGuard {
                    tx: i32::try_from(tx).ok()?,
                    stopped: Arc::new(Mutex::new(false)),
                })
            })
            .flatten();
        // Queue the first attempt synchronously, in call order: the order in which reply
        // futures are polled must not reorder offline samples and their StopTransaction.
        let first = connection.enqueue(&name, payload.clone(), Some(timeout), validate);
        let (task, registration) = AbortHandle::new_pair();
        self.call_results.push(Box::pin({
            let name = name.clone();
            let guard = retry_guard.clone();
            async move {
                let plan = Attempts {
                    connection,
                    name,
                    payload,
                    timeout,
                    validate,
                    tries: attempts,
                    interval,
                    guard,
                    log: results.clone(),
                };
                let result = Abortable::new(plan.run(first), registration)
                    .await
                    .unwrap_or(Err(CallError::Closed { code: None }));
                Internal::CallDone {
                    token,
                    generation,
                    result,
                }
            }
        }));
        self.calls.insert(
            token,
            PendingCall {
                action: name,
                origin,
                task,
                continuation,
                retry_guard,
            },
        );
    }

    /// Typed variant of [`Self::call_raw`] for charge-point-initiated actions.
    pub(super) fn call<A>(
        &mut self,
        origin: Origin,
        request: &A::Req,
        continuation: impl FnOnce(&mut StationActor, Result<A::Res, CallError>) + Send + 'static,
    ) where
        A: OutboundAction,
    {
        let payload = match serde_json::to_value(request) {
            Ok(payload) => payload,
            Err(source) => {
                continuation(
                    self,
                    Err(CallError::Serialize {
                        action: A::NAME.to_owned(),
                        source,
                    }),
                );
                return;
            }
        };
        self.call_raw(
            origin,
            A::NAME,
            payload,
            true,
            Box::new(move |actor, result| {
                let typed = result.and_then(|value| {
                    serde_json::from_value::<A::Res>(value).map_err(|source| CallError::Decode {
                        action: A::NAME.to_owned(),
                        source,
                    })
                });
                continuation(actor, typed);
            }),
        );
    }

    /// `CallDone` arrived from a reply future.
    pub(super) fn on_call_done(
        &mut self,
        token: u64,
        generation: u64,
        result: Result<Value, CallError>,
    ) {
        if generation != self.link.generation {
            return;
        }
        if matches!(
            result,
            Ok(_) | Err(CallError::Rpc { .. } | CallError::Schema(_))
        ) {
            // An answer that came over the wire: its frame was counted.
            self.link.answers_ahead = self.link.answers_ahead.saturating_sub(1);
        }
        let Some(call) = self.calls.remove(&token) else {
            return;
        };
        match &result {
            // The station's own BootNotification handler logs the outcome itself (accepted
            // with the heartbeat and clock details, or pending/rejected): a generic line
            // would repeat it, and would read "accepted" for a rejected boot. A raw or
            // triggered one has no such handler line and keeps the generic one.
            Ok(_) if call.action == "BootNotification" && call.origin == Origin::Station => {}
            Ok(_) => self.log(LogLevel::Success, format!("{} accepted", call.action)),
            Err(error) => self.log(LogLevel::Error, error.to_string()),
        }
        (call.continuation)(self, result);
    }

    /// Stops waiting for the oldest unanswered CALL of `action` (`CancelCall`). The call is
    /// forgotten: its continuation runs once with [`CallError::Cancelled`], and the answer, if
    /// one still arrives, is logged as a frame and dropped (`on_call_done` ignores unknown
    /// tokens). The CALL itself cannot be recalled from the wire.
    ///
    /// Transaction messages are refused: the CSMS may already have acted on them, and the
    /// station state has to follow its answer or the retry logic.
    pub(super) fn cancel_call(&mut self, action: &str) -> Result<(), StationError> {
        if is_transaction_message(action) {
            return Err(StationError::InvalidState {
                connector: None,
                reason: format!("{action} cannot be cancelled: the transaction follows its answer"),
            });
        }
        let token = self
            .calls
            .iter()
            .filter(|(_, call)| call.action == action)
            .map(|(token, _)| *token)
            .min()
            .ok_or_else(|| StationError::InvalidState {
                connector: None,
                reason: format!("no unanswered {action} call to cancel"),
            })?;
        if let Some(call) = self.calls.remove(&token) {
            call.task.abort();
            self.log(LogLevel::Warn, format!("{action} cancelled"));
            (call.continuation)(
                self,
                Err(CallError::Cancelled {
                    action: action.to_owned(),
                }),
            );
        }
        Ok(())
    }

    /// Fails every call in flight (connection lost, disconnect, shutdown): the futures (and
    /// their retry sleeps) are aborted and each continuation runs once with `error()`.
    pub(super) fn fail_pending_calls(&mut self, error: impl Fn() -> CallError) {
        let pending = std::mem::take(&mut self.calls);
        let mut ordered: Vec<_> = pending.into_iter().collect();
        ordered.sort_by_key(|(token, _)| *token);
        for (_, call) in ordered {
            call.task.abort();
            (call.continuation)(self, Err(error()));
        }
    }

    /// The connection resolves all reply channels before emitting `Closed`. Poll them
    /// locally before tearing down the link, including futures not polled previously.
    /// Retry timers remain pending and are aborted by `fail_pending_calls`.
    pub(super) fn finish_answered_calls(&mut self) {
        let mut ready = Vec::new();
        // Poll each future exactly once, bypassing both stream fairness and Tokio's
        // cooperative budget: a ready reply must not be mistaken for a pending one.
        for future in std::mem::take(&mut self.call_results) {
            if let Some(Internal::CallDone {
                token,
                generation,
                result,
            }) = tokio::task::unconstrained(future).now_or_never()
            {
                ready.push((token, generation, result));
            }
        }
        ready.sort_by_key(|(token, _, _)| *token);
        for (token, generation, result) in ready {
            self.on_call_done(token, generation, result);
        }
    }

    /// Wire order for an incoming CALL: answers to our CALLs that arrived before it (counted
    /// from their frames, `Link::answers_ahead`) are handled first, so a CALL the CSMS sends
    /// right after accepting our `BootNotification` finds the station registered. The
    /// connection resolves an answer's reply channel before it reads the next frame, so those
    /// futures are ready. Answers that arrived after the CALL stay queued.
    pub(super) fn finish_answers_ahead(&mut self) {
        if self.link.answers_ahead == 0 {
            return;
        }
        let mut ready = Vec::new();
        let waiting = FuturesUnordered::new();
        for mut future in std::mem::take(&mut self.call_results) {
            match tokio::task::unconstrained(&mut future).now_or_never() {
                Some(Internal::CallDone {
                    token,
                    generation,
                    result,
                }) => ready.push((token, generation, result)),
                Some(other) => waiting.push(std::future::ready(other).boxed()),
                None => waiting.push(future),
            }
        }
        self.call_results = waiting;
        // CALLs are answered in the order they were sent, which is token order.
        ready.sort_by_key(|(token, _, _)| *token);
        let ahead = self.link.answers_ahead.min(ready.len());
        for (token, generation, result) in ready.split_off(ahead) {
            self.call_results.push(
                std::future::ready(Internal::CallDone {
                    token,
                    generation,
                    result,
                })
                .boxed(),
            );
        }
        for (token, generation, result) in ready {
            self.on_call_done(token, generation, result);
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;

    fn actor() -> StationActor {
        let (_, commands) = mpsc::channel(1);
        let (events, _) = tokio::sync::broadcast::channel(16);
        StationActor::new(
            crate::config::StationConfig::new("ws://localhost/ocpp").without_persistence(),
            Arc::new(crate::clock::SystemClock),
            commands,
            events,
            None,
        )
        .0
    }

    fn close(actor: &mut StationActor) {
        actor.on_connection_event(crate::ws::ConnectionEvent::Closed {
            code: Some(1001),
            reason: String::new(),
            by_us: false,
        });
    }

    fn queued_call(actor: &mut StationActor) -> oneshot::Receiver<Result<Value, CallError>> {
        let (reply, result) = oneshot::channel();
        actor.call_raw(
            Origin::Raw,
            "Heartbeat",
            serde_json::json!({}),
            false,
            Box::new(move |_, outcome| {
                let _ = reply.send(outcome);
            }),
        );
        result
    }

    #[tokio::test]
    async fn close_preserves_received_callresult_before_waiter_runs() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        let mut outcome = queued_call(&mut actor);
        let payload = serde_json::json!({"currentTime": "2026-11-10T00:00:00Z"});
        reply().send(Ok(payload.clone())).unwrap();
        close(&mut actor);
        assert_eq!(outcome.try_recv().unwrap().unwrap(), payload);
        assert!(actor.calls.is_empty());
    }

    #[tokio::test]
    async fn close_preserves_received_callerror_before_waiter_runs() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        let mut outcome = queued_call(&mut actor);
        reply()
            .send(Err(CallError::Rpc {
                action: "Heartbeat".to_owned(),
                code: crate::ocpp::frame::ErrorCode::InternalError,
                description: "test failure".to_owned(),
                details: serde_json::json!({}),
            }))
            .unwrap();
        close(&mut actor);
        assert!(matches!(
            outcome.try_recv().unwrap(),
            Err(CallError::Rpc { .. })
        ));
        assert!(actor.calls.is_empty());
    }

    #[tokio::test]
    async fn close_fails_unanswered_call_once() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        let mut outcome = queued_call(&mut actor);
        let pending = reply();
        close(&mut actor);
        assert!(matches!(
            outcome.try_recv().unwrap(),
            Err(CallError::Closed { code: Some(1001) })
        ));
        assert!(actor.calls.is_empty());
        drop(pending);
    }

    fn assert_teardown_preserves_replies(teardown: impl FnOnce(&mut StationActor)) {
        use super::super::command::Command;
        use crate::ocpp::frame::ErrorCode;

        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        let mut send_heartbeat = || {
            let (sender, outcome) = oneshot::channel();
            actor.execute(
                Command::SendRaw {
                    action: "Heartbeat".to_owned(),
                    payload: serde_json::json!({}),
                    validate: true,
                },
                sender,
            );
            outcome
        };
        let mut success = send_heartbeat();
        let mut failure = send_heartbeat();
        let mut unanswered = send_heartbeat();
        let payload = serde_json::json!({"currentTime": "2026-11-10T00:00:00Z"});
        let details = serde_json::json!({"test": true});
        reply().send(Ok(payload.clone())).unwrap();
        reply()
            .send(Err(CallError::Rpc {
                action: "Heartbeat".to_owned(),
                code: ErrorCode::InternalError,
                description: "test failure".to_owned(),
                details: details.clone(),
            }))
            .unwrap();
        let _pending = reply();

        teardown(&mut actor);

        let success = success.try_recv().unwrap();
        let failure = failure.try_recv().unwrap();
        assert!(
            matches!(&success, Ok(Outcome::Response { payload: actual }) if *actual == payload)
                && matches!(
                    &failure,
                    Err(StationError::Call(CallError::Rpc {
                        action,
                        code: ErrorCode::InternalError,
                        description,
                        details: actual,
                    })) if action == "Heartbeat" && description == "test failure" && *actual == details
                ),
            "expected a CALLRESULT and CALLERROR, got {success:?} and {failure:?}"
        );
        assert!(matches!(
            unanswered.try_recv().unwrap(),
            Err(StationError::Call(CallError::Closed { code: None }))
        ));
        assert!(actor.calls.is_empty());
    }

    #[tokio::test]
    async fn teardown_preserves_replies_on_disconnect() {
        assert_teardown_preserves_replies(StationActor::disconnect);
    }

    #[tokio::test]
    async fn teardown_preserves_replies_on_reset_reconnect() {
        assert_teardown_preserves_replies(StationActor::reconnect_for_hard_reset);
    }

    #[tokio::test]
    async fn close_drains_more_replies_than_the_cooperative_budget() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        let mut outcomes = Vec::new();
        for number in 0..300 {
            outcomes.push(queued_call(&mut actor));
            reply().send(Ok(serde_json::json!(number))).unwrap();
        }
        close(&mut actor);
        for (number, mut outcome) in outcomes.into_iter().enumerate() {
            assert_eq!(
                outcome.try_recv().unwrap().unwrap(),
                serde_json::json!(number)
            );
        }
        assert!(actor.calls.is_empty());
        assert!(actor.call_results.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn transaction_retry_wait_grows_with_each_failed_transmission() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection.clone());
        actor.state.registration = Some(RegistrationStatus::Accepted);
        actor.registry.change("TransactionMessageAttempts", "3");
        actor
            .registry
            .change("TransactionMessageRetryInterval", "60");
        actor.call_raw(
            Origin::Station,
            "MeterValues",
            serde_json::json!({"transactionId": 7}),
            false,
            Box::new(|_, _| {}),
        );

        for delay in [60, 120] {
            reply()
                .send(Err(CallError::Timeout {
                    action: "MeterValues".to_owned(),
                    after: Duration::from_secs(1),
                }))
                .unwrap();
            assert!(actor.call_results.next().now_or_never().is_none());
            tokio::time::advance(Duration::from_secs(delay - 1)).await;
            assert!(actor.call_results.next().now_or_never().is_none());

            // A newly queued CALL must be next in line until the retry deadline.
            let marker = connection
                .enqueue("Heartbeat", serde_json::json!({}), None, false)
                .unwrap();
            reply().send(Ok(serde_json::json!({}))).unwrap();
            assert!(
                matches!(marker.wait().now_or_never(), Some(Ok(_))),
                "transaction resent before the {delay}s retry delay elapsed"
            );

            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(actor.call_results.next().now_or_never().is_none());
        }
        reply().send(Ok(serde_json::json!({}))).unwrap();
        assert!(matches!(
            actor.call_results.next().now_or_never(),
            Some(Some(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn close_cancels_a_pending_transaction_retry() {
        let mut actor = actor();
        let (connection, mut reply) = Connection::test_reply_channel();
        actor.link.conn = Some(connection);
        actor.state.registration = Some(RegistrationStatus::Accepted);
        actor.registry.change("TransactionMessageAttempts", "3");
        actor
            .registry
            .change("TransactionMessageRetryInterval", "60");
        let (sender, mut outcome) = oneshot::channel();
        actor.call_raw(
            Origin::Station,
            "MeterValues",
            serde_json::json!({"transactionId": 7}),
            false,
            Box::new(move |_, result| {
                let _ = sender.send(result);
            }),
        );
        reply()
            .send(Err(CallError::Timeout {
                action: "MeterValues".to_owned(),
                after: Duration::from_secs(1),
            }))
            .unwrap();
        // Poll the ready failure into the retry timer without advancing time.
        assert!(actor.call_results.next().now_or_never().is_none());
        close(&mut actor);
        assert!(matches!(
            outcome.try_recv().unwrap(),
            Err(CallError::Closed { code: Some(1001) })
        ));
        assert!(actor.calls.is_empty());
        assert!(actor.call_results.is_empty());
    }

    fn raw_data_transfer() -> super::super::command::Command {
        super::super::command::Command::SendRaw {
            action: "DataTransfer".to_owned(),
            payload: serde_json::json!({"vendorId": "acme"}),
            validate: false,
        }
    }

    type Queued = crate::ws::TestQueued;

    fn expect_slot(queued: Option<Queued>) -> oneshot::Sender<u64> {
        match queued {
            Some(Queued::Slot(ready)) => ready,
            Some(Queued::Call(action)) => panic!("expected a slot, got a {action} CALL"),
            None => panic!("expected a slot, nothing is queued"),
        }
    }

    #[tokio::test]
    async fn a_slot_granted_before_later_calls_waits_again() {
        let mut actor = actor();
        let (connection, mut queued) = Connection::test_queue_channel();
        actor.link.conn = Some(connection);
        let ticket = crate::ticket::CommandTicket::new();
        let (reply, mut answer) = oneshot::channel();
        actor.dispatch(raw_data_transfer(), reply, Some(ticket.clone()));
        let ready = expect_slot(queued());

        // The actor queues a CALL after the slot, and the grant comes with the count before it.
        let _heartbeat = queued_call(&mut actor);
        ready.send(0).unwrap();
        let slot = actor.deferrals.next().await;
        actor.on_slot_ready(slot);
        assert!(matches!(queued(), Some(Queued::Call(action)) if action == "Heartbeat"));
        let ready = expect_slot(queued());
        assert!(queued().is_none(), "the command did not run");
        assert_eq!(ticket.state(), crate::ticket::CommandState::Waiting);
        assert!(answer.try_recv().is_err());

        // A grant that counts every CALL lets it run.
        ready.send(1).unwrap();
        let slot = actor.deferrals.next().await;
        actor.on_slot_ready(slot);
        assert_eq!(ticket.state(), crate::ticket::CommandState::Started);
        assert!(matches!(queued(), Some(Queued::Call(action)) if action == "DataTransfer"));
    }

    #[tokio::test]
    async fn a_withdrawn_deferred_command_never_runs() {
        let mut actor = actor();
        let (connection, mut queued) = Connection::test_queue_channel();
        actor.link.conn = Some(connection);
        let ticket = crate::ticket::CommandTicket::new();
        let (reply, mut answer) = oneshot::channel();
        actor.dispatch(raw_data_transfer(), reply, Some(ticket.clone()));
        let ready = expect_slot(queued());

        assert_eq!(ticket.withdraw(), crate::ticket::CommandState::Withdrawn);
        ready.send(0).unwrap();
        let slot = actor.deferrals.next().await;
        actor.on_slot_ready(slot);
        assert!(queued().is_none(), "a withdrawn command queues nothing");
        assert!(matches!(
            answer.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    #[tokio::test]
    async fn a_withdrawn_ticket_stops_a_command_that_is_never_deferred() {
        let mut actor = actor();
        let before = actor.state.connectors.len();
        let ticket = crate::ticket::CommandTicket::new();
        let _ = ticket.withdraw();
        let (reply, _answer) = oneshot::channel();
        actor.dispatch(
            super::super::command::Command::AddConnector,
            reply,
            Some(ticket),
        );
        assert_eq!(actor.state.connectors.len(), before);
    }

    #[tokio::test]
    async fn a_deferred_command_whose_link_went_away_runs_offline() {
        let mut actor = actor();
        let (connection, mut queued) = Connection::test_queue_channel();
        actor.link.conn = Some(connection);
        let ticket = crate::ticket::CommandTicket::new();
        let (reply, mut answer) = oneshot::channel();
        actor.dispatch(raw_data_transfer(), reply, Some(ticket.clone()));
        let _ready = expect_slot(queued());

        close(&mut actor);
        actor.redispatch_stale();
        assert_eq!(ticket.state(), crate::ticket::CommandState::Started);
        assert!(matches!(
            answer.try_recv(),
            Ok(Err(StationError::NotConnected))
        ));
    }

    #[tokio::test]
    async fn a_parked_command_runs_once_the_closing_link_is_gone() {
        let mut actor = actor();
        let (connection, mut queued) = Connection::test_queue_channel();
        actor.link.conn = Some(connection);
        let ticket = crate::ticket::CommandTicket::new();
        let (reply, mut answer) = oneshot::channel();
        actor.dispatch(raw_data_transfer(), reply, Some(ticket.clone()));
        // The closing connection drops the slot before the actor sees the close.
        drop(expect_slot(queued()));
        let slot = actor.deferrals.next().await;
        actor.on_slot_ready(slot);
        actor.redispatch_stale();
        assert_eq!(ticket.state(), crate::ticket::CommandState::Waiting);
        assert!(answer.try_recv().is_err());

        close(&mut actor);
        actor.redispatch_stale();
        assert_eq!(ticket.state(), crate::ticket::CommandState::Started);
        assert!(matches!(
            answer.try_recv(),
            Ok(Err(StationError::NotConnected))
        ));
    }

    #[test]
    fn only_transaction_messages_are_retried() {
        for action in ["StartTransaction", "StopTransaction", "MeterValues"] {
            assert!(is_transaction_message(action));
        }
        for action in [
            "Authorize",
            "StatusNotification",
            "Heartbeat",
            "BootNotification",
        ] {
            assert!(!is_transaction_message(action));
        }
    }

    #[test]
    fn closed_connections_are_not_retried() {
        assert!(!retryable(&CallError::Closed { code: None }));
        assert!(!retryable(&CallError::NotConnected));
        assert!(retryable(&CallError::Timeout {
            action: "StartTransaction".into(),
            after: Duration::from_secs(1),
        }));
    }
}
