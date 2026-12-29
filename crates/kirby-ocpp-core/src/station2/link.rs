//! The link to the CSMS: connect, reconnect, boot, registration and heartbeat.
//!
//! # Rules
//!
//! * `Connect` opens the connection in a spawned task (`Connection::connect` can take up to
//!   the call timeout); the result comes back as `Internal2::Connected`.
//! * Anything that ends the link unexpectedly (a failed attempt, a `Closed` event) schedules
//!   a reconnect while `wanted` and attempts are left (`max_attempts == 0` is unlimited).
//!   The Part 4 delay in `backoff` resets on every successful WebSocket upgrade. The
//!   attempt counter resets when the link is registered and on a manual `Connect` /
//!   `Reconnect`. When the attempts end, `reconnect_stopped` says why; the next `Connect`
//!   clears it.
//! * `Disconnect` and shutdown cancel reconnect, boot retry and heartbeat and fail calls in
//!   flight. A `Closed` event of a link the station closed itself never reaches the actor
//!   (the link is dropped first), so it can never trigger a backoff. Frames the link had
//!   already buffered are published first, up to a bound. A `Disconnect` also drops an
//!   ordinary reset in its `Rebooting` phase, so the next boot is a power-up.
//! * Every task result carries the link generation; results of an older link are ignored.
//! * Each attempt takes its URL, identity and password from the network profile that
//!   `network` picks from `NetworkConfigurationPriority` (B10); slot 0 is the command line.
//!
//! # Registration (B01 to B04)
//!
//! * The registration survives a lost link: a reconnect with an `Accepted` registration does
//!   **not** boot again. It re-sends the connector statuses (all of them when the offline
//!   period exceeded `OfflineThreshold`, otherwise those that changed), delivers the
//!   transaction queue and sends a `Heartbeat`. Only `Disconnect` and a simulated reset clear
//!   the registration, so the next connect boots.
//! * A new `BasicAuthPassword` (URL without a password) closes the link once the answer is
//!   queued and reconnects with it right away, on the same path: no boot, queue kept (A01).
//!   A bootstrap run waits for the recorded answer before it reconnects.
//! * A reconnect with a `Pending`, `Rejected` or missing registration boots again.
//! * The reason of a boot is the reason of the reset in progress, else the reason of the last
//!   boot that was not accepted (the retries repeat it), else `PowerUp`. `Command2::Boot`
//!   sends `Unknown`, a boot asked for by `TriggerMessage` sends `Triggered`.
//! * `Accepted`: the interval of the answer replaces `HeartbeatInterval` when positive
//!   (B01.FR.04), the CSMS clock offset is logged (the system clock is never set), then the
//!   statuses of all connectors go out, the transaction queue is delivered and the heartbeat
//!   timer is armed, in this order. The heartbeat period is fixed; it does not restart when
//!   other messages are sent.
//! * `Pending` / `Rejected`: no heartbeat; `BootNotification` is repeated after the interval
//!   of the answer, or after `max(1 s, HeartbeatInterval)` when that is 0, never earlier
//!   unless the CSMS triggers it (B02.FR.04). The channel stays open (B02.FR.06). While
//!   `Rejected` every CALL of the CSMS is answered with `SecurityError` (B03.FR.08).
//! * A failed `BootNotification` CALL (timeout, CALLERROR) is repeated after the same period.

mod backoff;

use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::mpsc;

use super::actor::{Internal2, Station2Actor, TimerKey2};
use super::calls::call_failure;
use super::command::Outcome2;
use super::reset::ResetPhase;
use super::security_events::PendingSecurityEvent;
use super::types::{Origin2, Reply2};
use crate::config::StationConfig;
use crate::error::CallError;
use crate::link_driver::{
    Drained, MIN_PERIOD, ReconnectPlan, close_in_background, describe_close, drain_buffered,
    open_connection, period_of_secs, redact_url, wait_for_close,
};
use crate::ocpp::Protocol;
use crate::ocpp::frame::{Direction, ErrorCode, FrameRecord};
use crate::ocpp::responder::ReplyHandle;
use crate::ocpp::v2::messages::{
    BootNotification, BootNotificationRequest, BootNotificationResponse, BootReason, Heartbeat,
    HeartbeatRequest, RegistrationStatus, ResetKind,
};
use crate::ocpp::v2::types::{ChargingStation, WireEnum};
use crate::platform::task::{self, JoinHandle};
use crate::station::LogLevel;
use crate::ws::{
    ConnectError, ConnectOptions, Connection, ConnectionEvent, ConnectionState, SchemaSet,
};

/// One password change in a fresh bootstrap run. Only the CALL ID crosses
/// the interval between accepting the update and sending the reply.
enum PasswordUpdate {
    Initial,
    Pending(String),
    Accepted,
    Unavailable,
}

/// The connection to the CSMS and everything about keeping it.
pub(crate) struct Link2 {
    pub(super) conn: Option<Connection>,
    pub(super) events: Option<mpsc::Receiver<ConnectionEvent>>,
    /// Bumped whenever the link is replaced or torn down; stale task results carry an old value.
    pub(super) generation: u64,
    password_update: PasswordUpdate,
    /// The task opening the connection, while one is being opened.
    pub(super) connecting: Option<JoinHandle<()>>,
    negotiation: Option<JoinHandle<()>>,
    /// `false` after `Disconnect` and before the first `Connect`: no automatic reconnects.
    pub(super) wanted: bool,
    /// Reconnect attempts made since the last reset (registered link, manual `Connect`).
    attempts: u32,
    backoff: backoff::Backoff,
    /// A `BootNotification` CALL is in flight.
    boot_in_flight: bool,
    /// A station-originated `Heartbeat` CALL is in flight; the timer skips its period.
    heartbeat_in_flight: bool,
    /// Answers to our CALLs whose frame arrived but whose `CallDone` was not handled yet. An
    /// incoming CALL handles that many answers first (wire order).
    pub(super) answers_ahead: usize,
    /// The schemas (2.0.1 or 2.1) the connection validates against; built once.
    schemas: SchemaSet,
    /// When the link was lost; cleared once the statuses were re-sent.
    offline_since: Option<DateTime<Utc>>,
    /// Reason of the last boot that was not accepted; the retry repeats it.
    retry_reason: Option<BootReason>,
    /// Security events raised by the station that the CSMS has not received yet.
    pub(super) security_outbox: Vec<PendingSecurityEvent>,
    /// The last runtime id given to an outbox entry.
    pub(super) security_event_ids: u64,
}

impl Link2 {
    pub(super) fn cancel_negotiation(&mut self) {
        if let Some(task) = self.negotiation.take() {
            task.abort();
        }
    }

