//! The connection task: owns the socket, the outbound CALL queue, the pending table
//! (our CALLs awaiting an answer) and the incoming table (the CSMS's CALLs awaiting
//! our reply).
//!
//! Everything runs in one `select!` loop. Each step is handled by a method that
//! returns `Err(Stop)` when the connection must end; [`Task::finish`] then fails all
//! outstanding calls and emits the final `Closed` event.

use std::collections::{HashMap, VecDeque};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::Poll;
use std::time::Duration;

use chrono::Utc;
use futures_util::sink::Sink;
use futures_util::stream::Stream;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
use tracing::debug;
use uuid::Uuid;

use super::{ConnectOptions, ConnectionEvent, EVENT_CAPACITY, IncomingCall, SchemaSet};
use crate::error::CallError;
use crate::ocpp::Protocol;
use crate::ocpp::frame::{
    Direction, ErrorCode, Frame, FrameError, FrameRecord, redact_malformed_text, redact_secrets,
};
use crate::ocpp::responder::ReplyHandle;
use crate::platform::task;
use crate::platform::time::{self, Instant, Interval, interval_at, sleep_until, timeout};

/// The name of `protocol` in protocol warnings.
const fn protocol_label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::V16 => "OCPP 1.6J",
        Protocol::V201 => "OCPP 2.0.1",
        Protocol::V21 => "OCPP 2.1",
    }
}

/// Close code reported when the connection ended without a close handshake.
const ABNORMAL_CLOSE: u16 = 1006;
/// Close code of a normal, client-initiated close.
const NORMAL_CLOSE: u16 = 1000;
/// Longest `errorDescription` of a 2.x error frame, in characters.
const MAX_ERROR_DESCRIPTION: usize = 255;
/// How long a close handshake may take before the socket is dropped.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Requests from [`super::Connection`] handles to the task.
pub(super) enum Command {
    Call(OutboundCall),
    /// An OCPP 2.1 SEND, written at once (it never waits for the CALL queue).
    Send(OutboundSend),
    /// The slot of a ticketed command, granted at the tail of an idle queue.
    Slot(OutboundSlot),
    Close,
}

/// A ticketed command waiting for its turn (see [`super::Connection::enqueue_slot`]).
pub(super) struct OutboundSlot {
    pub ticket: crate::ticket::CommandTicket,
    /// Gets the number of CALLs taken from the command channel when the slot is granted.
    pub ready: oneshot::Sender<u64>,
}

/// An entry of the outbound queue.
enum Queued {
    Call(OutboundCall),
    Slot(OutboundSlot),
}

impl Queued {
    /// Nobody waits for this entry any more: its caller dropped the reply, or withdrew the
    /// ticket.
    fn abandoned(&self) -> bool {
        match self {
            Self::Call(call) => call.reply.is_closed(),
            Self::Slot(slot) => {
                slot.ready.is_closed()
                    || slot.ticket.state() == crate::ticket::CommandState::Withdrawn
            }
        }
    }
}

/// A SEND to write.
pub(super) struct OutboundSend {
    pub id: String,
    pub action: String,
    pub payload: Value,
}

/// A fresh message id for a CALL or SEND. CALL and SEND ids come from the same generator,
/// so they never repeat (OCPP 2.1 Part 4, 4.1.4).
pub(super) fn new_message_id() -> String {
    Uuid::new_v4().to_string()
}

/// A CALL waiting for its turn on the wire.
pub(super) struct OutboundCall {
    pub action: String,
    pub payload: Value,
    pub timeout: Duration,
    pub reply: oneshot::Sender<Result<Value, CallError>>,
    pub guard: Option<Weak<()>>,
}

/// A CALL we sent and have not got an answer to.
struct Pending {
    action: String,
    timeout: Duration,
    sent_at: Instant,
    deadline: Instant,
    reply: oneshot::Sender<Result<Value, CallError>>,
}

/// Why the loop ends.
enum Stop {
    /// `close()` was called, every handle was dropped, or the owner stopped
    /// listening to events. Performs the close handshake.
    Requested,
    /// The peer sent a Close frame; tungstenite has queued our reply.
    Peer(Option<CloseFrame>),
    /// The socket broke, or the task terminated it. No close handshake.
    Abort { reason: String, by_us: bool },
}

type Flow = Result<(), Stop>;

/// One input to the loop, produced by `select!`.
enum Step {
    Command(Option<Command>),
    Reply(Option<Frame>),
    Socket(Option<Result<Incoming, WsError>>),
    Timeouts,
    Ping,
}

enum Incoming {
    Ocpp(Option<FrameRecord>, IncomingFrame),
    InvalidBinary,
    Ping,
    Pong,
    Close(Option<CloseFrame>),
    Ignored,
}

enum IncomingFrame {
    Unhandled(Frame),
    Malformed(FrameError),
    Answered(Option<RejectedResult>),
}

struct RejectedResult {
    warning: String,
    rejection: Option<(Box<Frame>, String)>,
}

/// Starts the task for an established WebSocket. Returns the open flag, the command
/// sender and the event receiver.
pub(super) fn spawn<S>(
    ws: WebSocketStream<S>,
    options: &ConnectOptions,
    load: Option<Arc<crate::stats::LoadStats>>,
) -> (
    Arc<Mutex<bool>>,
    mpsc::UnboundedSender<Command>,
    mpsc::Receiver<ConnectionEvent>,
)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let open = Arc::new(Mutex::new(true));
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::channel(EVENT_CAPACITY);
    let (replies_tx, replies_rx) = mpsc::unbounded_channel();
    let task = Task {
        load,
        serialize: options.serialize_calls,
        show_secrets: options.show_secrets,
        write_timeout: options.write_timeout,
        ping_interval: options.ping_interval,
        schemas: options.schemas.clone(),
        open: Arc::clone(&open),
        events: events_tx,
        replies: replies_tx,
        queue: VecDeque::new(),
        received: 0,
        prune_at: PRUNE_MIN,
        pending: HashMap::new(),
        incoming: HashMap::new(),
        awaiting_pong: false,
    };
    task::spawn(task.run(ws, commands_rx, replies_rx));
    (open, commands_tx, events_rx)
}

struct Task {
    load: Option<Arc<crate::stats::LoadStats>>,
    serialize: bool,
    show_secrets: bool,
    write_timeout: Duration,
    ping_interval: Option<Duration>,
    schemas: SchemaSet,
    open: Arc<Mutex<bool>>,
    events: mpsc::Sender<ConnectionEvent>,
    /// Cloned into every [`ReplyHandle`]; replies come back through `replies`.
    replies: mpsc::UnboundedSender<Frame>,
    queue: VecDeque<Queued>,
    /// CALLs taken from the command channel so far (a granted slot reports it).
    received: u64,
    /// Queue length at which abandoned CALLs are pruned next (doubles, so pruning is amortised O(1)).
    prune_at: usize,
    /// Message id -> our CALL awaiting CALLRESULT/CALLERROR.
    pending: HashMap<String, Pending>,
    /// Message id -> action of a CSMS CALL we have not replied to yet.
    incoming: HashMap<String, String>,
    awaiting_pong: bool,
}

