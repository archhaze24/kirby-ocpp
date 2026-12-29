//! OCPP 2.1 periodic event streams for hardwired monitors (N11.FR.03, N12-N15).
//!
//! `open_event_stream` creates a hardwired monitor that reads one device-model variable
//! every `sample_s` seconds and asks the CSMS to open a stream for it
//! (`OpenPeriodicEventStream`). While the stream is open the values are buffered and flushed
//! with the SEND message `NotifyPeriodicEventStream` every `interval` seconds and/or once
//! `values` values are buffered. A rejected stream, and a stream closed with
//! `close_event_stream`, leave the monitor reporting each value with `NotifyEvent`
//! (N11.FR.07, N13.FR.04) until it is removed. Streams live in memory only: they end with the
//! process.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::actor::{Station2Actor, TimerKey2};
use super::calls::call_failure;
use super::command::Outcome2;
use super::device_model::Lookup;
use super::problems::NEXT_EVENT_ID;
use super::snapshot::EventStreamView;
use super::types::{Origin2, Reply2};
use crate::error::{CallError, StationError};
use crate::ocpp::Protocol;
use crate::ocpp::action::Action;
use crate::ocpp::responder::Responder;
use crate::ocpp::v2::messages::{
    AdjustPeriodicEventStream, AdjustPeriodicEventStreamRequest, AdjustPeriodicEventStreamResponse,
    ClosePeriodicEventStream, ClosePeriodicEventStreamRequest, ConstantStreamData, EventData,
    EventNotificationKind, EventTrigger, GenericStreamStatus, GetPeriodicEventStream,
    GetPeriodicEventStreamRequest, GetPeriodicEventStreamResponse, Mutability,
    NOTIFY_PERIODIC_EVENT_STREAM, NotifyEvent, NotifyEventRequest,
    NotifyPeriodicEventStreamPayload, OpenPeriodicEventStream, OpenPeriodicEventStreamRequest,
    PeriodicEventStreamParams, StreamDataElement,
};
use crate::ocpp::v2::types::{Component, StatusInfo, Variable};
use crate::station::LogLevel;

/// The most monitors with a stream at a time.
pub(crate) const MAX_STREAMS: usize = 16;
/// Values buffered per stream; past it the oldest are dropped.
pub(crate) const MAX_BUFFER: usize = 1000;
/// The largest `values` a stream accepts.
pub(crate) const MAX_VALUES: u32 = 1000;
/// The longest sampling period, in seconds.
pub(crate) const MAX_SAMPLE_S: u32 = 86_400;
/// Longest value text (the schema limit of `v` and `actualValue`).
const MAX_VALUE_CHARS: usize = 2500;

/// Where a monitor stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    /// `OpenPeriodicEventStream` is waiting for its answer; values are buffered.
    Opening,
    /// The stream is open.
    Open,
    /// No stream: each value goes out as `NotifyEvent`.
    Monitor,
}

impl Phase {
    fn text(self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Open => "open",
            Self::Monitor => "monitor",
        }
    }
}

/// A hardwired monitor and its stream.
#[derive(Debug)]
pub(super) struct Stream {
    id: u32,
    monitor_id: u32,
    component: Component,
    variable: Variable,
    sample_s: u32,
    interval: Option<u32>,
    values: Option<u32>,
    phase: Phase,
    buffer: VecDeque<(DateTime<Utc>, String)>,
    /// Values dropped from a full buffer since the last flush.
    dropped: u64,
    /// A `NotifyEvent` of this monitor is waiting for its answer.
    notify_in_flight: bool,
}

impl Stream {
    fn params(&self) -> PeriodicEventStreamParams {
        PeriodicEventStreamParams {
            interval: self.interval,
            values: self.values,
            custom_data: None,
        }
    }

    fn constant_data(&self) -> ConstantStreamData {
        ConstantStreamData {
            id: self.id,
            params: self.params(),
            variable_monitoring_id: self.monitor_id,
            custom_data: None,
        }
    }