    /// A link that is not wanted yet, with the schema set of `protocol` (2.0.1 or 2.1).
    pub(super) fn new(protocol: Protocol) -> Self {
        Self {
            conn: None,
            events: None,
            generation: 0,
            password_update: PasswordUpdate::Unavailable,
            connecting: None,
            negotiation: None,
            wanted: false,
            attempts: 0,
            backoff: backoff::Backoff::default(),
            boot_in_flight: false,
            heartbeat_in_flight: false,
            answers_ahead: 0,
            schemas: SchemaSet::for_protocol(protocol).expect("bundled OCPP 2.x schemas compile"),
            offline_since: None,
            retry_reason: None,
            security_outbox: Vec::new(),
            security_event_ids: 0,
        }
    }
}

pub(super) fn has_client_identity(config: &StationConfig) -> bool {
    config.tls.cert_file.is_some() || config.tls.identity_pem.is_some()
}

/// `SecurityProfile` of a station started with `config`: 3 with a client certificate on
/// `wss`, 2 with a password on `wss`, 1 with a password on `ws`, else 0.
pub(super) fn security_profile_of(config: &StationConfig, device_model_password: bool) -> u8 {
    let Ok(url) = url::Url::parse(&config.url) else {
        return 0;
    };
    let secure = url.scheme() == "wss";
    let has_password = url.password().is_some() || device_model_password;
    match (secure, has_password) {
        (true, _) if has_client_identity(config) => 3,
        (true, true) => 2,
        (false, true) => 1,
        _ => 0,
    }
}

/// `url` with the Basic Auth credentials of the device model in its userinfo, or `None` when
/// the URL carries a password already (the URL wins) or cannot be parsed. Id and password
/// are percent-escaped byte by byte: the handshake decodes the userinfo, so the UTF-8 bytes
/// reach the `Authorization` header as they are (A00.FR.205).
fn with_basic_credentials(url: &str, charge_point_id: &str, password: &str) -> Option<String> {
    let mut parsed = url::Url::parse(url).ok()?;
    if parsed.password().is_some() {
        return None;
    }
    parsed
        .set_username(&userinfo_escape(charge_point_id))
        .ok()?;
    parsed.set_password(Some(&userinfo_escape(password))).ok()?;
    Some(parsed.to_string())
}

/// `text` percent-encoded so that nothing but ASCII letters and digits is left as is: the
/// `url` crate itself leaves `%` unescaped in a userinfo.
fn userinfo_escape(text: &str) -> String {
    percent_encoding::percent_encode(text.as_bytes(), percent_encoding::NON_ALPHANUMERIC)
        .to_string()
}

/// The CSMS clock against the station clock, for logs. The system clock is never set.
fn describe_offset(offset: chrono::Duration) -> String {
    let direction = if offset.num_milliseconds() >= 0 {
        "ahead"
    } else {
        "behind"
    };
    format!(
        "CSMS clock is {}ms {direction}",
        offset.num_milliseconds().abs()
    )
}