impl Task {
    async fn run<S>(
        mut self,
        ws: WebSocketStream<S>,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut replies: mpsc::UnboundedReceiver<Frame>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let (mut sink, mut stream) = ws.split();
        let open = Arc::clone(&self.open);
        // A zero period would panic in `interval_at`; it disables pings, as in `StationConfig`.
        let mut ping = self
            .ping_interval
            .filter(|period| !period.is_zero())
            .map(|period| interval_at(time::now() + period, period));

        let stop = loop {
            let deadline = self.next_deadline();
            // Biased: our replies to CSMS CALLs go out before any CALL we queued after
            // them (a TriggerMessage.conf must precede the message it triggers).
            let step = tokio::select! {
                biased;
                reply = replies.recv() => Step::Reply(reply),
                command = commands.recv() => Step::Command(command),
                message = poll_fn(|cx| {
                    // A close request must see any answer read by this poll. Keep the
                    // lock through reply delivery without waiting on the event channel.
                    let open = open.lock().unwrap_or_else(PoisonError::into_inner);
                    if !*open {
                        return Poll::Pending;
                    }
                    match stream.poll_next_unpin(cx) {
                        Poll::Ready(Some(Ok(message))) => {
                            Poll::Ready(Some(Ok(self.read_message(message))))
                        }
                        Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error))),
                        Poll::Ready(None) => Poll::Ready(None),
                        Poll::Pending => Poll::Pending,
                    }
                }) => Step::Socket(message),
                () = until(deadline) => Step::Timeouts,
                () = tick(&mut ping) => Step::Ping,
            };
            if let Err(stop) = self.handle(step, &mut sink, &mut ping).await {
                break stop;
            }
        };

        self.finish(stop, &mut sink, &mut stream, &mut commands)
            .await;
    }

    async fn handle<W>(&mut self, step: Step, sink: &mut W, ping: &mut Option<Interval>) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        match step {
            Step::Command(Some(Command::Call(call))) => {
                self.received += 1;
                self.push(Queued::Call(call));
                self.pump(sink).await
            }
            Step::Command(Some(Command::Slot(slot))) => {
                self.push(Queued::Slot(slot));
                self.pump(sink).await
            }
            Step::Command(Some(Command::Send(send))) => {
                let OutboundSend {
                    id,
                    action,
                    payload,
                } = send;
                let frame = Frame::send(id, action.clone(), payload);
                self.write(frame, Some(action), sink).await
            }
            Step::Command(Some(Command::Close) | None) => Err(Stop::Requested),
            Step::Reply(Some(frame)) => self.reply(frame, sink).await,
            Step::Reply(None) => Ok(()),
            Step::Socket(Some(Ok(message))) => self.incoming_message(message, sink).await,
            Step::Socket(Some(Err(error))) => Err(abort(&error)),
            Step::Socket(None) => Err(Stop::Abort {
                reason: "connection lost".to_owned(),
                by_us: false,
            }),
            Step::Timeouts => self.expire(sink).await,
            Step::Ping => {
                self.ping(sink).await?;
                if let Some(interval) = ping {
                    interval.reset();
                }
                Ok(())
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|pending| pending.deadline).min()
    }

    /// Queues an entry. Entries whose caller gave up are withdrawn first once the queue has
    /// grown, so a silent peer cannot make abandoned CALLs and slots pile up.
    fn push(&mut self, entry: Queued) {
        if self.queue.len() >= self.prune_at {
            self.queue.retain(|queued| !queued.abandoned());
            self.prune_at = (self.queue.len() * 2).max(PRUNE_MIN);
        }
        self.queue.push_back(entry);
    }

    /// Sends queued CALLs while the serialization rule allows it, and grants slots that
    /// reach the front with no CALL behind them.
    async fn pump<W>(&mut self, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        while !self.queue.is_empty() && (!self.serialize || self.pending.is_empty()) {
            if !*self.open.lock().unwrap_or_else(PoisonError::into_inner) {
                self.fail_queue(Some(NORMAL_CLOSE));
                return Ok(());
            }
            let Some(entry) = self.queue.pop_front() else {
                break;
            };
            if entry.abandoned() {
                continue;
            }
            let call = match entry {
                Queued::Call(call) => call,
                Queued::Slot(slot) => {
                    // Granted only at the tail: CALLs queued after the slot go first, so the
                    // command's CALLs follow every CALL queued before it was executed.
                    if self
                        .queue
                        .iter()
                        .any(|queued| matches!(queued, Queued::Call(_)))
                    {
                        self.queue.push_back(Queued::Slot(slot));
                    } else {
                        let _ = slot.ready.send(self.received);
                    }
                    continue;
                }
            };
            let OutboundCall {
                action,
                payload,
                timeout,
                reply,
                guard,
            } = call;
            let id = new_message_id();
            let frame = Frame::call(id.clone(), action.clone(), payload);
            let message = Message::Text(frame.to_json_string().into());
            if guard.is_some_and(|guard| guard.strong_count() == 0) {
                let _ = reply.send(Err(CallError::Cancelled { action }));
                continue;
            }
            match self.send_queued_call(sink, message).await {
                Ok(true) => {}
                Ok(false) => {
                    let code = Some(NORMAL_CLOSE);
                    let _ = reply.send(Err(CallError::Closed { code }));
                    self.fail_queue(code);
                    return Ok(());
                }
                Err(stop) => {
                    let _ = reply.send(Err(CallError::Closed {
                        code: Some(ABNORMAL_CLOSE),
                    }));
                    return Err(stop);
                }
            }
            // The clock starts when the CALL is on the wire.
            let sent_at = time::now();
            if let Some(load) = &self.load {
                load.sent(&action);
            }
            self.pending.insert(
                id,
                Pending {
                    action: action.clone(),
                    timeout,
                    sent_at,
                    deadline: sent_at.checked_add(timeout).unwrap_or(sent_at + FAR_FUTURE),
                    reply,
                },
            );
            self.record_written(&frame, Some(action)).await?;
        }
        Ok(())
    }

    /// Starts a queued CALL only while the link accepts sends. A started write
    /// still flushes, bounded by the write timeout.
    async fn send_queued_call<W>(&self, sink: &mut W, message: Message) -> Result<bool, Stop>
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        let send = async {
            let fed = {
                let mut feed = pin!(sink.feed(message));
                poll_fn(|cx| {
                    let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
                    if *open {
                        feed.as_mut().poll(cx).map(Some)
                    } else {
                        Poll::Ready(None)
                    }
                })
                .await
            };
            let Some(fed) = fed else {
                return Ok(false);
            };
            fed?;
            sink.flush().await?;
            Ok(true)
        };
        match timeout(self.write_timeout, send).await {
            Ok(result) => result.map_err(|error| abort(&error)),
            Err(_) => Err(write_timed_out()),
        }
    }

    /// Writes one frame and reports it as [`ConnectionEvent::Frame`].
    async fn write<W>(&self, mut frame: Frame, action: Option<String>, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        match &mut frame {
            Frame::CallError { description, .. } | Frame::CallResultError { description, .. }
                if self.schemas.registry().protocol() != Protocol::V16 =>
            {
                if let Some((end, _)) = description.char_indices().nth(MAX_ERROR_DESCRIPTION) {
                    description.truncate(end);
                }
            }
            _ => {}
        }
        self.send_message(sink, Message::Text(frame.to_json_string().into()))
            .await?;
        self.record_written(&frame, action).await
    }

    async fn record_written(&self, frame: &Frame, action: Option<String>) -> Flow {
        let record = FrameRecord {
            ts: Utc::now(),
            direction: Direction::Out,
            msg_id: Some(frame.id().to_owned()),
            action,
            frame: self.recorded(frame),
        };
        self.emit(ConnectionEvent::Frame(record)).await
    }

    /// The frame as it is recorded: secrets hidden unless `show_secrets`.
    fn recorded(&self, frame: &Frame) -> Value {
        if self.show_secrets {
            frame.to_value()
        } else {
            redact_secrets(frame).to_value()
        }
    }

    /// Writes our reply to a CSMS CALL, validated against the response schema.
    async fn reply<W>(&mut self, frame: Frame, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        let id = frame.id().to_owned();
        let Some(action) = self.incoming.remove(&id) else {
            debug!(message_id = %id, "dropping a reply to an unknown or answered CALL");
            return Ok(());
        };
        let frame = match frame {
            Frame::CallResult { id, payload } => {
                match self.schemas.registry().validate_response(&action, &payload) {
                    Ok(()) => Frame::CallResult { id, payload },
                    Err(violation) => {
                        let label = protocol_label(self.schemas.registry().protocol());
                        self.warn(format!(
                            "reply to {action} violates the {label} schema, InternalError sent instead: {violation}"
                        ))
                        .await?;
                        Frame::call_error(id, ErrorCode::InternalError, violation.errors.join("; "))
                    }
                }
            }
            other => other,
        };
        self.write(frame, Some(action), sink).await
    }

    fn read_message(&mut self, message: Message) -> Incoming {
        match message {
            Message::Text(text) => self.read_text(text.as_str()),
            Message::Binary(bytes) => match std::str::from_utf8(&bytes) {
                Ok(text) => self.read_text(text),
                Err(_) => Incoming::InvalidBinary,
            },
            Message::Ping(_) => Incoming::Ping,
            Message::Pong(_) => Incoming::Pong,
            Message::Close(frame) => Incoming::Close(frame),
            Message::Frame(_) => Incoming::Ignored,
        }
    }

    async fn incoming_message<W>(&mut self, message: Incoming, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        match message {
            Incoming::Ocpp(record, frame) => self.incoming_frame(record, frame, sink).await,
            Incoming::InvalidBinary => {
                self.warn("binary WebSocket message ignored, OCPP-J is text only".to_owned())
                    .await
            }
            // tungstenite queued the pong; the flush writes it out.
            Incoming::Ping => match timeout(self.write_timeout, sink.flush()).await {
                Ok(flushed) => flushed.map_err(|error| abort(&error)),
                Err(_) => Err(write_timed_out()),
            },
            Incoming::Pong => {
                self.awaiting_pong = false;
                Ok(())
            }
            Incoming::Close(frame) => Err(Stop::Peer(frame)),
            Incoming::Ignored => Ok(()),
        }
    }

    fn read_text(&mut self, text: &str) -> Incoming {
        let received_at = time::now();
        let protocol = self.schemas.registry().protocol();
        let frame = match Frame::parse_for(protocol, text) {
            Ok(frame) => frame,
            Err(error) => {
                let record = FrameRecord {
                    ts: Utc::now(),
                    direction: Direction::In,
                    msg_id: error.message_id.clone(),
                    action: None,
                    frame: Value::String(redact_malformed_text(text, self.show_secrets)),
                };
                return Incoming::Ocpp(Some(record), IncomingFrame::Malformed(error));
            }
        };

        let action = match &frame {
            Frame::Call { action, .. } | Frame::Send { action, .. } => Some(action.clone()),
            other => self
                .pending
                .get(other.id())
                .map(|pending| pending.action.clone()),
        };
        let pending = match &frame {
            Frame::CallResult { id, .. } | Frame::CallError { id, .. } => self.pending.remove(id),
            _ => None,
        };
        if let (Some(load), Some(pending)) = (&self.load, &pending) {
            let rtt = received_at.saturating_duration_since(pending.sent_at);
            let outcome = if matches!(frame, Frame::CallResult { .. }) {
                crate::stats::CallOutcome::Result(rtt)
            } else {
                crate::stats::CallOutcome::Error(rtt)
            };
            load.resolved(&pending.action, outcome);
        }
        let record = FrameRecord {
            ts: Utc::now(),
            direction: Direction::In,
            msg_id: Some(frame.id().to_owned()),
            action,
            frame: self.recorded(&frame),
        };
        // Keep the frame ahead of the answer when there is room in the channel.
        let record = if pending.is_some()
            && let Ok(permit) = self.events.try_reserve()
        {
            permit.send(ConnectionEvent::Frame(record));
            None
        } else {
            Some(record)
        };
        let frame = match (frame, pending) {
            (Frame::CallResult { id, payload }, Some(pending)) => {
                IncomingFrame::Answered(self.call_result(&id, pending, payload))
            }
            (
                Frame::CallError {
                    code,
                    description,
                    details,
                    ..
                },
                Some(pending),
            ) => {
                let _ = pending.reply.send(Err(CallError::Rpc {
                    action: pending.action,
                    code,
                    description,
                    details,
                }));
                IncomingFrame::Answered(None)
            }
            (frame, _) => IncomingFrame::Unhandled(frame),
        };
        Incoming::Ocpp(record, frame)
    }

    async fn incoming_frame<W>(
        &mut self,
        record: Option<FrameRecord>,
        frame: IncomingFrame,
        sink: &mut W,
    ) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        // The record of a CALL travels with the call itself (see `incoming_call`).
        let call_record = match (&frame, record) {
            (IncomingFrame::Unhandled(Frame::Call { .. }), record) => record,
            (_, record) => {
                self.emit_record(record).await?;
                None
            }
        };
        let frame = match frame {
            IncomingFrame::Unhandled(frame) => frame,
            IncomingFrame::Malformed(error) => {
                self.warn(error.to_string()).await?;
                return match error.reply_for(self.schemas.registry().protocol()) {
                    Some(reply) => self.write(reply, None, sink).await,
                    None => Ok(()),
                };
            }
            IncomingFrame::Answered(rejected) => {
                if let Some(RejectedResult { warning, rejection }) = rejected {
                    self.warn(warning).await?;
                    if let Some((frame, action)) = rejection {
                        self.write(*frame, Some(action), sink).await?;
                    }
                }
                return self.pump(sink).await;
            }
        };
        match frame {
            Frame::Call {
                id,
                action,
                payload,
            } => {
                self.incoming_call(id, action, payload, call_record, sink)
                    .await
            }
            Frame::CallResult { id, .. } => {
                debug!(message_id = %id, "CALLRESULT for an unknown or expired CALL ignored");
                Ok(())
            }
            Frame::CallError { id, .. } => {
                debug!(message_id = %id, "CALLERROR for an unknown or expired CALL ignored");
                Ok(())
            }
            Frame::Send {
                id,
                action,
                payload,
            } => self.incoming_send(id, action, payload).await,
            Frame::CallResultError {
                id,
                code,
                description,
                details,
            } => {
                // Never answered (an error about an error would loop).
                self.emit(ConnectionEvent::CallResultError {
                    id,
                    code,
                    description,
                    details,
                })
                .await
            }
        }
    }

    /// Validates a CSMS SEND. A valid one is delivered; an invalid one or an unknown action
    /// is dropped with a warning. A SEND is never answered, not even with an error.
    async fn incoming_send(&self, id: String, action: String, payload: Value) -> Flow {
        let schemas = self.schemas.registry();
        if let Err(violation) = schemas.validate_send(&action, &payload) {
            let label = protocol_label(schemas.protocol());
            let reason = if schemas.knows_send(&action) {
                violation.errors.join("; ")
            } else {
                format!("{action} is not an {label} SEND message")
            };
            return self
                .warn(format!("dropped SEND {id} ({action}): {reason}"))
                .await;
        }
        self.emit(ConnectionEvent::Send {
            id,
            action,
            payload,
        })
        .await
    }

    /// Validates a CSMS CALL. Invalid ones are answered here; valid ones are delivered.
    /// `record` is the frame record of the CALL, reported first.
    async fn incoming_call<W>(
        &mut self,
        id: String,
        action: String,
        payload: Value,
        record: Option<FrameRecord>,
        sink: &mut W,
    ) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        // A CALL id that is still being handled is a retransmission: ignore it, the one reply
        // for the first copy goes out when the owner answers.
        if self.incoming.contains_key(&id) {
            self.emit_record(record).await?;
            return self
                .warn(format!(
                    "ignored duplicate CALL {id} ({action}): the first one is still being handled"
                ))
                .await;
        }
        let schemas = self.schemas.registry();
        let rejection = if schemas.knows_action(&action) {
            schemas
                .validate_request(&action, &payload)
                .err()
                .map(|violation| {
                    (
                        violation.error_code_for(schemas.protocol()),
                        violation.errors.join("; "),
                    )
                })
        } else if schemas.knows_send(&action) {
            Some((
                ErrorCode::NotSupported,
                format!("{action} is a SEND-only action"),
            ))
        } else {
            Some((
                ErrorCode::NotImplemented,
                format!(
                    "{action} is not an {} action",
                    protocol_label(schemas.protocol())
                ),
            ))
        };
        if let Some((code, description)) = rejection {
            self.emit_record(record).await?;
            self.warn(format!(
                "rejected CALL {id} ({action}) with {code}: {description}"
            ))
            .await?;
            let frame = Frame::call_error(id, code, description);
            return self.write(frame, Some(action), sink).await;
        }

        let reply = ReplyHandle::new(id.clone(), self.replies.clone());
        self.incoming.insert(id.clone(), action.clone());
        let call = ConnectionEvent::Call(IncomingCall {
            id,
            action,
            payload,
            reply,
        });
        let Some(record) = record else {
            return self.emit(call).await;
        };
        // The record and the call go into the channel together. The owner handles the call
        // right after the record, so whatever reacts to the record (a scenario step that saw
        // the frame and then clears its scripted replies) comes after the call was handled.
        let mut permits = self
            .events
            .reserve_many(2)
            .await
            .map_err(|_| Stop::Requested)?;
        match (permits.next(), permits.next()) {
            (Some(first), Some(second)) => {
                first.send(ConnectionEvent::Frame(record));
                second.send(call);
                Ok(())
            }
            _ => Err(Stop::Requested),
        }
    }

    /// Reports a frame record, if there is one.
    async fn emit_record(&self, record: Option<FrameRecord>) -> Flow {
        match record {
            Some(record) => self.emit(ConnectionEvent::Frame(record)).await,
            None => Ok(()),
        }
    }

    fn call_result(&self, id: &str, pending: Pending, payload: Value) -> Option<RejectedResult> {
        let protocol = self.schemas.registry().protocol();
        match self
            .schemas
            .registry()
            .validate_response(&pending.action, &payload)
        {
            Ok(()) => {
                let _ = pending.reply.send(Ok(payload));
                None
            }
            Err(violation) => {
                let label = protocol_label(protocol);
                let warning = format!(
                    "CALLRESULT for {} violates the {label} schema: {violation}",
                    pending.action
                );
                // OCPP 2.1 tells the sender its response could not be processed.
                let rejection = (protocol == Protocol::V21).then(|| {
                    (
                        Box::new(Frame::call_result_error(
                            id,
                            violation.error_code_for(protocol),
                            violation.errors.join("; "),
                        )),
                        pending.action,
                    )
                });
                let _ = pending.reply.send(Err(CallError::Schema(violation)));
                Some(RejectedResult { warning, rejection })
            }
        }
    }

    /// Fails the CALLs whose response did not arrive in time. A late response for
    /// them is then unknown and ignored.
    async fn expire<W>(&mut self, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        let now = time::now();
        let due: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            if let Some(pending) = self.pending.remove(&id) {
                if let Some(load) = &self.load {
                    load.resolved(&pending.action, crate::stats::CallOutcome::Timeout);
                }
                let _ = pending.reply.send(Err(CallError::Timeout {
                    action: pending.action,
                    after: pending.timeout,
                }));
            }
        }
        self.pump(sink).await
    }

    /// Watchdog tick: a ping whose pong never came terminates the socket.
    async fn ping<W>(&mut self, sink: &mut W) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        if self.awaiting_pong {
            return Err(Stop::Abort {
                reason: "WebSocket pong timed out".to_owned(),
                by_us: true,
            });
        }
        self.send_message(sink, Message::Ping(Bytes::new())).await?;
        self.awaiting_pong = true;
        Ok(())
    }

    /// Writes one message; a peer that stops reading ends the connection after
    /// `write_timeout` instead of blocking the task (and with it every deadline) forever.
    async fn send_message<W>(&self, sink: &mut W, message: Message) -> Flow
    where
        W: Sink<Message, Error = WsError> + Unpin,
    {
        match timeout(self.write_timeout, sink.send(message)).await {
            Ok(sent) => sent.map_err(|error| abort(&error)),
            Err(_) => Err(write_timed_out()),
        }
    }

    async fn emit(&self, event: ConnectionEvent) -> Flow {
        self.events.send(event).await.map_err(|_| Stop::Requested)
    }

    async fn warn(&self, message: String) -> Flow {
        self.emit(ConnectionEvent::ProtocolWarning(message)).await
    }

    /// Ends the connection. Outstanding calls fail first (with the close code known
    /// now), so callers do not wait for a close handshake with a silent peer; then
    /// the socket is closed and the final `Closed` event is emitted.
    async fn finish<W, R>(
        &mut self,
        stop: Stop,
        sink: &mut W,
        stream: &mut R,
        commands: &mut mpsc::UnboundedReceiver<Command>,
    ) where
        W: Sink<Message, Error = WsError> + Unpin,
        R: Stream<Item = Result<Message, WsError>> + Unpin,
    {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = false;
        let known_code = match &stop {
            Stop::Requested => Some(NORMAL_CLOSE),
            Stop::Peer(frame) => frame.as_ref().map(|frame| u16::from(frame.code)),
            Stop::Abort { .. } => Some(ABNORMAL_CLOSE),
        };
        self.fail_all(known_code);
        // Calls sent to the channel but not yet taken fail too; new ones get NotConnected.
        commands.close();
        while let Ok(command) = commands.try_recv() {
            if let Command::Call(call) = command {
                let _ = call.reply.send(Err(CallError::Closed { code: known_code }));
            }
        }
        self.incoming.clear();

        let (code, reason, by_us) = match stop {
            Stop::Requested => {
                let (code, reason) = close_handshake(sink, stream, self.write_timeout).await;
                (code, reason, true)
            }
            Stop::Peer(frame) => {
                let _ = timeout(CLOSE_TIMEOUT.min(self.write_timeout), sink.flush()).await;
                let (code, reason) = frame_code_and_reason(frame);
                (code, reason, false)
            }
            Stop::Abort { reason, by_us } => (Some(ABNORMAL_CLOSE), reason, by_us),
        };
        let _ = self
            .events
            .send(ConnectionEvent::Closed {
                code,
                reason,
                by_us,
            })
            .await;
    }

    fn fail_all(&mut self, code: Option<u16>) {
        for (_, pending) in self.pending.drain() {
            if let Some(load) = &self.load {
                load.resolved(&pending.action, crate::stats::CallOutcome::Closed);
            }
            let _ = pending.reply.send(Err(CallError::Closed { code }));
        }
        self.fail_queue(code);
    }

    /// Fails every queued CALL; queued slots are dropped, so their receivers err.
    fn fail_queue(&mut self, code: Option<u16>) {
        for entry in self.queue.drain(..) {
            if let Queued::Call(call) = entry {
                let _ = call.reply.send(Err(CallError::Closed { code }));
            }
        }
    }
}