    /// Buffers a value; a full buffer drops its oldest value. `true` when this is the first
    /// drop since the last flush.
    fn push(&mut self, at: DateTime<Utc>, value: String) -> bool {
        let mut first_drop = false;
        if self.buffer.len() >= MAX_BUFFER {
            self.buffer.pop_front();
            self.dropped += 1;
            first_drop = self.dropped == 1;
        }
        self.buffer.push_back((at, value));
        first_drop
    }

    /// Values per message: `values` when set (N15.FR.07), else everything buffered.
    fn per_message(&self) -> usize {
        self.values
            .filter(|values| *values > 0)
            .map_or(MAX_BUFFER, |values| values as usize)
    }

    /// `values` values are buffered (N15.FR.08), or, without `values`, the buffer holds
    /// [`MAX_BUFFER`] values: an open stream that can send flushes them before `interval`
    /// ends instead of dropping any.
    fn full(&self) -> bool {
        self.buffer.len() >= self.per_message()
    }
}

/// Whether the params make a stream flush at all (N11.FR.09, N15.FR.06/08).
fn flushes(interval: Option<u32>, values: Option<u32>) -> bool {
    interval.is_some_and(|n| n > 0) || values.is_some_and(|n| n > 0)
}

/// The next message of a buffer: up to `limit` values from the front, `basetime` the time of
/// the first and `t` the offsets in seconds (N15.FR.04, FR.09). Nothing is removed.
fn message(
    id: u32,
    buffer: &VecDeque<(DateTime<Utc>, String)>,
    limit: usize,
) -> Option<NotifyPeriodicEventStreamPayload> {
    let (basetime, _) = buffer.front()?;
    let count = limit.max(1).min(buffer.len());
    let data = buffer
        .iter()
        .take(count)
        .map(|(at, value)| {
            #[allow(
                clippy::cast_precision_loss,
                reason = "offsets are milliseconds within a buffer's lifetime"
            )]
            let t = (*at - *basetime).num_milliseconds() as f64 / 1000.0;
            StreamDataElement {
                t,
                v: value.clone(),
                custom_data: None,
            }
        })
        .collect();
    Some(NotifyPeriodicEventStreamPayload {
        data,
        id,
        pending: u32::try_from(buffer.len() - count).unwrap_or(u32::MAX),
        basetime: *basetime,
        custom_data: None,
    })
}

/// The monitors and streams of the station.
#[derive(Debug, Default)]
pub(crate) struct EventStreams {
    streams: Vec<Stream>,
    last_id: u32,
    last_monitor: u32,
}