/// Text from the network or from a station id, safe to print.
pub(super) fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if crate::text::is_unsafe_char(c) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl Station2Actor {
    fn connect_options(&self) -> ConnectOptions {
        ConnectOptions {
            ping_interval: self.ws_ping_interval(),
            call_timeout: self.config.call_timeout(),
            serialize_calls: true,
            show_secrets: self.config.show_secrets,
            write_timeout: crate::ws::DEFAULT_WRITE_TIMEOUT,
            schemas: self.link.schemas.clone(),
        }
    }

    /// `Command2::Connect`.
    pub(super) fn cmd_connect(&mut self, reply: Reply2) {
        self.connect();
        let _ = reply.send(Ok(Outcome2::Done));
    }

    /// `Command2::Disconnect`.
    pub(super) fn cmd_disconnect(&mut self, reply: Reply2) {
        // An ordinary reset can be cut short. A resuming reset still has transactions to resume.
        if self.reset.as_ref().is_some_and(|plan| {
            plan.phase == ResetPhase::Rebooting && plan.kind != ResetKind::ImmediateAndResume
        }) {
            self.reset = None;
        }
        self.disconnect();
        let _ = reply.send(Ok(Outcome2::Done));
    }

    /// `Command2::Reconnect`.
    pub(super) fn cmd_reconnect(&mut self, reply: Reply2) {
        self.disconnect();
        self.connect();
        let _ = reply.send(Ok(Outcome2::Done));
    }

    /// `Command2::Boot`.
    pub(super) fn cmd_boot(&mut self, reply: Reply2) {
        if self.link.conn.is_none() {
            let _ = reply.send(Err(crate::error::StationError::NotConnected));
        } else {
            self.send_boot(BootReason::Unknown, Some(reply));
        }
    }

    /// `Command2::Heartbeat`.
    pub(super) fn cmd_heartbeat(&mut self, reply: Reply2) {
        self.send_heartbeat(Origin2::Station, Some(reply));
    }

    /// Opens the connection unless one is open or being opened; resets the backoff.
    fn connect(&mut self) {
        self.link.wanted = true;
        self.link.attempts = 0;
        self.timers.cancel(&TimerKey2::Reconnect);
        if self.link.conn.is_some() || self.link.connecting.is_some() {
            return;
        }
        self.network_restart();
        self.start_connect(None);
    }

    /// Closes the connection and stops all automatic behavior; the next connect boots.
    fn disconnect(&mut self) {
        self.link.cancel_negotiation();
        self.link.wanted = false;
        self.link.attempts = 0;
        self.state.reconnect_stopped = None;
        self.timers.cancel(&TimerKey2::Reconnect);
        if let Some(handle) = self.link.connecting.take() {
            handle.abort();
        }
        // Taken before `link_down`, which then no longer sees it: count the drop here.
        let connection = self.link.conn.take();
        if let Some(connection) = &connection {
            connection.stop_sending();
            self.load.disconnected();
        }
        let mut events = self.link.events.take();
        self.drain_buffered_events(events.as_mut());
        self.finish_answered_calls();
        self.link_down(&CallError::Closed { code: None });
        close_in_background(connection, events);
        self.state.connection = ConnectionState::Disconnected;
        self.state.registration = None;
        self.link.offline_since = None;
        self.log(LogLevel::Info, "disconnected".to_owned());
    }

    /// A simulated reboot: closes the connection before opening a new one (even with
    /// automatic reconnect disabled). The registration is cleared, so the new link boots.
    pub(super) fn reconnect_for_reset(&mut self) {
        // Taken before `link_down`, which then no longer sees it: count the drop here.
        let connection = self.link.conn.take();
        if let Some(connection) = &connection {
            connection.stop_sending();
            self.load.disconnected();
        }
        let mut events = self.link.events.take();
        self.drain_buffered_events(events.as_mut());
        self.finish_answered_calls();
        self.link_down(&CallError::Closed { code: None });
        if let Some(connection) = connection {
            connection.close();
        }
        self.state.registration = None;
        self.link.offline_since = None;
        self.link.wanted = true;
        self.link.attempts = 0;
        self.timers.cancel(&TimerKey2::Reconnect);
        if let Some(handle) = self.link.connecting.take() {
            handle.abort();
        }
        // B10.FR.04: a reboot starts at the first priority entry.
        self.network_restart();
        // The CSMS can replace the old session at the new upgrade. Let it read the
        // ResetResponse on the old socket before starting that upgrade.
        self.start_connect(events);
    }

    /// Only a new station gets a baseline. A simulated restart can restore
    /// the current password but cannot establish its origin.
    pub(super) fn note_basic_auth_bootstrap(&mut self) {
        if self.basic_auth_password().is_some() {
            self.link.password_update = PasswordUpdate::Initial;
        }
    }

    /// A local edit or an ambiguous update breaks the link between the initial
    /// password, the CSMS request and the credentials used for later connections.
    pub(super) fn invalidate_password_update(&mut self) {
        self.state.basic_auth_updated = None;
        self.link.password_update = PasswordUpdate::Unavailable;
    }

    pub(super) fn accept_password_update(&mut self, id: &str, changed: bool) {
        let initial = self.state.basic_auth
            && self.state.basic_auth_updated == Some(false)
            && self.state.basic_auth_boot.0.is_some()
            && self.registration_accepted();
        self.invalidate_password_update();
        if initial && changed {
            self.link.password_update = PasswordUpdate::Pending(id.to_owned());
        }
    }

    /// Wait for the matching wire reply. Closing on the next timer tick can
    /// discard its frame while the connection task is still writing it.
    fn observe_password_reply(&mut self, record: &FrameRecord) {
        if let PasswordUpdate::Pending(id) = &self.link.password_update
            && record.direction == Direction::Out
            && record.action.as_deref() == Some("SetVariables")
            && record.msg_id.as_deref() == Some(id)
        {
            self.link.password_update = if record.frame.get(0).is_some_and(|kind| kind == 3)
                && record
                    .frame
                    .pointer("/2/setVariableResult/0/attributeStatus")
                    .is_some_and(|status| status == "Accepted")
            {
                PasswordUpdate::Accepted
            } else {
                PasswordUpdate::Unavailable
            };
            self.schedule_password_reconnect();
        }
    }

    /// `BasicAuthPassword` changed while the link is up and the URL carries no password (the
    /// URL wins): the answer to the CSMS is queued, so the next step is to drop the link and
    /// open it again with the new password. The registration stays, so there is no boot.
    pub(super) fn schedule_password_reconnect(&mut self) {
        let url_has_password =
            url::Url::parse(self.network_target_url()).map_or(true, |url| url.password().is_some());
        if url_has_password || self.link.conn.is_none() {
            return;
        }
        // The reconnect timer is otherwise armed only while no link is up, so a timer that
        // fires with a link up is this one. It fires after the current handler returned, so
        // the answer is queued before the close.
        let delay = if matches!(self.link.password_update, PasswordUpdate::Pending(_)) {
            // Bound the wait even if the reply never reaches the wire.
            self.config.call_timeout()
        } else {
            Duration::ZERO
        };
        self.timers.set(TimerKey2::Reconnect, delay);
    }

    /// A new client certificate was stored while the link is up (A02.FR.08): once the answer
    /// is queued the link closes and opens again with it, on the password reconnect path (no
    /// boot, queue kept).
    pub(super) fn schedule_security_reconnect(&mut self) {
        if self.link.conn.is_some() {
            self.timers.set(TimerKey2::Reconnect, Duration::ZERO);
        }
    }

    fn reconnect_with_new_password(&mut self) {
        self.log(
            LogLevel::Info,
            "security parameters changed; reconnecting with them".to_owned(),
        );
        let connection = self.link.conn.clone();
        if let Some(connection) = &connection {
            connection.stop_sending();
        }
        let mut events = self.link.events.take();
        self.drain_buffered_events(events.as_mut());
        self.finish_answered_calls();
        self.link_down(&CallError::Closed { code: None });
        self.link.attempts = 0;
        let closing = if self.config.bootstrap_basic_auth {
            // Let the CSMS process the update before the next login.
            if let Some(connection) = connection {
                connection.close();
            }
            events
        } else {
            close_in_background(connection, events);
            None
        };
        if self.link.wanted && self.link.connecting.is_none() {
            self.start_connect(closing);
        }
    }

    /// Only a password inserted here for the original loopback endpoint can
    /// establish which device model value went into this upgrade.
    fn apply_basic_credentials(&mut self, config: &mut StationConfig, user: &str, password: &str) {
        let Some(url) = with_basic_credentials(&config.url, user, password) else {
            self.invalidate_password_update();
            return;
        };
        if !config.bootstrap_basic_auth
            || config.persist
            || config.show_secrets
            || config.url != self.config.url
            || self.network_target_security_profile().is_some()
            || user != self.config.charge_point_id
            || self.basic_auth_password() != Some(password)
            || !url::Url::parse(&config.url)
                .is_ok_and(|url| url.username().is_empty() && crate::config::is_loopback_ip(&url))
        {
            self.invalidate_password_update();
        }
        config.url = url;
    }

    /// A temporary connection for TC_B_58_CSMS never handles OCPP traffic.
    pub(super) fn cmd_check_subprotocol(&mut self, mut reply: Reply2) {
        let invalid = |reason| crate::error::StationError::InvalidState {
            connector: None,
            reason,
        };
        if self.link.wanted
            || self.link.conn.is_some()
            || self.link.connecting.is_some()
            || self.reset.is_some()
            || self.state.connection != ConnectionState::Disconnected
        {
            let _ = reply.send(Err(invalid(
                "disconnect the station before checking the subprotocol".to_owned(),
            )));
            return;
        }
        if self
            .link
            .negotiation
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            let _ = reply.send(Err(invalid(
                "a subprotocol check is already running".to_owned(),
            )));
            return;
        }
        self.network_restart();
        let config = self.connection_config();
        self.link.negotiation = Some(task::spawn(async move {
            let result = tokio::select! {
                biased;
                () = reply.closed() => return,
                result = crate::ws::check_subprotocol_negotiation(&config) => result,
            };
            let _ = reply.send(result.map(|status| Outcome2::Response {
                payload: serde_json::json!({"refused":status, "selected":config.protocol.token()}),
            }).map_err(invalid));
        }));
    }

    /// The same endpoint, authentication and TLS settings for the next upgrade or check.
    fn connection_config(&mut self) -> StationConfig {
        let mut config = self.config.clone();
        // B10: the network profile of the attempt (slot 0 is the command line) and the
        // credentials it sends.
        let credentials = self.network_prepare_connect(&mut config);
        // The URL wins; else the password of the profile or of the device model, applied at
        // the next connect.
        if let Some((user, password)) = &credentials {
            self.apply_basic_credentials(&mut config, user, password);
        } else {
            self.invalidate_password_update();
        }
        // The stored client certificate and the installed CSMS roots (A02, M05).
        self.apply_certificate_transport(&mut config);
        config
    }

    fn start_connect(&mut self, closing: Option<mpsc::Receiver<ConnectionEvent>>) {
        self.link.cancel_negotiation();
        self.state.reconnect_stopped = None;
        self.link.generation += 1;
        let generation = self.link.generation;
        self.state.connection = ConnectionState::Connecting;
        let config = self.connection_config();
        self.log(
            LogLevel::Info,
            format!("connecting to {}", redact_url(&config.url)),
        );
        self.state.security_profile = self.effective_security_profile();
        self.dm.security_profile = self.state.security_profile;
        let internal = self.internal_tx.clone();
        let options = self.connect_options();
        let load = self.load.clone();
        self.link.connecting = Some(task::spawn(async move {
            if let Some(events) = closing {
                wait_for_close(events).await;
            }
            let result = open_connection(&config, options, load).await;
            let _ = internal.send(Internal2::Connected { generation, result });
        }));
    }

    pub(super) fn on_connect_result(
        &mut self,
        generation: u64,
        result: Result<(Connection, mpsc::Receiver<ConnectionEvent>), ConnectError>,
    ) {
        if generation != self.link.generation {
            // A superseded attempt: dropping the connection closes it.
            return;
        }
        self.link.connecting = None;
        match result {
            Ok((connection, events)) => {
                self.load.connected();
                self.link.backoff = backoff::Backoff::default();
                self.state.basic_auth_updated = match self.link.password_update {
                    PasswordUpdate::Initial => Some(false),
                    PasswordUpdate::Accepted => Some(true),
                    PasswordUpdate::Pending(_) | PasswordUpdate::Unavailable => None,
                };
                self.link.conn = Some(connection);
                self.link.events = Some(events);
                self.recording_new_session();
                self.state.connection = ConnectionState::Connected;
                self.log(LogLevel::Success, "connected".to_owned());
                // B10.FR.10: another network profile than the registered one boots.
                self.network_connected();
                self.on_connection_established();
                self.on_certificate_connected();
            }
            Err(error) => {
                self.log(
                    LogLevel::Error,
                    format!("connection failed: {}", sanitize(&error.to_string())),
                );
                self.on_certificate_connect_failure(&error);
                self.state.connection = ConnectionState::Disconnected;
                // B10.FR.03: the next network profile after its attempts.
                self.network_attempt_failed();
                self.schedule_reconnect();
            }
        }
    }

    /// The link is up: boots, or resumes with the registration of before the loss (B04).
    fn on_connection_established(&mut self) {
        let rebooting = self
            .reset
            .as_ref()
            .is_some_and(|plan| plan.phase == ResetPhase::Rebooting);
        if self.registration_accepted() && !rebooting {
            self.link.attempts = 0;
            self.resume_after_reconnect();
            return;
        }
        if rebooting && let Some(plan) = &self.reset {
            self.link.retry_reason = Some(plan.reason);
            if plan.kind != ResetKind::ImmediateAndResume {
                // An ordinary reboot is over once its boot goes out; retries keep the reason.
                self.reset = None;
                self.raise_security_event("ResetOrReboot");
                self.log(LogLevel::Info, "reset finished".to_owned());
            }
        }
        let reason = self.link.retry_reason.unwrap_or(BootReason::PowerUp);
        self.send_boot(reason, None);
    }

    /// E17: send the startup, interruption and recovery before TxResumed,
    /// including retries when the connection closed during one of those calls.
    fn flush_power_events(&mut self) {
        if self.power_events_pending() {
            self.flush_security_events();
            self.flush_problems();
        }
    }

    /// B04: statuses (all after a long outage, else the changed ones), the transaction
    /// queue, then the heartbeat.
    fn resume_after_reconnect(&mut self) {
        let since = self.link.offline_since.take().filter(|start| {
            let threshold = chrono::Duration::from_std(self.offline_threshold())
                .unwrap_or(chrono::Duration::MAX);
            self.clock.now_utc() - *start <= threshold
        });
        self.send_all_statuses(since);
        self.flush_power_events();
        self.flush_queue();
        self.flush_problems();
        self.flush_priority_notifications();
        self.flush_settlements();
        self.arm_dynamic_profiles();
        self.flush_security_events();
        self.flush_der_notifications();
        self.flush_event_streams();
        self.iso_flush_needs();
        self.flush_battery_swap();
        self.send_heartbeat(Origin2::Station, None);
        self.arm_heartbeat();
        // A03.FR.02, M06.FR.10: a client certificate that expires soon, stale OCSP answers.
        self.certificates_after_registration();
    }

    pub(super) fn on_connection_event(&mut self, event: ConnectionEvent) {
        match event {
            ConnectionEvent::Frame(record) => {
                if crate::ocpp::frame::is_answer_from_csms(&record) {
                    self.link.answers_ahead += 1;
                }
                self.observe_password_reply(&record);
                self.emit_frame(record);
            }
            ConnectionEvent::Call(call) => {
                self.finish_answers_ahead();
                self.dispatch_incoming(call);
            }
            ConnectionEvent::ProtocolWarning(text) => {
                self.log(LogLevel::Warn, format!("protocol: {}", sanitize(&text)));
            }
            ConnectionEvent::Send { action, .. } => {
                self.log(
                    LogLevel::Warn,
                    format!("unexpected SEND {} from the CSMS", sanitize(&action)),
                );
            }
            ConnectionEvent::CallResultError {
                code, description, ..
            } => {
                self.log(
                    LogLevel::Warn,
                    format!(
                        "CALLRESULTERROR {} from the CSMS: {}",
                        sanitize(code.as_str()),
                        sanitize(&description)
                    ),
                );
            }
            ConnectionEvent::Closed {
                code,
                reason,
                by_us,
            } => {
                self.finish_answered_calls();
                self.log(
                    LogLevel::Warn,
                    describe_close(code, &sanitize(&reason), by_us),
                );
                self.link.events = None;
                self.link_down(&CallError::Closed { code });
                self.network_link_lost();
                self.state.connection = ConnectionState::Disconnected;
                // Every close that reaches this point is unexpected (our own closes drop the
                // link first); a watchdog termination reports `by_us` as well.
                self.schedule_reconnect();
            }
        }
    }

    /// Everything that must stop when the connection is gone, whatever the reason. The
    /// registration stays: it decides whether the next link boots.
    pub(super) fn link_down(&mut self, error: &CallError) {
        if self.link.conn.is_some() && self.link.offline_since.is_none() {
            self.link.offline_since = Some(self.clock.now_utc());
        }
        self.link.generation += 1;
        self.state.basic_auth_updated = None;
        if matches!(self.link.password_update, PasswordUpdate::Pending(_)) {
            self.invalidate_password_update();
        }
        if self.link.conn.take().is_some() {
            self.load.disconnected();
        }
        self.link.boot_in_flight = false;
        self.link.heartbeat_in_flight = false;
        self.link.answers_ahead = 0;
        self.timers.cancel(&TimerKey2::Heartbeat);
        self.timers.cancel(&TimerKey2::BootRetry);
        self.queue_mark_offline();
        let code = match error {
            CallError::Closed { code } => *code,
            _ => None,
        };
        self.fail_pending_calls(|| CallError::Closed { code });
        self.arm_dynamic_profiles();
        self.state.connection = ConnectionState::Disconnected;
    }

    /// Arms the next reconnect attempt, or gives up when the attempts are used up.
    fn schedule_reconnect(&mut self) {
        // A zero-delay timer of a password reconnect that did not fire before the link closed
        // must not outlive the close and reconnect against the policy.
        self.timers.cancel(&TimerKey2::Reconnect);
        if !self.link.wanted {
            return;
        }
        let plan = self
            .link
            .backoff
            .plan(&self.config.reconnect, self.link.attempts, &self.dm);
        match plan {
            ReconnectPlan::Stop { reason } => {
                self.log(LogLevel::Error, format!("reconnect stopped: {reason}"));
                self.state.connection = ConnectionState::Disconnected;
                self.state.reconnect_stopped = Some(reason);
            }
            ReconnectPlan::Retry {
                attempt,
                delay,
                message,
            } => {
                self.link.attempts = attempt;
                self.log(LogLevel::Warn, message);
                self.state.connection = ConnectionState::Backoff { attempt };
                self.timers.set(TimerKey2::Reconnect, delay);
            }
        }
    }

    /// The reconnect delay elapsed.
    pub(super) fn on_reconnect_timer(&mut self) {
        if self.link.conn.is_some() {
            self.reconnect_with_new_password();
            return;
        }
        if !self.link.wanted || self.link.conn.is_some() || self.link.connecting.is_some() {
            return;
        }
        self.start_connect(None);
    }

    // ---- BootNotification ------------------------------------------------------

    /// Sends a `BootNotification` with `reason`; the answer goes to `reply` when given.
    /// Without a reply a boot already in flight is not duplicated.
    pub(super) fn send_boot(&mut self, reason: BootReason, reply: Option<Reply2>) {
        if reply.is_none() && self.link.boot_in_flight {
            return;
        }
        self.timers.cancel(&TimerKey2::BootRetry);
        self.link.boot_in_flight = true;
        self.state.boot_reason = Some(reason);
        let request = BootNotificationRequest {
            charging_station: ChargingStation {
                serial_number: self.config.serial_number.clone(),
                model: self.config.model.clone(),
                modem: None,
                vendor_name: self.config.vendor.clone(),
                firmware_version: self.config.firmware_version.clone(),
                custom_data: None,
            },
            reason,
            custom_data: None,
        };
        let generation = self.link.generation;
        self.call::<BootNotification>(Origin2::Station, &request, move |actor, result| {
            if actor.link.generation == generation {
                actor.link.boot_in_flight = false;
            }
            actor.on_boot_result(result, reason, reply);
        });
    }

    fn on_boot_result(
        &mut self,
        result: Result<BootNotificationResponse, CallError>,
        reason: BootReason,
        reply: Option<Reply2>,
    ) {
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                if self.link.conn.is_some() && self.link.wanted && !self.registration_accepted() {
                    let delay = self.retry_period();
                    self.log(
                        LogLevel::Warn,
                        format!(
                            "BootNotification failed ({error}); retrying in {}s",
                            delay.as_secs()
                        ),
                    );
                    self.link.retry_reason = Some(reason);
                    self.timers.set(TimerKey2::BootRetry, delay);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(Err(call_failure(error)));
                }
                return;
            }
        };

        self.state.registration = Some(response.status);
        match response.status {
            RegistrationStatus::Accepted => self.on_boot_accepted(&response),
            RegistrationStatus::Pending | RegistrationStatus::Rejected => {
                self.timers.cancel(&TimerKey2::Heartbeat);
                self.link.retry_reason = Some(reason);
                let delay = u64::try_from(response.interval)
                    .ok()
                    .filter(|secs| *secs > 0)
                    .map_or_else(|| self.retry_period(), Duration::from_secs)
                    .max(MIN_PERIOD);
                self.log(
                    LogLevel::Warn,
                    format!(
                        "BootNotification was {}; retrying in {}s",
                        response.status.as_str(),
                        delay.as_secs()
                    ),
                );
                if self.link.conn.is_some() && self.link.wanted {
                    self.timers.set(TimerKey2::BootRetry, delay);
                }
            }
        }
        if let Some(reply) = reply {
            let payload = serde_json::to_value(&response).unwrap_or_default();
            let _ = reply.send(Ok(Outcome2::Response { payload }));
        }
    }

    fn on_boot_accepted(&mut self, response: &BootNotificationResponse) {
        self.load.accepted();
        self.network_registered();
        let offset = response.current_time - self.clock.now_utc();
        self.link.attempts = 0;
        self.link.retry_reason = None;
        self.link.offline_since = None;
        self.timers.cancel(&TimerKey2::BootRetry);
        if let Ok(interval) = u32::try_from(response.interval)
            && interval > 0
        {
            // B01.FR.04: the interval of the answer becomes `HeartbeatInterval`.
            self.adopt_heartbeat_interval(interval);
        }
        self.state.heartbeat_interval_secs = self.heartbeat_secs();
        self.log(
            LogLevel::Success,
            format!(
                "BootNotification accepted; heartbeat every {}s; {}",
                self.state.heartbeat_interval_secs,
                describe_offset(offset)
            ),
        );
        // B01.FR.05: the statuses first, then the queued transaction events, then the
        // heartbeat timer.
        self.send_all_statuses(None);
        self.flush_power_events();
        self.finish_reset_resume();
        self.flush_queue();
        self.flush_problems();
        self.flush_priority_notifications();
        self.flush_settlements();
        self.arm_dynamic_profiles();
        // A04.FR.01: the startup or reboot of the station is a critical security event.
        self.flush_security_events();
        self.flush_der_notifications();
        self.flush_event_streams();
        self.iso_flush_needs();
        self.flush_battery_swap();
        self.arm_heartbeat();
        // A03.FR.02, M06.FR.10: a client certificate that expires soon, stale OCSP answers.
        self.certificates_after_registration();
    }

    /// The boot retry delay elapsed.
    pub(super) fn on_boot_retry_timer(&mut self) {
        if self.link.conn.is_some() && !self.registration_accepted() {
            let reason = self.link.retry_reason.unwrap_or(BootReason::PowerUp);
            self.send_boot(reason, None);
        }
    }

    /// Period to wait after a boot problem when the CSMS gave none: `HeartbeatInterval`, at
    /// least a second.
    fn retry_period(&self) -> Duration {
        period_of_secs(self.heartbeat_secs())
    }

    // ---- Heartbeat -------------------------------------------------------------

    /// The effective `HeartbeatInterval`: the device model's, else the configured fallback.
    fn heartbeat_secs(&self) -> u32 {
        match self.heartbeat_interval_secs() {
            0 => self.config.heartbeat_interval_secs,
            secs => secs,
        }
    }

    /// (Re)arms the periodic heartbeat (never below one second).
    fn arm_heartbeat(&mut self) {
        let secs = self.heartbeat_secs();
        self.state.heartbeat_interval_secs = secs;
        self.timers.set(TimerKey2::Heartbeat, period_of_secs(secs));
    }

    /// The heartbeat period elapsed.
    pub(super) fn on_heartbeat_timer(&mut self) {
        if !self.registration_accepted() {
            return;
        }
        self.arm_heartbeat();
        // The connection sends one CALL at a time: another heartbeat would only queue up
        // behind the unanswered one.
        if self.link.heartbeat_in_flight {
            return;
        }
        self.send_heartbeat(Origin2::Station, None);
    }

    /// Sends `Heartbeat`; `reply` is answered with the CSMS's response.
    pub(super) fn send_heartbeat(&mut self, origin: Origin2, reply: Option<Reply2>) {
        let tracked = origin == Origin2::Station && reply.is_none();
        if tracked {
            self.link.heartbeat_in_flight = true;
        }
        self.call::<Heartbeat>(
            origin,
            &HeartbeatRequest { custom_data: None },
            move |actor, result| {
                if tracked {
                    actor.link.heartbeat_in_flight = false;
                }
                match result {
                    Ok(response) => {
                        let now = actor.clock.now_utc();
                        actor.state.last_heartbeat_at = Some(now);
                        actor.log(
                            LogLevel::Success,
                            format!(
                                "Heartbeat accepted, CSMS time: {}; {}",
                                response.current_time,
                                describe_offset(response.current_time - now)
                            ),
                        );
                        if let Some(reply) = reply {
                            let payload = serde_json::to_value(&response).unwrap_or_default();
                            let _ = reply.send(Ok(Outcome2::Response { payload }));
                        }
                    }
                    Err(error) => {
                        if let Some(reply) = reply {
                            let _ = reply.send(Err(call_failure(error)));
                        }
                    }
                }
            },
        );
    }

    /// Registration gate for an incoming CALL: hands the reply back when the call may be
    /// dispatched, or answers it and returns `None`. While the CSMS has rejected the boot it
    /// may not send anything (B03.FR.08).
    pub(super) fn gate_incoming(
        &mut self,
        action: &str,
        reply: ReplyHandle,
    ) -> Option<ReplyHandle> {
        if self.state.registration != Some(RegistrationStatus::Rejected) {
            return Some(reply);
        }
        self.log(
            LogLevel::Warn,
            format!("{action} refused: the registration was rejected"),
        );
        let _ = reply.reject(
            ErrorCode::SecurityError,
            "the BootNotification was rejected",
        );
        None
    }

    // ---- draining ----------------------------------------------------------------

    /// Publishes the events the connection task buffered before the link is dropped (see
    /// [`drain_buffered`]).
    fn drain_buffered_events(&mut self, events: Option<&mut mpsc::Receiver<ConnectionEvent>>) {
        drain_buffered(events, |drained| match drained {
            Drained::Frame(record) => self.emit_frame(record),
            Drained::Warning(text) => {
                self.log(LogLevel::Warn, format!("protocol: {}", sanitize(&text)));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::broadcast;

    use super::*;
    use crate::link_driver::DRAIN_LIMIT;
    use crate::station::Event;

    /// Exercise the credential selection and the generation check without a socket.
    fn finish_login(actor: &mut Station2Actor, profile: Option<u8>) {
        let mut config = actor.config.clone();
        let (user, password) = actor.network_prepare_connect(&mut config).unwrap();
        actor.apply_basic_credentials(&mut config, &user, &password);
        actor.state.security_profile = actor.effective_security_profile();
        actor.link.generation += 1;
        let (mut link, _calls) = Connection::test_reply_channel_with(actor.link.schemas.clone());
        link.basic_auth_profile = profile;
        actor.on_connect_result(actor.link.generation, Ok((link, mpsc::channel(8).1)));
        actor.publish();
    }

    fn bootstrap_station() -> Station2Actor {
        let mut config =
            StationConfig::new(format!("ws://CP:{}@127.0.0.1:1/ocpp", uuid::Uuid::new_v4()))
                .with_charge_point_id("CP")
                .without_persistence();
        config.protocol = Protocol::V201;
        config.bootstrap_basic_auth = true;
        let mut actor = Station2Actor::new(
            config,
            Arc::new(crate::clock::SystemClock),
            mpsc::channel(1).1,
            broadcast::channel(32).0,
            None,
        )
        .0;
        finish_login(&mut actor, Some(1));
        assert_eq!(actor.state.basic_auth_updated, Some(false));
        actor.state.registration = Some(RegistrationStatus::Accepted);
        actor.state.basic_auth_boot.0 = Some(Arc::from("first-boot"));
        actor
    }

    fn change_password(actor: &mut Station2Actor, passwords: &[&str]) -> FrameRecord {
        let items: Vec<_> = passwords
            .iter()
            .map(|value| {
                serde_json::json!({
                    "component":{"name":"SecurityCtrlr"},
                    "variable":{"name":"BasicAuthPassword"},
                    "attributeValue":value,
                })
            })
            .collect();
        let (sink, mut replies) = mpsc::unbounded_channel();
        actor.dispatch_incoming(crate::ws::IncomingCall {
            id: "update".to_owned(),
            action: "SetVariables".to_owned(),
            payload: serde_json::json!({"setVariableData": items}),
            reply: ReplyHandle::new("update", sink),
        });
        FrameRecord {
            ts: Utc::now(),
            direction: Direction::Out,
            msg_id: Some("update".to_owned()),
            action: Some("SetVariables".to_owned()),
            frame: replies.try_recv().unwrap().to_value(),
        }
    }

    #[tokio::test]
    async fn basic_auth_update_requires_the_matching_reply_and_a_fresh_login() {
        let mut actor = bootstrap_station();
        let old = actor.basic_auth_password().unwrap().to_owned();
        let new = uuid::Uuid::new_v4().to_string();
        let reply = change_password(&mut actor, &[&new]);
        assert!(actor.timers.is_armed(&TimerKey2::Reconnect));
        assert_eq!(actor.state.basic_auth_updated, None);
        let mut other = reply.clone();
        other.msg_id = Some("unrelated".to_owned());
        actor.on_connection_event(ConnectionEvent::Frame(other));
        assert!(matches!(
            actor.link.password_update,
            PasswordUpdate::Pending(_)
        ));
        actor.on_connection_event(ConnectionEvent::Frame(reply));
        assert_eq!(actor.state.basic_auth_updated, None);
        let stale = actor.link.generation;
        actor.link_down(&CallError::Closed { code: None });
        actor.publish();
        actor.on_connect_result(
            stale,
            Ok((Connection::test_reply_channel().0, mpsc::channel(1).1)),
        );
        assert!(actor.link.conn.is_none());
        finish_login(&mut actor, Some(1));
        assert_eq!(actor.state.basic_auth_updated, Some(true));
        assert!(actor.state.basic_auth_boot.0.is_none());
        assert!(actor.basic_auth_password().is_some_and(|p| p == new));
        let view = serde_json::to_string(&actor.state).unwrap();
        assert!(!view.contains(&old) && !view.contains(&new));

        let overwritten = change_password(&mut actor, &[&old]);
        actor.on_connection_event(ConnectionEvent::Frame(overwritten));
        actor.link_down(&CallError::Closed { code: None });
        finish_login(&mut actor, Some(1));
        assert_eq!(actor.state.basic_auth_updated, None);
    }

    #[tokio::test]
    async fn basic_auth_update_excludes_unchanged_batched_and_unanswered_writes() {
        let new = uuid::Uuid::new_v4().to_string();
        for case in ["unchanged", "batch", "unanswered", "unauthenticated"] {
            let mut actor = bootstrap_station();
            let old = actor.basic_auth_password().unwrap().to_owned();
            let reply = match case {
                "unchanged" => change_password(&mut actor, &[&old]),
                "batch" => change_password(&mut actor, &[&old, &new]),
                _ => change_password(&mut actor, &[&new]),
            };
            if case != "unanswered" {
                actor.on_connection_event(ConnectionEvent::Frame(reply));
            }
            actor.link_down(&CallError::Closed { code: None });
            finish_login(&mut actor, (case != "unauthenticated").then_some(1));
            assert_eq!(actor.state.basic_auth_updated, None, "{case}");
        }
    }

    #[tokio::test]
    async fn basic_auth_update_excludes_overrides_and_local_edits() {
        use crate::station2::network::{NetworkPersist, NetworkSlot};
        let new = uuid::Uuid::new_v4().to_string();
        for case in ["url", "slot", "local"] {
            let mut actor = bootstrap_station();
            let reply = change_password(&mut actor, &[&new]);
            actor.on_connection_event(ConnectionEvent::Frame(reply));
            actor.link_down(&CallError::Closed { code: None });
            let other = uuid::Uuid::new_v4().to_string();
            match case {
                "url" => {
                    actor.config.url =
                        with_basic_credentials(&actor.config.url, "CP", &other).unwrap();
                }
                "slot" => {
                    let slot = NetworkSlot {
                        url: actor.config.url.clone(),
                        security_profile: 1,
                        ..NetworkSlot::default()
                    };
                    actor.network_restore(NetworkPersist {
                        slots: [(0, slot)].into(),
                        ..NetworkPersist::default()
                    });
                }
                _ => {
                    let name = |name| serde_json::json!({"name": name});
                    actor.cmd_set_variable(
                        serde_json::from_value(name("SecurityCtrlr")).unwrap(),
                        serde_json::from_value(name("BasicAuthPassword")).unwrap(),
                        other,
                        tokio::sync::oneshot::channel().0,
                    );
                }
            }
            finish_login(&mut actor, Some(1));
            assert_eq!(actor.state.basic_auth_updated, None, "{case}");
        }
    }

    /// An actor whose link holds `frames` buffered inbound frames (and a warning among them);
    /// `observed` sees what the actor publishes.
    fn actor_with_buffered_events(
        frames: usize,
    ) -> (Station2Actor, broadcast::Receiver<Event>, Vec<String>) {
        let (_, commands) = mpsc::channel(1);
        let (events, observed) = broadcast::channel(1024);
        let mut actor = Station2Actor::new(
            StationConfig::new("ws://127.0.0.1:1/ocpp").without_persistence(),
            Arc::new(crate::clock::SystemClock),
            commands,
            events,
            None,
        )
        .0;
        let (connection, _reply) = Connection::test_reply_channel();
        let (sender, receiver) = mpsc::channel(frames + 2);
        let mut ids = Vec::new();
        for number in 0..frames {
            let id = format!("buffered-{number}");
            sender
                .try_send(ConnectionEvent::Frame(FrameRecord {
                    ts: chrono::Utc::now(),
                    direction: Direction::In,
                    msg_id: None,
                    action: Some("Heartbeat".to_owned()),
                    frame: serde_json::json!([3, id, {}]),
                }))
                .expect("room in the channel");
            ids.push(id);
            if number == 0 {
                sender
                    .try_send(ConnectionEvent::ProtocolWarning("odd frame".to_owned()))
                    .expect("room in the channel");
            }
        }
        actor.link.conn = Some(connection);
        actor.link.events = Some(receiver);
        (actor, observed, ids)
    }

    fn observed_frame_ids(observed: &mut broadcast::Receiver<Event>) -> Vec<String> {
        let mut ids = Vec::new();
        while let Ok(event) = observed.try_recv() {
            if let Event::Frame(record) = event
                && let Some(id) = record.frame.get(1).and_then(serde_json::Value::as_str)
            {
                ids.push(id.to_owned());
            }
        }
        ids
    }

    #[tokio::test]
    async fn a_manual_disconnect_ends_a_reboot_in_progress() {
        use crate::station2::reset::ResetPlan;

        let (mut actor, _observed, _ids) = actor_with_buffered_events(0);
        actor.reset = Some(ResetPlan {
            kind: ResetKind::Immediate,
            phase: ResetPhase::Rebooting,
            reason: BootReason::RemoteReset,
            charging_before_reset: std::collections::BTreeMap::new(),
        });
        let (reply, _answer) = tokio::sync::oneshot::channel();
        actor.cmd_disconnect(reply);
        assert!(actor.reset.is_none(), "the next connect is a power-up");
    }

    #[tokio::test]
    async fn a_close_cancels_a_password_reconnect_that_has_not_fired() {
        let (mut actor, _observed, _ids) = actor_with_buffered_events(0);
        actor.config.reconnect.enabled = false;
        actor.link.wanted = true;
        actor.schedule_password_reconnect();
        assert!(actor.timers.is_armed(&TimerKey2::Reconnect));
        actor.on_connection_event(ConnectionEvent::Closed {
            code: None,
            reason: String::new(),
            by_us: false,
        });
        assert!(
            !actor.timers.is_armed(&TimerKey2::Reconnect),
            "the policy forbids a reconnect, so no timer may survive the close"
        );
        assert!(actor.link.connecting.is_none());
    }

    /// An inbound CALL the connection delivered before a command is handled before that
    /// command, whatever else is ready: a scenario that saw the CALL and then clears its
    /// scripted replies must find the reply used.
    #[tokio::test]
    async fn an_inbound_call_already_received_is_handled_before_the_next_command() {
        use crate::ocpp::ErrorCode;
        use crate::ocpp::responder::ReplyHandle;
        use crate::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
        use crate::station2::command::Command2;
        use crate::station2::handle::Envelope2;
        use crate::ws::IncomingCall;

        // The actor loop used to pick among ready sources at random: 32 rounds catch that.
        for round in 0..32 {
            let (commands_tx, commands) = mpsc::channel(4);
            let (events, _observed) = broadcast::channel(1024);
            let mut actor = Station2Actor::new(
                StationConfig::new("ws://127.0.0.1:1/ocpp").without_persistence(),
                Arc::new(crate::clock::SystemClock),
                commands,
                events,
                None,
            )
            .0;
            let (connection, _queued) = Connection::test_reply_channel();
            let (link_tx, link_rx) = mpsc::channel(4);
            actor.link.conn = Some(connection);
            actor.link.events = Some(link_rx);
            actor
                .scripted_replies
                .arm(ScriptedReply {
                    tag: 1,
                    action: "UnlockConnector".to_owned(),
                    answer: ScriptedAnswer::Error {
                        code: ErrorCode::NotSupported,
                        description: "no lock".to_owned(),
                        details: serde_json::json!({}),
                    },
                    remaining: 1,
                    delay_ms: 0,
                })
                .expect("armed");
            let (sink, mut answers) = mpsc::unbounded_channel();
            link_tx
                .try_send(ConnectionEvent::Call(IncomingCall {
                    id: "in-1".to_owned(),
                    action: "UnlockConnector".to_owned(),
                    payload: serde_json::json!({"evseId": 1, "connectorId": 1}),
                    reply: ReplyHandle::new("in-1", sink),
                }))
                .expect("room in the channel");
            let (reply, outcome) = tokio::sync::oneshot::channel();
            commands_tx
                .try_send(Envelope2 {
                    command: Command2::ClearScriptedReplies,
                    reply,
                    ticket: None,
                })
                .expect("room in the channel");

            let running = tokio::spawn(actor.run());
            let outcome = tokio::time::timeout(Duration::from_secs(10), outcome)
                .await
                .expect("the clear is answered")
                .expect("the actor answers")
                .expect("the clear succeeds");
            running.abort();
            let Outcome2::Response { payload } = outcome else {
                panic!("round {round}: unexpected outcome {outcome:?}");
            };
            assert_eq!(
                payload["unused"],
                serde_json::json!([]),
                "round {round}: the CALL received first must use the scripted reply"
            );
            assert!(
                answers.try_recv().is_ok(),
                "round {round}: the CALL is answered"
            );
            drop(link_tx);
        }
    }

    #[tokio::test]
    async fn disconnect_publishes_frames_already_received() {
        let (mut actor, mut observed, ids) = actor_with_buffered_events(5);
        actor.disconnect();
        assert_eq!(observed_frame_ids(&mut observed), ids);
    }

    #[tokio::test]
    async fn reset_reconnect_publishes_frames_already_received() {
        let (mut actor, mut observed, ids) = actor_with_buffered_events(5);
        actor.reconnect_for_reset();
        assert_eq!(observed_frame_ids(&mut observed), ids);
    }

    #[tokio::test]
    async fn draining_on_disconnect_stops_at_its_bound() {
        let (mut actor, mut observed, ids) = actor_with_buffered_events(DRAIN_LIMIT + 10);
        actor.disconnect();
        let seen = observed_frame_ids(&mut observed);
        // The warning in the buffer uses one of the steps.
        assert_eq!(seen.len(), DRAIN_LIMIT - 1);
        assert_eq!(seen, ids[..seen.len()]);
    }

    #[test]
    fn device_model_password_goes_into_the_userinfo_byte_for_byte() {
        let password = "p@ss:wörd%41 /?#";
        let url = with_basic_credentials("ws://host:9000/ocpp", "CP 1", password)
            .expect("a URL without a password takes one");
        let parsed = url::Url::parse(&url).unwrap();
        let decode = |text: &str| {
            percent_encoding::percent_decode_str(text)
                .decode_utf8()
                .unwrap()
                .into_owned()
        };
        assert_eq!(decode(parsed.username()), "CP 1");
        assert_eq!(decode(parsed.password().unwrap()), password);
        assert_eq!(parsed.host_str(), Some("host"));
    }

    #[test]
    fn a_password_in_the_url_wins() {
        assert_eq!(
            with_basic_credentials("ws://CP:fromurl@host/ocpp", "CP", "fromdm"),
            None
        );
        assert_eq!(with_basic_credentials("not a url", "CP", "pw"), None);
    }

    #[test]
    fn the_security_profile_follows_scheme_password_and_certificate() {
        let config = |url: &str| StationConfig::new(url).without_persistence();
        assert_eq!(security_profile_of(&config("ws://h/ocpp"), false), 0);
        assert_eq!(security_profile_of(&config("wss://h/ocpp"), false), 0);
        assert_eq!(security_profile_of(&config("ws://h/ocpp"), true), 1);
        assert_eq!(security_profile_of(&config("ws://u:p@h/ocpp"), false), 1);
        assert_eq!(security_profile_of(&config("wss://h/ocpp"), true), 2);
        let mut with_cert = config("wss://h/ocpp");
        with_cert.tls.cert_file = Some("client.pem".into());
        assert_eq!(security_profile_of(&with_cert, false), 3);
        // A client certificate means nothing on a plain connection.
        let mut plain = config("ws://h/ocpp");
        plain.tls.cert_file = Some("client.pem".into());
        assert_eq!(security_profile_of(&plain, false), 0);
    }

    #[test]
    fn network_text_is_made_printable() {
        assert_eq!(sanitize("a\nb\u{1b}[31mc"), "a b [31mc");
    }
}