/// The longest delay used when a timeout does not fit into the clock (about 100 years of
/// deadline arithmetic would overflow `Instant`).
const FAR_FUTURE: Duration = Duration::from_secs(24 * 60 * 60);

fn write_timed_out() -> Stop {
    Stop::Abort {
        reason: "WebSocket write timed out (the peer stopped reading)".to_owned(),
        by_us: true,
    }
}

fn abort(error: &WsError) -> Stop {
    Stop::Abort {
        reason: error.to_string(),
        by_us: false,
    }
}

fn frame_code_and_reason(frame: Option<CloseFrame>) -> (Option<u16>, String) {
    match frame {
        Some(frame) => (Some(u16::from(frame.code)), frame.reason.to_string()),
        None => (None, String::new()),
    }
}

/// Sends a Close frame (normal closure) and waits, bounded, for the peer's reply.
/// Smallest queue length that triggers pruning of abandoned CALLs.
const PRUNE_MIN: usize = 64;

async fn close_handshake<W, R>(
    sink: &mut W,
    stream: &mut R,
    write_timeout: Duration,
) -> (Option<u16>, String)
where
    W: Sink<Message, Error = WsError> + Unpin,
    R: Stream<Item = Result<Message, WsError>> + Unpin,
{
    let close = CloseFrame {
        code: CloseCode::Normal,
        reason: "".into(),
    };
    let sent = timeout(
        CLOSE_TIMEOUT.min(write_timeout),
        sink.send(Message::Close(Some(close))),
    )
    .await;
    if !matches!(sent, Ok(Ok(()))) {
        return (
            Some(ABNORMAL_CLOSE),
            "cannot send the close frame".to_owned(),
        );
    }
    match timeout(CLOSE_TIMEOUT, await_peer_close(stream)).await {
        Ok(Some(frame)) => frame_code_and_reason(frame),
        Ok(None) => (
            Some(ABNORMAL_CLOSE),
            "connection ended without a close reply".to_owned(),
        ),
        Err(_) => (Some(ABNORMAL_CLOSE), "close handshake timed out".to_owned()),
    }
}