impl EventStreams {
    fn get(&self, id: u32) -> Option<&Stream> {
        self.streams.iter().find(|stream| stream.id == id)
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut Stream> {
        self.streams.iter_mut().find(|stream| stream.id == id)
    }
}

fn status_info(reason: &str, info: &str) -> StatusInfo {
    StatusInfo {
        reason_code: reason.to_owned(),
        additional_info: Some(info.to_owned()),
        custom_data: None,
    }
}

fn invalid(text: impl Into<String>) -> StationError {
    StationError::InvalidArgument(text.into())
}

fn clip(text: String) -> String {
    if text.chars().count() > MAX_VALUE_CHARS {
        text.chars().take(MAX_VALUE_CHARS).collect()
    } else {
        text
    }
}

impl Station2Actor {
    /// `Command2::OpenEventStream`: a hardwired monitor of one variable and the
    /// `OpenPeriodicEventStream` for it (N11.FR.03).
    pub(super) fn cmd_open_event_stream(
        &mut self,
        component: Component,
        variable: Variable,
        sample_s: u32,
        params: (Option<u32>, Option<u32>),
        reply: Reply2,
    ) {
        let (interval, values) = params;
        if let Err(error) = self.check_open(&component, &variable, sample_s, interval, values) {
            let _ = reply.send(Err(error));
            return;
        }
        if self.link.conn.is_none() {
            let _ = reply.send(Err(StationError::NotConnected));
            return;
        }
        if let Err(error) = self.may_send(OpenPeriodicEventStream::NAME, Origin2::Station) {
            let _ = reply.send(Err(call_failure(error)));
            return;
        }
        let streams = &mut self.streams;
        let (Some(id), Some(monitor_id)) = (
            streams.last_id.checked_add(1),
            streams.last_monitor.checked_add(1),
        ) else {
            let _ = reply.send(Err(invalid("no stream ids are left")));
            return;
        };
        streams.last_id = id;
        streams.last_monitor = monitor_id;
        let stream = Stream {
            id,
            monitor_id,
            component,
            variable,
            sample_s,
            interval,
            values,
            phase: Phase::Opening,
            buffer: VecDeque::new(),
            dropped: 0,
            notify_in_flight: false,
        };
        let request = OpenPeriodicEventStreamRequest {
            constant_stream_data: stream.constant_data(),
            custom_data: None,
        };
        self.streams.streams.push(stream);
        // The monitor produces its first value now.
        self.on_stream_sample(id);
        self.call::<OpenPeriodicEventStream>(Origin2::Station, &request, move |actor, result| {
            let answer = match result {
                Err(error @ (CallError::NotConnected | CallError::NotRegistered { .. })) => {
                    actor.remove_stream(id);
                    Err(call_failure(error))
                }
                Err(error) => {
                    actor.stream_to_monitor(id);
                    Err(call_failure(error))
                }
                Ok(response) => {
                    if response.status == GenericStreamStatus::Accepted {
                        actor.stream_opened(id);
                    } else {
                        // N11.FR.07.
                        actor.log(
                            LogLevel::Warn,
                            format!(
                                "event stream {id} rejected: the monitor reports with NotifyEvent"
                            ),
                        );
                        actor.stream_to_monitor(id);
                    }
                    let mut payload = serde_json::to_value(&response).unwrap_or(Value::Null);
                    if let Some(object) = payload.as_object_mut() {
                        object.insert("id".to_owned(), id.into());
                        object.insert("variableMonitoringId".to_owned(), monitor_id.into());
                    }
                    Ok(Outcome2::Response { payload })
                }
            };
            let _ = reply.send(answer);
        });
    }

    fn check_open(
        &self,
        component: &Component,
        variable: &Variable,
        sample_s: u32,
        interval: Option<u32>,
        values: Option<u32>,
    ) -> Result<(), StationError> {
        if self.protocol() != Protocol::V21 {
            return Err(invalid("periodic event streams require OCPP 2.1"));
        }
        if !(1..=MAX_SAMPLE_S).contains(&sample_s) {
            return Err(invalid(format!("sample_s must be 1 to {MAX_SAMPLE_S}")));
        }
        if !flushes(interval, values) {
            return Err(invalid("give interval or values (or both) above 0"));
        }
        if values.is_some_and(|values| values > MAX_VALUES) {
            return Err(invalid(format!("values must be at most {MAX_VALUES}")));
        }
        if self.streams.streams.len() >= MAX_STREAMS {
            return Err(invalid(format!(
                "at most {MAX_STREAMS} event streams can be open"
            )));
        }
        match self.dm.find(component, variable) {
            Lookup::Found(target) if target.spec.mutability == Mutability::WriteOnly => {
                Err(invalid("a write-only variable cannot be monitored"))
            }
            Lookup::Found(_) => Ok(()),
            Lookup::UnknownComponent => Err(invalid(format!(
                "unknown component {}",
                super::link::sanitize(&component.name)
            ))),
            Lookup::UnknownVariable => Err(invalid(format!(
                "unknown variable {}",
                super::link::sanitize(&variable.name)
            ))),
        }
    }

    fn stream_opened(&mut self, id: u32) {
        let Some(stream) = self.streams.get_mut(id) else {
            return;
        };
        stream.phase = Phase::Open;
        if let Some(interval) = stream.interval.filter(|interval| *interval > 0) {
            self.timers.set(
                TimerKey2::EventStreamFlush(id),
                Duration::from_secs(u64::from(interval)),
            );
        }
        self.flush_full(id);
    }

    /// The monitor reports with `NotifyEvent` from now on.
    fn stream_to_monitor(&mut self, id: u32) {
        if let Some(stream) = self.streams.get_mut(id) {
            stream.phase = Phase::Monitor;
            stream.buffer.clear();
            stream.dropped = 0;
        }
        self.timers.cancel(&TimerKey2::EventStreamFlush(id));
    }

    fn remove_stream(&mut self, id: u32) {
        self.streams.streams.retain(|stream| stream.id != id);
        self.timers.cancel(&TimerKey2::EventStreamSample(id));
        self.timers.cancel(&TimerKey2::EventStreamFlush(id));
    }

    /// The monitor of stream `id` produces a value.
    pub(super) fn on_stream_sample(&mut self, id: u32) {
        let Some(stream) = self.streams.get(id) else {
            return;
        };
        let value = match self.dm.find(&stream.component, &stream.variable) {
            Lookup::Found(target) => {
                let live = |live| self.live_value(live);
                self.dm.read(&target, &live)
            }
            _ => None,
        };
        let sample = Duration::from_secs(u64::from(stream.sample_s));
        self.timers.set(TimerKey2::EventStreamSample(id), sample);
        let Some(value) = value.map(clip) else {
            return;
        };
        let now = self.clock.now_utc();
        let Some(stream) = self.streams.get_mut(id) else {
            return;
        };
        match stream.phase {
            Phase::Opening | Phase::Open => {
                if stream.push(now, value) {
                    self.log(
                        LogLevel::Warn,
                        format!(
                            "event stream {id}: {MAX_BUFFER} values buffered, dropping the oldest"
                        ),
                    );
                }
                self.flush_full(id);
            }
            Phase::Monitor => self.notify_monitor_value(id, now, value),
        }
    }

    /// `interval` seconds have passed: send what is buffered (N15.FR.06/07).
    pub(super) fn on_stream_flush(&mut self, id: u32) {
        let Some(stream) = self.streams.get(id) else {
            return;
        };
        if stream.phase != Phase::Open {
            return;
        }
        if let Some(interval) = stream.interval.filter(|interval| *interval > 0) {
            self.timers.set(
                TimerKey2::EventStreamFlush(id),
                Duration::from_secs(u64::from(interval)),
            );
        }
        self.send_stream_message(id);
    }

    /// Sends one message per `values` values while that many are buffered (N15.FR.08).
    fn flush_full(&mut self, id: u32) {
        while self
            .streams
            .get(id)
            .is_some_and(|stream| stream.phase == Phase::Open && stream.full())
        {
            if !self.send_stream_message(id) {
                return;
            }
        }
    }

    /// Sends everything buffered (N13.FR.03, and after a reconnect). `false` when something
    /// could not be sent.
    fn flush_all(&mut self, id: u32) -> bool {
        while self
            .streams
            .get(id)
            .is_some_and(|stream| !stream.buffer.is_empty())
        {
            if !self.send_stream_message(id) {
                return false;
            }
        }
        true
    }

    /// Sends the next `NotifyPeriodicEventStream` of stream `id` as a SEND (N15.FR.01) and
    /// removes its values from the buffer. `false` when nothing went out.
    fn send_stream_message(&mut self, id: u32) -> bool {
        let Some(stream) = self.streams.get(id) else {
            return false;
        };
        let Some(payload) = message(id, &stream.buffer, stream.per_message()) else {
            return false;
        };
        let Some(connection) = self.link.conn.clone() else {
            return false;
        };
        if self
            .may_send(NOTIFY_PERIODIC_EVENT_STREAM, Origin2::Station)
            .is_err()
        {
            return false;
        }
        let count = payload.data.len();
        let sent = serde_json::to_value(&payload)
            .map_err(|error| error.to_string())
            .and_then(|value| {
                connection
                    .send_unconfirmed(NOTIFY_PERIODIC_EVENT_STREAM, value)
                    .map_err(|error| error.to_string())
            });
        match sent {
            Ok(_) => {
                if let Some(stream) = self.streams.get_mut(id) {
                    stream.buffer.drain(..count.min(stream.buffer.len()));
                    stream.dropped = 0;
                }
                true
            }
            Err(error) => {
                self.log(
                    LogLevel::Warn,
                    format!(
                        "NotifyPeriodicEventStream {id} not sent: {}",
                        super::link::sanitize(&error)
                    ),
                );
                false
            }
        }
    }