async fn await_peer_close<R>(stream: &mut R) -> Option<Option<CloseFrame>>
where
    R: Stream<Item = Result<Message, WsError>> + Unpin,
{
    while let Some(message) = stream.next().await {
        match message {
            Ok(Message::Close(frame)) => return Some(frame),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

async fn tick(ping: &mut Option<Interval>) {
    match ping {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
mod tests {
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::super::tests::ping_schemas;
    use super::*;
    use crate::ocpp::Protocol;

    const DEADLINE: Duration = Duration::from_secs(5);

    /// A running task over an in-memory socket, with `schemas` in its options, and the peer's end.
    struct Rig {
        peer: WebSocketStream<tokio::io::DuplexStream>,
        events: mpsc::Receiver<ConnectionEvent>,
        connection: super::super::Connection,
    }

    async fn rig(schemas: SchemaSet) -> Rig {
        rig_with_load(schemas, None).await
    }

    async fn rig_with_load(schemas: SchemaSet, load: Option<Arc<crate::stats::LoadStats>>) -> Rig {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let ws = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
        let peer = WebSocketStream::from_raw_socket(theirs, Role::Server, None).await;
        let options = ConnectOptions {
            ping_interval: None,
            ..ConnectOptions::default()
        }
        .with_schemas(schemas);
        let (open, commands, events) = spawn(ws, &options, load);
        Rig {
            peer,
            events,
            connection: super::super::Connection {
                open,
                commands,
                basic_auth_profile: None,
                client_certificate: None,
                default_timeout: options.call_timeout,
                schemas: options.schemas,
                enqueued: Arc::default(),
            },
        }
    }

    impl Rig {
        async fn outbound_call(
            &mut self,
            call_timeout: Duration,
        ) -> (String, oneshot::Receiver<Result<Value, CallError>>) {
            let result = self.queue_call(call_timeout);
            let message = timeout(DEADLINE, self.peer.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(frame[2], "Heartbeat");
            (frame[1].as_str().unwrap().to_owned(), result)
        }

        fn queue_call(
            &self,
            call_timeout: Duration,
        ) -> oneshot::Receiver<Result<Value, CallError>> {
            self.connection
                .enqueue("Heartbeat", serde_json::json!({}), Some(call_timeout), true)
                .unwrap()
                .0
        }

        async fn reply_with(&mut self, frame: Value) {
            self.peer
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        async fn fill_events(&mut self) {
            // The outbound CALL supplies one record. Each unmatched answer adds one more.
            timeout(DEADLINE, async {
                for _ in 1..EVENT_CAPACITY {
                    self.reply_with(serde_json::json!([3, "unmatched", {}]))
                        .await;
                }
                while self.events.len() < EVENT_CAPACITY {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }

        async fn send_answer_and_wait_for_count(
            &mut self,
            id: &str,
            payload: &Value,
            load: &crate::stats::LoadStats,
        ) {
            timeout(DEADLINE, async {
                self.reply_with(serde_json::json!([3, id, payload])).await;
                while load.snapshot().calls.overall.counts.results == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }

        /// Sends `text` from the peer and returns the code of the CALLERROR it gets back.
        async fn error_code_for(&mut self, text: &str) -> String {
            self.peer.send(Message::Text(text.into())).await.unwrap();
            let events = &mut self.events;
            let peer = &mut self.peer;
            let reply = timeout(DEADLINE, async {
                loop {
                    tokio::select! {
                        _ = events.recv() => {}
                        message = peer.next() => break message,
                    }
                }
            })
            .await
            .expect("a reply within the deadline");
            let Some(Ok(Message::Text(reply))) = reply else {
                panic!("expected a text frame, got {reply:?}");
            };
            let frame: Value = serde_json::from_str(reply.as_str()).unwrap();
            assert_eq!(frame[0], 4, "a CALLERROR: {frame}");
            frame[2].as_str().unwrap().to_owned()
        }
    }

    impl Rig {
        /// Returns once the task has handled every command sent before this call: the peer
        /// sends a frame, and the task takes queued commands before socket input.
        async fn sync(&mut self) {
            self.reply_with(serde_json::json!([3, "sync", {}])).await;
            timeout(DEADLINE, async {
                loop {
                    match self.events.recv().await {
                        Some(ConnectionEvent::Frame(record))
                            if record.msg_id.as_deref() == Some("sync") =>
                        {
                            break;
                        }
                        Some(_) => {}
                        None => panic!("the task ended"),
                    }
                }
            })
            .await
            .expect("the sync frame within the deadline");
        }

        /// Reads the next CALL the peer got and returns its message id.
        async fn next_call_id(&mut self) -> String {
            let message = timeout(DEADLINE, self.peer.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(frame[0], 2, "a CALL: {frame}");
            frame[1].as_str().unwrap().to_owned()
        }

        fn slot(&self, ticket: &crate::ticket::CommandTicket) -> oneshot::Receiver<u64> {
            self.connection.enqueue_slot(ticket).unwrap()
        }
    }

    #[tokio::test]
    async fn a_slot_behind_an_unanswered_call_waits_for_the_answer() {
        let mut rig = rig(SchemaSet::default()).await;
        let (id, _answer) = rig.outbound_call(DEADLINE).await;
        let mut granted = rig.slot(&crate::ticket::CommandTicket::new());
        rig.sync().await;
        assert!(
            matches!(granted.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "granted while a CALL waits for its answer"
        );

        rig.reply_with(serde_json::json!([3, id, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        let received = timeout(DEADLINE, granted).await.unwrap().unwrap();
        assert_eq!(received, 1, "one CALL was taken before the grant");
        assert_eq!(rig.connection.enqueued(), received);
    }

    #[tokio::test]
    async fn a_slot_with_calls_behind_it_is_granted_after_them() {
        let mut rig = rig(SchemaSet::default()).await;
        let (first, _first_answer) = rig.outbound_call(DEADLINE).await;
        let mut granted = rig.slot(&crate::ticket::CommandTicket::new());
        let _second_answer = rig.queue_call(DEADLINE);

        rig.reply_with(serde_json::json!([3, first, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        // The CALL queued after the slot overtakes it.
        let second = rig.next_call_id().await;
        assert!(
            matches!(granted.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "granted with a CALL behind it"
        );

        rig.reply_with(serde_json::json!([3, second, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        let received = timeout(DEADLINE, granted).await.unwrap().unwrap();
        assert_eq!(received, 2);
        assert_eq!(rig.connection.enqueued(), received);
    }

    #[tokio::test]
    async fn slots_without_calls_behind_them_are_all_granted() {
        let mut rig = rig(SchemaSet::default()).await;
        let (id, _answer) = rig.outbound_call(DEADLINE).await;
        let first = rig.slot(&crate::ticket::CommandTicket::new());
        let second = rig.slot(&crate::ticket::CommandTicket::new());
        rig.reply_with(serde_json::json!([3, id, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        assert_eq!(timeout(DEADLINE, first).await.unwrap().unwrap(), 1);
        assert_eq!(timeout(DEADLINE, second).await.unwrap().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_withdrawn_slot_is_dropped() {
        let mut rig = rig(SchemaSet::default()).await;
        let (id, _answer) = rig.outbound_call(DEADLINE).await;
        let ticket = crate::ticket::CommandTicket::new();
        let granted = rig.slot(&ticket);
        assert_eq!(ticket.withdraw(), crate::ticket::CommandState::Withdrawn);
        rig.reply_with(serde_json::json!([3, id, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        let result = timeout(DEADLINE, granted).await.unwrap();
        assert!(result.is_err(), "a withdrawn slot is never granted");
    }

    #[tokio::test]
    async fn closing_drops_queued_slots() {
        let mut rig = rig(SchemaSet::default()).await;
        let (_id, _answer) = rig.outbound_call(DEADLINE).await;
        let granted = rig.slot(&crate::ticket::CommandTicket::new());
        rig.sync().await;
        rig.connection.close();
        let result = timeout(DEADLINE, granted).await.unwrap();
        assert!(result.is_err(), "a closed connection grants no slot");
        assert!(
            rig.connection
                .enqueue_slot(&crate::ticket::CommandTicket::new())
                .is_err()
        );
    }

    #[tokio::test]
    async fn received_answer_survives_close_with_full_events() {
        let load = Arc::new(crate::stats::LoadStats::new());
        let mut rig = rig_with_load(SchemaSet::default(), Some(load.clone())).await;
        let (id, answer) = rig.outbound_call(DEADLINE).await;
        rig.fill_events().await;
        let payload = serde_json::json!({"currentTime": "2026-01-01T00:00:00Z"});
        rig.send_answer_and_wait_for_count(&id, &payload, &load)
            .await;

        rig.connection.close();
        let ready_at_teardown = !answer.is_empty();
        drop(rig.events);
        let received = timeout(DEADLINE, answer).await.unwrap();
        assert!(
            matches!(&received, Ok(Ok(actual)) if *actual == payload),
            "expected Ok(Ok({payload})), got {received:?}"
        );
        assert!(ready_at_teardown, "answer was pending at teardown");
    }

    #[tokio::test]
    async fn queued_call_stays_off_wire_after_close_with_full_events() {
        let load = Arc::new(crate::stats::LoadStats::new());
        let mut rig = rig_with_load(SchemaSet::default(), Some(load.clone())).await;
        let (id, _answer) = rig.outbound_call(DEADLINE).await;
        let queued = rig.queue_call(DEADLINE);
        rig.fill_events().await;
        let payload = serde_json::json!({"currentTime": "2026-01-01T00:00:00Z"});
        rig.send_answer_and_wait_for_count(&id, &payload, &load)
            .await;

        rig.connection.close();
        let drain = tokio::spawn(crate::link_driver::wait_for_close(rig.events));
        let next = timeout(DEADLINE, rig.peer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(next, Message::Close(_)),
            "expected Close, got {next:?}"
        );
        timeout(DEADLINE, rig.peer.flush()).await.unwrap().unwrap();
        assert!(matches!(
            timeout(DEADLINE, queued).await.unwrap(),
            Ok(Err(CallError::Closed {
                code: Some(NORMAL_CLOSE)
            }))
        ));
        timeout(DEADLINE, drain).await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn load_counts_call_outcomes_across_connection_tasks() {
        let load = Arc::new(crate::stats::LoadStats::new());
        let mut first = rig_with_load(SchemaSet::default(), Some(load.clone())).await;

        let (id, result) = first.outbound_call(DEADLINE).await;
        tokio::time::advance(Duration::from_millis(8)).await;
        first
            .reply_with(serde_json::json!([3, id, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        assert!(timeout(DEADLINE, result).await.unwrap().unwrap().is_ok());

        let (id, result) = first.outbound_call(DEADLINE).await;
        tokio::time::advance(Duration::from_millis(16)).await;
        first
            .reply_with(serde_json::json!([4, id, "InternalError", "failed", {}]))
            .await;
        assert!(matches!(
            timeout(DEADLINE, result).await.unwrap().unwrap(),
            Err(CallError::Rpc { .. })
        ));

        let (late_id, result) = first.outbound_call(Duration::from_millis(10)).await;
        assert!(matches!(
            timeout(DEADLINE, result).await.unwrap().unwrap(),
            Err(CallError::Timeout { .. })
        ));
        tokio::time::advance(Duration::from_millis(100)).await;
        first.reply_with(serde_json::json!([3, late_id, {}])).await;
        timeout(DEADLINE, async {
            while let Some(event) = first.events.recv().await {
                if matches!(event, ConnectionEvent::Frame(record) if record.msg_id.as_deref() == Some(&late_id) && record.direction == Direction::In) {
                    return;
                }
            }
            panic!("late reply was not read");
        }).await.unwrap();

        let (_, result) = first.outbound_call(DEADLINE).await;
        first.peer.close(None).await.unwrap();
        assert!(matches!(
            timeout(DEADLINE, result).await.unwrap().unwrap(),
            Err(CallError::Closed { .. })
        ));
        drop(first);

        let mut second = rig_with_load(SchemaSet::default(), Some(load.clone())).await;
        let (id, result) = second.outbound_call(DEADLINE).await;
        tokio::time::advance(Duration::from_millis(4)).await;
        second
            .reply_with(serde_json::json!([3, id, {"currentTime": "2026-01-01T00:00:00Z"}]))
            .await;
        assert!(timeout(DEADLINE, result).await.unwrap().unwrap().is_ok());

        let calls = load.snapshot().calls;
        for metrics in [&calls.overall, &calls.by_action["Heartbeat"]] {
            let counts = &metrics.counts;
            assert_eq!(
                (
                    counts.sent,
                    counts.results,
                    counts.errors,
                    counts.timeouts,
                    counts.closed
                ),
                (5, 2, 1, 1, 1)
            );
            assert_eq!(metrics.rtt_ms.p50, Some(8.2));
            assert_eq!(metrics.rtt_ms.p95, Some(16.0));
            assert_eq!(metrics.rtt_ms.max, Some(16.0));
        }
    }

    #[tokio::test]
    async fn malformed_message_type_warning_and_record_hide_contents() {
        let mut rig = rig(SchemaSet::default()).await;
        rig.peer
            .send(Message::Text(
                r#"[{"vpn":{"password":"test-secret-sentinel"}},"id"]"#.into(),
            ))
            .await
            .unwrap();
        let record = timeout(DEADLINE, rig.events.recv()).await.unwrap().unwrap();
        let warning = timeout(DEADLINE, rig.events.recv()).await.unwrap().unwrap();
        assert!(
            matches!(warning, ConnectionEvent::ProtocolWarning(ref text)
            if !text.contains("test-secret-sentinel")),
            "warning exposes a secret"
        );
        assert!(
            matches!(record, ConnectionEvent::Frame(ref record)
            if !record.frame.to_string().contains("test-secret-sentinel")),
            "frame record exposes a secret"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pong_deadline_starts_after_ping_write() {
        use tokio::io::AsyncReadExt;

        let (ours, mut peer) = tokio::io::duplex(1);
        let ws = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
        let period = Duration::from_secs(10);
        let options = ConnectOptions {
            ping_interval: Some(period),
            write_timeout: period * 3,
            ..ConnectOptions::default()
        };
        let (_open, _commands, mut events) = spawn(ws, &options, None);

        // Read only the first byte, leaving the Ping write blocked on the tiny buffer.
        assert_eq!(
            timeout(period * 2, peer.read_u8()).await.unwrap().unwrap(),
            0x89
        );
        tokio::time::advance(Duration::from_secs(8)).await;
        // The client sends an empty Ping with a four-byte WebSocket mask.
        let mut tail = [0; 5];
        timeout(period, peer.read_exact(&mut tail))
            .await
            .unwrap()
            .unwrap();

        assert!(
            timeout(period.saturating_sub(Duration::from_secs(1)), events.recv())
                .await
                .is_err(),
            "Pong watchdog fired before a full interval after the Ping write"
        );
        assert!(matches!(
            timeout(Duration::from_secs(2), events.recv()).await.unwrap(),
            Some(ConnectionEvent::Closed { reason, by_us: true, .. })
                if reason == "WebSocket pong timed out"
        ));
    }

    #[tokio::test]
    async fn incoming_calls_are_validated_against_the_set_in_the_options() {
        let call = r#"[2,"1","Ping",{}]"#;
        let mut v16 = rig(ping_schemas(Protocol::V16)).await;
        assert_eq!(
            v16.error_code_for(call).await,
            "OccurenceConstraintViolation"
        );
        let mut v201 = rig(ping_schemas(Protocol::V201)).await;
        assert_eq!(
            v201.error_code_for(call).await,
            "OccurrenceConstraintViolation"
        );
        // The default 1.6 set does not know Ping at all.
        let mut default = rig(SchemaSet::default()).await;
        assert_eq!(default.error_code_for(call).await, "NotImplemented");
    }

    #[tokio::test]
    async fn a_valid_call_reaches_the_owner_through_a_custom_set() {
        let mut rig = rig(ping_schemas(Protocol::V201)).await;
        rig.peer
            .send(Message::Text(r#"[2,"7","Ping",{"n":1}]"#.into()))
            .await
            .unwrap();
        let call = timeout(DEADLINE, async {
            loop {
                match rig.events.recv().await {
                    Some(ConnectionEvent::Call(call)) => break call,
                    Some(_) => {}
                    None => panic!("the task ended"),
                }
            }
        })
        .await
        .expect("the call within the deadline");
        assert_eq!((call.id.as_str(), call.action.as_str()), ("7", "Ping"));
    }

    /// Takes every event already in the channel, without waiting.
    fn drain_now(events: &mut mpsc::Receiver<ConnectionEvent>) -> Vec<ConnectionEvent> {
        std::iter::from_fn(|| events.try_recv().ok()).collect()
    }

    fn is_record_of(event: &ConnectionEvent, id: &str) -> bool {
        matches!(event, ConnectionEvent::Frame(record) if record.msg_id.as_deref() == Some(id))
    }

    #[tokio::test]
    async fn the_record_of_a_valid_call_never_reaches_the_owner_without_the_call() {
        let mut rig = rig(ping_schemas(Protocol::V201)).await;
        // Fill the channel with the records of unmatched answers.
        timeout(DEADLINE, async {
            for _ in 0..EVENT_CAPACITY {
                rig.reply_with(serde_json::json!([3, "unmatched", {}]))
                    .await;
            }
            while rig.events.len() < EVENT_CAPACITY {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        rig.peer
            .send(Message::Text(r#"[2,"7","Ping",{"n":1}]"#.into()))
            .await
            .unwrap();
        // The task reads the CALL and waits for room in the full channel.
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        // One free place: the record must not take it while the call has none.
        assert!(rig.events.recv().await.is_some());
        for _ in 0..100 {
            if rig.events.len() == EVENT_CAPACITY {
                break;
            }
            tokio::task::yield_now().await;
        }
        let mut seen = drain_now(&mut rig.events);
        let call = timeout(DEADLINE, async {
            loop {
                if let Some(at) = seen.iter().position(|event| is_record_of(event, "7")) {
                    break seen.drain(at..).nth(1);
                }
                seen.push(rig.events.recv().await.expect("the task ended"));
                seen.extend(drain_now(&mut rig.events));
            }
        })
        .await
        .expect("the record within the deadline");
        assert!(
            matches!(&call, Some(ConnectionEvent::Call(call)) if call.id == "7"),
            "the call follows its record at once, got {call:?}"
        );
    }

    #[tokio::test]
    async fn malformed_frame_events_hide_authorization_keys() {
        for text in [
            r#"[2,17,"ChangeConfiguration",{"key":"AuthorizationKey","value":"test-secret-sentinel"}]"#,
            r#"[2,17,"ChangeConfiguration",{"key":"Authorization\u004bey","value":"test-secret-sentinel"}]"#,
            r#"[2,"17","ChangeConfiguration",{"key":"AuthorizationKey","value":"test-secret-sentinel""#,
        ] {
            let mut rig = rig(SchemaSet::default()).await;
            rig.peer.send(Message::Text(text.into())).await.unwrap();
            let record = timeout(DEADLINE, async {
                loop {
                    match rig.events.recv().await {
                        Some(ConnectionEvent::Frame(record)) => break record,
                        Some(_) => {}
                        None => panic!("the task ended"),
                    }
                }
            })
            .await
            .expect("the frame within the deadline");
            assert_eq!(record.direction, Direction::In);
            assert!(
                !record.frame.to_string().contains("test-secret-sentinel"),
                "malformed frame event exposes a secret"
            );
        }
    }

    #[tokio::test]
    async fn broken_frames_are_answered_in_the_spelling_of_the_set() {
        let broken = r#"[2,"2","Ping",[]]"#;
        let mut v16 = rig(ping_schemas(Protocol::V16)).await;
        assert_eq!(v16.error_code_for(broken).await, "FormationViolation");
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut v2 = rig(ping_schemas(protocol)).await;
            assert_eq!(v2.error_code_for(broken).await, "FormatViolation");
        }
    }

    /// A task over an in-memory socket that keeps the command channel in reach, to read the
    /// protocol warnings it emits.
    struct WarnRig {
        peer: WebSocketStream<tokio::io::DuplexStream>,
        events: mpsc::Receiver<ConnectionEvent>,
        commands: mpsc::UnboundedSender<Command>,
    }

    /// Accepts any `Ping` request and wants an `ok` field in its response.
    fn strict_ping_schemas(protocol: Protocol) -> SchemaSet {
        const TABLE: crate::ocpp::schema::SchemaTable = &[(
            "Ping",
            r#"{"type":"object"}"#,
            r#"{"type":"object","required":["ok"]}"#,
        )];
        SchemaSet::new(Arc::new(
            crate::ocpp::SchemaRegistry::build(protocol, TABLE).unwrap(),
        ))
    }

    async fn warn_rig(protocol: Protocol) -> WarnRig {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let ws = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
        let peer = WebSocketStream::from_raw_socket(theirs, Role::Server, None).await;
        let options = ConnectOptions {
            ping_interval: None,
            ..ConnectOptions::default()
        }
        .with_schemas(strict_ping_schemas(protocol));
        let (_open, commands, events) = spawn(ws, &options, None);
        WarnRig {
            peer,
            events,
            commands,
        }
    }

    impl WarnRig {
        /// The next event matching `pick`, within the deadline.
        async fn next<T>(&mut self, mut pick: impl FnMut(ConnectionEvent) -> Option<T>) -> T {
            timeout(DEADLINE, async {
                loop {
                    match self.events.recv().await {
                        Some(event) => {
                            if let Some(found) = pick(event) {
                                break found;
                            }
                        }
                        None => panic!("the task ended"),
                    }
                }
            })
            .await
            .expect("the event within the deadline")
        }

        async fn next_warning(&mut self) -> String {
            self.next(|event| match event {
                ConnectionEvent::ProtocolWarning(text) => Some(text),
                _ => None,
            })
            .await
        }
    }

    #[test]
    fn protocol_labels_are_pinned() {
        assert_eq!(protocol_label(Protocol::V16), "OCPP 1.6J");
        assert_eq!(protocol_label(Protocol::V201), "OCPP 2.0.1");
        assert_eq!(protocol_label(Protocol::V21), "OCPP 2.1");
    }

    #[tokio::test]
    async fn unknown_action_warning_names_the_protocol() {
        for (protocol, label) in [(Protocol::V16, "OCPP 1.6J"), (Protocol::V201, "OCPP 2.0.1")] {
            let mut rig = warn_rig(protocol).await;
            rig.peer
                .send(Message::Text(r#"[2,"1","Nope",{}]"#.into()))
                .await
                .unwrap();
            assert_eq!(
                rig.next_warning().await,
                format!(
                    "rejected CALL 1 (Nope) with NotImplemented: Nope is not an {label} action"
                )
            );
        }
    }

    #[tokio::test]
    async fn invalid_reply_warning_names_the_protocol() {
        for (protocol, label) in [(Protocol::V16, "OCPP 1.6J"), (Protocol::V201, "OCPP 2.0.1")] {
            let mut rig = warn_rig(protocol).await;
            rig.peer
                .send(Message::Text(r#"[2,"2","Ping",{}]"#.into()))
                .await
                .unwrap();
            let call = rig
                .next(|event| match event {
                    ConnectionEvent::Call(call) => Some(call),
                    _ => None,
                })
                .await;
            call.reply.accept_value(serde_json::json!({})).unwrap();
            let warning = rig.next_warning().await;
            let expected =
                format!("reply to Ping violates the {label} schema, InternalError sent instead: ");
            assert!(warning.starts_with(&expected), "{warning}");
        }
    }

    #[tokio::test]
    async fn invalid_callresult_warning_names_the_protocol() {
        for (protocol, label) in [(Protocol::V16, "OCPP 1.6J"), (Protocol::V201, "OCPP 2.0.1")] {
            let mut rig = warn_rig(protocol).await;
            let (reply, answer) = oneshot::channel();
            rig.commands
                .send(Command::Call(OutboundCall {
                    action: "Ping".to_owned(),
                    payload: serde_json::json!({}),
                    timeout: DEADLINE,
                    reply,
                    guard: None,
                }))
                .unwrap();
            let sent = timeout(DEADLINE, rig.peer.next())
                .await
                .expect("the CALL within the deadline");
            let Some(Ok(Message::Text(sent))) = sent else {
                panic!("expected a text frame, got {sent:?}");
            };
            let frame: Value = serde_json::from_str(sent.as_str()).unwrap();
            let id = frame[1].as_str().unwrap().to_owned();
            rig.peer
                .send(Message::Text(format!(r#"[3,"{id}",{{}}]"#).into()))
                .await
                .unwrap();
            let warning = rig.next_warning().await;
            let expected = format!("CALLRESULT for Ping violates the {label} schema: ");
            assert!(warning.starts_with(&expected), "{warning}");
            let result = timeout(DEADLINE, answer).await.unwrap().unwrap();
            assert!(matches!(result, Err(CallError::Schema(_))));
        }
    }
}