    /// One value of a monitor without a stream, as `NotifyEvent` (`Periodic`,
    /// `HardWiredMonitor`). A value is dropped while the previous one is unanswered or the
    /// station cannot send.
    fn notify_monitor_value(&mut self, id: u32, at: DateTime<Utc>, value: String) {
        let Some(stream) = self.streams.get(id) else {
            return;
        };
        if stream.notify_in_flight
            || self.link.conn.is_none()
            || self.may_send(NotifyEvent::NAME, Origin2::Station).is_err()
        {
            return;
        }
        let request = NotifyEventRequest {
            generated_at: at,
            seq_no: 0,
            tbc: None,
            event_data: vec![EventData {
                event_id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                timestamp: at,
                trigger: EventTrigger::Periodic,
                actual_value: value,
                event_notification_type: EventNotificationKind::HardWiredMonitor,
                component: stream.component.clone(),
                variable: stream.variable.clone(),
                cause: None,
                tech_code: None,
                tech_info: None,
                cleared: None,
                transaction_id: None,
                variable_monitoring_id: Some(u64::from(stream.monitor_id)),
                severity: None,
                custom_data: None,
            }],
            custom_data: None,
        };
        if let Some(stream) = self.streams.get_mut(id) {
            stream.notify_in_flight = true;
        }
        self.call::<NotifyEvent>(Origin2::Station, &request, move |actor, _| {
            if let Some(stream) = actor.streams.get_mut(id) {
                stream.notify_in_flight = false;
            }
        });
    }

    /// Sends what the open streams buffered while the station could not; called after an
    /// accepted boot and after a reconnect.
    pub(super) fn flush_event_streams(&mut self) {
        let open: Vec<u32> = self
            .streams
            .streams
            .iter()
            .filter(|stream| stream.phase == Phase::Open)
            .map(|stream| stream.id)
            .collect();
        for id in open {
            self.flush_all(id);
        }
    }

    /// `Command2::CloseEventStream` (N13): flush, `ClosePeriodicEventStream`, then the monitor
    /// reports with `NotifyEvent`, or is removed with `remove_monitor`.
    pub(super) fn cmd_close_event_stream(&mut self, id: u32, remove_monitor: bool, reply: Reply2) {
        if self.protocol() != Protocol::V21 {
            let _ = reply.send(Err(invalid("periodic event streams require OCPP 2.1")));
            return;
        }
        let Some(phase) = self.streams.get(id).map(|stream| stream.phase) else {
            let _ = reply.send(Err(invalid(format!("no event stream {id}"))));
            return;
        };
        let state = |reason: String| {
            Err(StationError::InvalidState {
                connector: None,
                reason,
            })
        };
        match phase {
            Phase::Opening => {
                let _ = reply.send(state(format!("event stream {id} is still opening")));
            }
            Phase::Monitor if remove_monitor => {
                self.remove_stream(id);
                let _ = reply.send(Ok(Outcome2::Done));
            }
            Phase::Monitor => {
                let _ = reply.send(state(format!(
                    "event stream {id} is not open; give remove_monitor = true to remove its monitor"
                )));
            }
            Phase::Open => {
                if self.link.conn.is_none() {
                    let _ = reply.send(Err(StationError::NotConnected));
                    return;
                }
                if let Err(error) = self.may_send(ClosePeriodicEventStream::NAME, Origin2::Station)
                {
                    let _ = reply.send(Err(call_failure(error)));
                    return;
                }
                if !self.flush_all(id) {
                    let _ = reply.send(state(format!(
                        "event stream {id}: the buffered values could not be sent"
                    )));
                    return;
                }
                if remove_monitor {
                    self.remove_stream(id);
                } else {
                    self.stream_to_monitor(id);
                }
                let request = ClosePeriodicEventStreamRequest {
                    id,
                    custom_data: None,
                };
                self.call::<ClosePeriodicEventStream>(
                    Origin2::Station,
                    &request,
                    move |_, result| {
                        let answer = result
                            .map(|response| Outcome2::Response {
                                payload: serde_json::to_value(&response).unwrap_or(Value::Null),
                            })
                            .map_err(call_failure);
                        let _ = reply.send(answer);
                    },
                );
            }
        }
    }

    /// Refreshes the stream rows of the snapshot.
    pub(super) fn refresh_stream_view(&mut self) {
        let views: Vec<EventStreamView> = self
            .streams
            .streams
            .iter()
            .map(|stream| EventStreamView {
                id: stream.id,
                variable_monitoring_id: stream.monitor_id,
                component: stream.component.name.clone(),
                evse: stream
                    .component
                    .evse
                    .as_ref()
                    .and_then(|evse| u32::try_from(evse.id).ok()),
                connector: stream
                    .component
                    .evse
                    .as_ref()
                    .and_then(|evse| evse.connector_id)
                    .and_then(|id| u32::try_from(id).ok()),
                variable: stream.variable.name.clone(),
                instance: stream.variable.instance.clone(),
                sample_s: stream.sample_s,
                interval: stream.interval,
                values: stream.values,
                state: stream.phase.text().to_owned(),
                buffered: stream.buffer.len(),
            })
            .collect();
        if self.state.event_streams != views {
            self.state.event_streams = views;
        }
    }
}

/// `GetPeriodicEventStream` (N12.FR.01): every open stream.
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn get_periodic_event_stream(
    actor: &mut Station2Actor,
    responder: Responder<GetPeriodicEventStream>,
    _request: GetPeriodicEventStreamRequest,
) {
    let open: Vec<ConstantStreamData> = actor
        .streams
        .streams
        .iter()
        .filter(|stream| stream.phase == Phase::Open)
        .map(Stream::constant_data)
        .collect();
    actor.respond(
        responder,
        GetPeriodicEventStreamResponse {
            constant_stream_data: (!open.is_empty()).then_some(open),
            custom_data: None,
        },
    );
}

/// `AdjustPeriodicEventStream` (N14): new `interval` and/or `values` for an open stream; a
/// field the request leaves out keeps its value.
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn adjust_periodic_event_stream(
    actor: &mut Station2Actor,
    responder: Responder<AdjustPeriodicEventStream>,
    request: AdjustPeriodicEventStreamRequest,
) {
    let id = request.id;
    let refusal = match actor.streams.get(id) {
        Some(stream) if stream.phase == Phase::Open => {
            let interval = request.params.interval.or(stream.interval);
            let values = request.params.values.or(stream.values);
            if request.params.interval.is_none() && request.params.values.is_none() {
                Some(("MissingParam", "give interval or values"))
            } else if !flushes(interval, values) {
                Some(("InvalidValue", "interval and values cannot both be 0"))
            } else if values.is_some_and(|values| values > MAX_VALUES) {
                Some(("InvalidValue", "values is above 1000"))
            } else {
                None
            }
        }
        _ => Some(("NotFound", "no open event stream has this id")),
    };
    if let Some((reason, info)) = refusal {
        actor.respond(
            responder,
            AdjustPeriodicEventStreamResponse {
                status: GenericStreamStatus::Rejected,
                status_info: Some(status_info(reason, info)),
                custom_data: None,
            },
        );
        return;
    }
    if let Some(stream) = actor.streams.get_mut(id) {
        if request.params.interval.is_some() {
            stream.interval = request.params.interval;
        }
        if request.params.values.is_some() {
            stream.values = request.params.values;
        }
    }
    actor.respond(
        responder,
        AdjustPeriodicEventStreamResponse {
            status: GenericStreamStatus::Accepted,
            status_info: None,
            custom_data: None,
        },
    );
    // N14.FR.03: the new rate applies at once.
    match actor
        .streams
        .get(id)
        .and_then(|stream| stream.interval)
        .filter(|interval| *interval > 0)
    {
        Some(interval) => actor.timers.set(
            TimerKey2::EventStreamFlush(id),
            Duration::from_secs(u64::from(interval)),
        ),
        None => {
            actor.timers.cancel(&TimerKey2::EventStreamFlush(id));
        }
    }
    actor.flush_full(id);
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at_ms(ms: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + chrono::Duration::milliseconds(ms)
    }

    fn stream(values: Option<u32>) -> Stream {
        Stream {
            id: 3,
            monitor_id: 4,
            component: Component {
                evse: None,
                name: "ChargingStation".to_owned(),
                instance: None,
                custom_data: None,
            },
            variable: Variable {
                name: "AvailabilityState".to_owned(),
                instance: None,
                custom_data: None,
            },
            sample_s: 1,
            interval: Some(10),
            values,
            phase: Phase::Open,
            buffer: VecDeque::new(),
            dropped: 0,
            notify_in_flight: false,
        }
    }

    #[test]
    fn messages_carry_basetime_offsets_and_pending() {
        let mut stream = stream(Some(2));
        for (ms, value) in [(0, "a"), (1500, "b"), (2250, "c")] {
            stream.push(at_ms(ms), value.to_owned());
        }
        assert!(stream.full());
        let payload = message(3, &stream.buffer, stream.per_message()).unwrap();
        assert_eq!(payload.basetime, at_ms(0));
        assert_eq!(payload.pending, 1);
        let offsets: Vec<f64> = payload.data.iter().map(|element| element.t).collect();
        assert_eq!(offsets, [0.0, 1.5]);
        // A stream without `values` sends everything at once.
        let all = message(3, &stream.buffer, MAX_BUFFER).unwrap();
        assert_eq!((all.data.len(), all.pending), (3, 0));
        let value = serde_json::to_value(&payload).unwrap();
        crate::ocpp::schema::SchemaRegistry::for_protocol(Protocol::V21)
            .unwrap()
            .validate_send(NOTIFY_PERIODIC_EVENT_STREAM, &value)
            .unwrap();
        assert!(message(3, &VecDeque::new(), 5).is_none());
    }

    #[test]
    fn the_buffer_is_bounded_and_drops_the_oldest() {
        let mut stream = stream(None);
        let mut first_drops = 0;
        for n in 0..(MAX_BUFFER + 5) {
            if stream.push(at_ms(0), n.to_string()) {
                first_drops += 1;
            }
        }
        assert_eq!(stream.buffer.len(), MAX_BUFFER);
        assert_eq!(stream.buffer.front().map(|(_, v)| v.as_str()), Some("5"));
        assert_eq!((stream.dropped, first_drops), (5, 1));
    }

    #[test]
    fn a_full_buffer_flushes_without_values() {
        // Without `values`, a buffer of MAX_BUFFER values is sent before `interval` ends, so
        // a connected stream never drops values.
        let mut stream = stream(None);
        for n in 0..(MAX_BUFFER - 1) {
            stream.push(at_ms(0), n.to_string());
        }
        assert!(!stream.full());
        stream.push(at_ms(0), "last".to_owned());
        assert!(stream.full());
        assert_eq!(stream.dropped, 0);
    }

    #[test]
    fn a_stream_flushes_on_interval_or_values() {
        assert!(flushes(Some(1), None));
        assert!(flushes(Some(0), Some(3)));
        assert!(!flushes(Some(0), Some(0)));
        assert!(!flushes(None, None));
    }
}
