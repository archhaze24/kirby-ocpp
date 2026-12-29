//! The OCPP 2.0.1 station actor: the single task that owns all station state.
//!
//! The rules of the 1.6 actor apply: state is mutated only here, never behind a lock; the
//! loop waits on the command queue, the connection's events, outbound CALL futures, the
//! internal channel and the timers; the snapshot is published once per loop iteration, and
//! only if it changed. Each concern keeps its state in a sub-struct of [`Station2Actor`]
//! that is defined in the module that implements the concern.
//!
//! Nothing in the loop blocks on the network or the disk: connecting runs as a spawned task,
//! CALL futures only poll reply channels, and the only awaited work is the graceful shutdown.

mod power;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, watch};

use super::authorization::AuthState;
use super::calls::Calls2;
use super::command::{Command2, Outcome2};
use super::device_model::DeviceModel;
use super::evse::Evse;
use super::handle::Envelope2;
use super::link::{Link2, sanitize};
use super::persistence::Persistence2;
use super::reset::ResetPlan;
use super::snapshot::{Snapshot2, wire_protocol};
use super::transactions::TxEngine;
use super::tx_queue::TxQueue;
use super::types::Reply2;
use crate::clock::Clock;
use crate::config::StationConfig;
use crate::error::CallError;
use crate::ocpp::Protocol;
use crate::platform::time;
use crate::recording::RecordSink;
use crate::station::scripted_reply::ReplyList;
use crate::station::{Direction, Event, FrameRecord, LogLevel, LogRecord};
use crate::store::StoreError;
use crate::ticket::{Deferrals, SlotReady};
use crate::timers::TimerWheel;
use crate::ws::{ConnectError, Connection, ConnectionEvent, ConnectionState};

/// How long a graceful shutdown waits for the WebSocket close handshake.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Names of the timers the actor uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TimerKey2 {
    /// Periodic `Heartbeat`.
    Heartbeat,
    /// Next reconnect attempt after a lost connection.
    Reconnect,
    /// Next `BootNotification` after `Pending`, `Rejected` or a failed attempt.
    BootRetry,
    /// Debounced write of the state file.
    PersistFlush,
    /// Periodic sample of an EVSE with a running transaction.
    MeterPeriodic(u32),
    /// Clock-aligned samples.
    MeterAligned,
    /// Settle EV energy even when meter sampling is disabled.
    EvMeter,
    /// The next `TxEndedInterval` sample of an EVSE with a running transaction.
    TxEndedSample(u32),
    /// The next clock-aligned `TxEndedInterval` sample of such an EVSE.
    TxEndedAligned(u32),
    /// A queued transaction event is tried again.
    TxRetry,
    /// Check the energy and time limits of an ongoing transaction.
    TxLimit(u32),
    RunningCost(u32),
    DefaultTariffActivation,
    /// The EV did not connect in time after a remote start.
    EvConnectTimeout(u32),
    /// A reset waits for the moment to reboot.
    ResetDelay,
    /// The next `NotifyReport` chunk is due.
    ReportChunk,
    /// The earliest reservation expires.
    ReservationExpiry,
    /// The next `ReportChargingProfiles` is due.
    ProfileReport,
    /// The next Dynamic profile pull or smart charging validity boundary.
    DynamicProfiles,
    /// The `SignCertificate` back-off of one certificate kind expired (A02.FR.17).
    CertSigning(super::certificates::CertificateRequestKind),
    /// The daily check of the client certificate expiry (A03.FR.02).
    CertExpiry,
    /// The next refresh of the cached OCSP answers of the V2G chain (M06.FR.10).
    OcspRefresh,
    /// OCPP 2.1 DER control: the next start or end of a scheduled control.
    DerSchedule,
    /// OCPP 2.1 DER control: the queued `ReportDERControl` messages are due.
    DerReport,
    /// OCPP 2.1 periodic event streams: the monitor of a stream takes a value.
    EventStreamSample(u32),
    /// OCPP 2.1 periodic event streams: `interval` passed, the stream is flushed.
    EventStreamFlush(u32),
    /// A web payment hold or a web payment URL request expires.
    Payment,
    /// OCPP 2.1 V2X: a profile of a transaction may change its operation mode (K01.FR.110).
    V2xMode,
    /// OCPP 2.1 battery swap: `Timeout[In]` or `Timeout[Out]` of the swap in progress ends.
    BatterySwap,
    /// The master pass selection expired.
    MasterPass,
}

/// Completions and log messages delivered to the actor loop.
pub(crate) enum Internal2 {
    /// A connection attempt finished.
    Connected {
        generation: u64,
        result: Result<(Connection, mpsc::Receiver<ConnectionEvent>), ConnectError>,
    },
    /// A CALL finished.
    CallDone {
        token: u64,
        generation: u64,
        result: Result<Value, CallError>,
    },
    /// A state file write finished.
    Saved(Result<(), StoreError>),
    /// A log line from asynchronous work.
    #[allow(dead_code, reason = "handled by the loop; no task sends it yet")]
    Log(LogLevel, String),
}

/// What woke the loop.
enum Wake {
    Command(Option<Envelope2>),
    Link(ConnectionEvent),
    Slot(SlotReady),
    Internal(Internal2),
    Timer(TimerKey2),
}

pub(crate) struct Station2Actor {
    pub(super) load: Arc<crate::stats::LoadStats>,
    pub(super) config: StationConfig,
    pub(super) clock: Arc<dyn Clock>,
    commands: mpsc::Receiver<Envelope2>,
    snapshot_tx: watch::Sender<Snapshot2>,
    events: broadcast::Sender<Event>,
    /// The live model; published as the snapshot.
    pub(super) state: Snapshot2,
    pub(super) timers: TimerWheel<TimerKey2>,
    pub(super) internal_tx: mpsc::UnboundedSender<Internal2>,
    internal_rx: mpsc::UnboundedReceiver<Internal2>,
    pub(super) link: Link2,
    pub(super) calls: Calls2,
    /// Ticketed commands waiting for their slot on the connection (see `crate::ticket`).
    pub(super) deferrals: Deferrals<Command2, Reply2>,
    pub(super) dm: DeviceModel,
    pub(super) evses: Vec<Evse>,
    pub(super) tx: TxEngine,
    pub(super) queue: TxQueue,
    pub(super) auth: AuthState,
    /// The Local Authorization List.
    pub(super) local_list: super::local_list::LocalListPersist,
    /// The reservations.
    pub(super) reservations: super::reservation::ReservationState,
    pub(super) tariffs: super::tariff::TariffState,
    pub(super) problems: VecDeque<crate::ocpp::v2::messages::NotifyEventRequest>,
    pub(super) meter_signers: super::signed_meter::MeterSigners,
    /// The charging profiles.
    pub(super) charging: super::smart_charging::SmartCharging,
    /// Installed certificates, keys and the certificate requests in progress (blocks A, M).
    pub(super) certs: super::certificates::CertState,
    /// OCPP 2.1 DER controls.
    pub(super) der: super::der::DerState,
    /// OCPP 2.1 periodic event streams (in memory only).
    pub(super) streams: super::event_streams::EventStreams,
    /// OCPP 2.1 payment sessions, web payments and settlements to send.
    pub(super) payment: super::payment::PaymentState,
    /// Network connection profiles and the priority fallback (B09, B10).
    pub(super) network: super::network::NetworkState,
    /// ISO 15118: the `allowedEnergyTransfer` lists of recent `Authorize` answers.
    pub(super) iso: super::iso15118::IsoState,
    /// OCPP 2.1 battery swap: the batteries in the slots and the swap in progress.
    pub(super) swap: super::battery_swap::SwapState,
    pub(super) reset: Option<ResetPlan>,
    pub(super) evse_resets: BTreeMap<u32, crate::ocpp::v2::messages::ResetKind>,
    pub(super) persistence: Persistence2,
    /// Answers armed by scenario `reply` steps (runtime only, see `scripted`).
    pub(super) scripted_replies: ReplyList,
    /// The session recording, when `--record` is on, and the connection count it stamps.
    recording: Option<(RecordSink, u64)>,
    /// Messages from building the actor, logged when the loop starts.
    startup_logs: Vec<(LogLevel, String)>,
}

impl Station2Actor {
    /// The OCPP 2.x version of this station (2.0.1 or 2.1).
    pub(super) fn protocol(&self) -> Protocol {
        wire_protocol(&self.config)
    }

    /// Builds the actor with its initial state.
    pub(crate) fn new(
        mut config: StationConfig,
        clock: Arc<dyn Clock>,
        commands: mpsc::Receiver<Envelope2>,
        events: broadcast::Sender<Event>,
        recording: Option<RecordSink>,
    ) -> (Self, watch::Receiver<Snapshot2>) {
        let mut startup_logs = Vec::new();
        if config.bootstrap_basic_auth
            && let Err(error) = config.validate_basic_auth_bootstrap()
        {
            // Library callers can skip validation. Never open a store or connect in that case.
            config.persist = false;
            config.show_secrets = false;
            config.url.clear();
            startup_logs.push((LogLevel::Error, error.to_string()));
        }
        let persistence = Persistence2::open(&config, &mut startup_logs);
        let (mut actor, snapshots) = Self::from_state(
            config,
            clock,
            commands,
            events,
            recording.map(|sink| (sink, 0)),
            persistence,
            &[],
        );
        // A simulated power cycle calls from_state directly and keeps the current password.
        if actor.config.bootstrap_basic_auth && !actor.config.url.is_empty() {
            actor.network_bootstrap_basic_auth();
            actor.note_basic_auth_bootstrap();
        }
        actor.startup_logs = startup_logs;
        (actor, snapshots)
    }

    fn from_state(
        config: StationConfig,
        clock: Arc<dyn Clock>,
        commands: mpsc::Receiver<Envelope2>,
        events: broadcast::Sender<Event>,
        recording: Option<(RecordSink, u64)>,
        persistence: Persistence2,
        previous_evses: &[Evse],
    ) -> (Self, watch::Receiver<Snapshot2>) {
        let load = Arc::new(crate::stats::LoadStats::new());
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let state = Snapshot2::initial(&config);
        let (snapshot_tx, snapshot_rx) = watch::channel(state.clone());
        let link = Link2::new(wire_protocol(&config));
        let mut actor = Self {
            load,
            dm: DeviceModel::new(&config),
            problems: VecDeque::new(),
            meter_signers: super::signed_meter::MeterSigners::new(wire_protocol(&config)),
            config,
            clock,
            commands,
            snapshot_tx,
            events,
            state,
            timers: TimerWheel::new(),
            internal_tx,
            internal_rx,
            link,
            calls: Calls2::default(),
            deferrals: Deferrals::default(),
            evses: Vec::new(),
            tx: TxEngine::default(),
            queue: TxQueue::default(),
            auth: AuthState::default(),
            local_list: super::local_list::LocalListPersist::default(),
            reservations: super::reservation::ReservationState::default(),
            tariffs: super::tariff::TariffState::default(),
            charging: super::smart_charging::SmartCharging::default(),
            certs: super::certificates::CertState::default(),
            der: super::der::DerState::default(),
            streams: super::event_streams::EventStreams::default(),
            payment: super::payment::PaymentState::default(),
            network: super::network::NetworkState::default(),
            iso: super::iso15118::IsoState::default(),
            swap: super::battery_swap::SwapState::default(),
            reset: None,
            evse_resets: BTreeMap::new(),
            persistence,
            scripted_replies: ReplyList::default(),
            recording,
            startup_logs: Vec::new(),
        };
        // The first snapshot is already the restored one.
        actor.init_evses();
        actor.restore_sensors(previous_evses);
        actor.restore_persisted();
        actor.init_certificates();
        actor.state.heartbeat_interval_secs = actor.heartbeat_interval_secs();
        actor.state.security_profile = actor.effective_security_profile();
        actor.dm.security_profile = actor.state.security_profile;
        actor.refresh_variables();
        // A04.FR.01: the start of the station is its boot; reported once the CSMS accepts it.
        actor.raise_security_event("StartupOfTheDevice");
        let _ = actor.snapshot_tx.send_replace(actor.state.clone());
        (actor, snapshot_rx)
    }

    /// The event loop. Ends on `Shutdown` or when every handle has been dropped.
    pub(crate) async fn run(mut self) {
        self.log(
            LogLevel::Info,
            format!(
                "station {} started ({} EVSE(s))",
                sanitize(&self.config.charge_point_id),
                self.state.evses.len()
            ),
        );
        for (level, text) in std::mem::take(&mut self.startup_logs) {
            self.log(level, text);
        }
        self.publish();

        self.settle_meters();
        loop {
            // Connection events first: a CALL the CSMS sent before the answer to one of ours,
            // or before a command that reacts to that answer, is handled before them (wire
            // order). The connection task parses and validates every frame, so it cannot
            // outpace the loop and starve the other sources.
            let wake = tokio::select! {
                biased;
                event = next_link_event(&mut self.link.events) => Wake::Link(event),
                ready = self.deferrals.next() => Wake::Slot(ready),
                envelope = self.commands.recv() => Wake::Command(envelope),
                Some(internal) = self.internal_rx.recv() => Wake::Internal(internal),
                Some(result) = self.calls.results.next() => Wake::Internal(result),
                key = self.timers.next() => Wake::Timer(key),
            };
            // Before anything changes the state: energy of the time that just passed.
            // The limit timer settles the meters itself so it can detect a cap crossing.
            if !matches!(wake, Wake::Timer(TimerKey2::TxLimit(_))) {
                self.settle_meters();
            }
            match wake {
                Wake::Command(Some(envelope))
                    if envelope.command == Command2::PowerOff
                        && self.protocol() == Protocol::V21 =>
                {
                    if !self.start_power_command(&envelope) {
                        continue;
                    }
                    let interrupted = self.clock.now_utc();
                    let Some(reply) = self.wait_for_power_on(envelope.reply).await else {
                        break;
                    };
                    self = self.power_on(reply, interrupted);
                }
                Wake::Command(Some(Envelope2 {
                    command: Command2::Shutdown,
                    reply,
                    ..
                })) => {
                    self.shutdown().await;
                    // The requester may have gone away; nothing to do about that.
                    let _ = reply.send(Ok(Outcome2::Done));
                    break;
                }
                Wake::Command(Some(Envelope2 {
                    command,
                    reply,
                    ticket,
                })) => self.dispatch(command, reply, ticket),
                Wake::Command(None) => {
                    self.shutdown().await;
                    break;
                }
                Wake::Link(event) => self.on_connection_event(event),
                Wake::Slot(ready) => self.on_slot_ready(ready),
                Wake::Internal(internal) => self.on_internal(internal),
                Wake::Timer(key) => self.on_timer(key),
            }
            // Deferred commands whose link went away run now, as commands given offline.
            self.redispatch_stale();
            // A handler may have changed the state without settling afterwards: record it
            // now, so the next span is integrated with the new state and not with the stale
            // one.
            self.settle_meters();
            self.publish();
        }
        self.log(LogLevel::Info, "station stopped".to_owned());
        self.publish();
    }

    fn on_internal(&mut self, internal: Internal2) {
        match internal {
            Internal2::Connected { generation, result } => {
                self.on_connect_result(generation, result);
            }
            Internal2::CallDone {
                token,
                generation,
                result,
            } => self.on_call_done(token, generation, result),
            Internal2::Saved(result) => self.on_saved(result),
            Internal2::Log(level, text) => self.log(level, text),
        }
    }

    /// Graceful stop: tear the link down (closing the WebSocket and waiting briefly for the
    /// handshake), fail what is in flight, write the state file.
    async fn shutdown(&mut self) {
        let interruption = self.state.powered_off.then(|| self.clock.now_utc());
        self.log(LogLevel::Info, "station shutting down".to_owned());
        self.link.wanted = false;
        self.link.cancel_negotiation();
        self.timers.cancel_all();
        self.fail_pending_calls(|| CallError::Closed { code: None });
        if let Some(handle) = self.link.connecting.take() {
            handle.abort();
        }
        self.link.generation += 1;
        let connection = self.link.conn.take();
        let events = self.link.events.take();
        if let Some(connection) = connection {
            connection.close();
            if let Some(mut events) = events {
                let mut frames = Vec::new();
                let _ = time::timeout(CLOSE_GRACE, async {
                    while let Some(event) = events.recv().await {
                        match event {
                            ConnectionEvent::Frame(record) => frames.push(record),
                            ConnectionEvent::Closed { .. } => break,
                            _ => {}
                        }
                    }
                })
                .await;
                for record in frames {
                    self.emit_frame(record);
                }
            }
        }
        self.state.connection = ConnectionState::Disconnected;
        self.publish();
        self.finish_persistence(interruption).await;
    }

    /// Publishes the live model as the snapshot if it changed.
    pub(super) fn publish(&mut self) {
        self.refresh_variables();
        self.state.basic_auth = self.link.conn.as_ref().is_some_and(|connection| {
            connection.basic_auth_profile == Some(self.state.security_profile)
                && connection.is_open()
        });
        if !self.state.basic_auth {
            self.state.basic_auth_boot.0 = None;
            self.state.basic_auth_updated = None;
        }
        let state = &self.state;
        let changed = self.snapshot_tx.send_if_modified(|published| {
            if published == state {
                false
            } else {
                published.clone_from(state);
                true
            }
        });
        if changed {
            // `Err` only means nobody is subscribed.
            let _ = self.events.send(Event::StateChanged);
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Publishes a frame; the session recording (when on) gets it first, redacted and never
    /// through the lossy event channel.
    pub(super) fn emit_frame(&mut self, record: FrameRecord) {
        if record.direction == Direction::Out
            && record.action.as_deref() == Some("BootNotification")
            && record.frame.get(0).and_then(Value::as_u64) == Some(2)
        {
            self.state.basic_auth_boot.0 = record.msg_id.as_deref().map(Arc::from);
        }
        let failure = self.recording.as_ref().and_then(|(sink, session)| {
            sink.frame(*session, &record);
            sink.take_failure()
        });
        self.emit(Event::Frame(record));
        self.log_recording_failure(failure);
    }

    /// Counts a new connection for the recording.
    pub(super) fn recording_new_session(&mut self) {
        if let Some((_, session)) = &mut self.recording {
            *session += 1;
        }
    }

    /// Records a command given to the station (secrets redacted by the recorder).
    pub(super) fn record_command(&mut self, command: &Command2) {
        let failure = self.recording.as_ref().and_then(|(sink, session)| {
            if let Ok(value) = serde_json::to_value(command) {
                sink.command(*session, &value);
            }
            sink.take_failure()
        });
        self.log_recording_failure(failure);
    }

    fn log_recording_failure(&self, failure: Option<String>) {
        if let Some(reason) = failure {
            self.log(
                LogLevel::Error,
                format!("recording stopped, the file is incomplete: {reason}"),
            );
        }
    }

    /// Emits a log line as an [`Event::Log`].
    pub(super) fn log(&self, level: LogLevel, text: String) {
        match level {
            LogLevel::Error => tracing::error!("{text}"),
            LogLevel::Warn => tracing::warn!("{text}"),
            LogLevel::Info | LogLevel::Success => tracing::debug!("{text}"),
        }
        self.emit(Event::Log(LogRecord {
            ts: self.clock.now_utc(),
            level,
            text,
        }));
    }

    /// `true` once the CSMS accepted a `BootNotification` (and no disconnect or reset cleared
    /// the registration since).
    pub(super) fn registration_accepted(&self) -> bool {
        self.state.booted()
    }
}

/// Next event of the current connection; pending while there is none. A connection task
/// that vanished without a `Closed` event counts as closed.
async fn next_link_event(events: &mut Option<mpsc::Receiver<ConnectionEvent>>) -> ConnectionEvent {
    match events {
        Some(receiver) => receiver
            .recv()
            .await
            .unwrap_or_else(|| ConnectionEvent::Closed {
                code: None,
                reason: "connection task ended".to_owned(),
                by_us: false,
            }),
        None => std::future::pending().await,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn actor(config: StationConfig) -> Station2Actor {
        let (_, commands) = mpsc::channel(1);
        let (events, _) = broadcast::channel(16);
        Station2Actor::new(config, Arc::new(crate::SystemClock), commands, events, None).0
    }

    #[tokio::test]
    async fn bootstrap_basic_auth_uses_the_current_password_after_power_loss() {
        let dir = tempfile::tempdir().unwrap();
        let first = uuid::Uuid::new_v4().simple().to_string();
        let next = uuid::Uuid::new_v4().simple().to_string();
        let mut config = StationConfig::new(format!("ws://CP%2D001:{first}%40@127.0.0.1/ocpp"))
            .without_persistence()
            .with_state_dir(dir.path());
        config.protocol = Protocol::V21;
        config.bootstrap_basic_auth = true;
        let mut station = actor(config);
        assert!(!station.config.url.contains(&first));
        assert_eq!(station.config.url, "ws://127.0.0.1/ocpp");
        assert_eq!(station.state.security_profile, 1);
        assert!(
            station
                .basic_auth_password()
                .is_some_and(|p| p == format!("{first}@"))
        );
        assert!(!format!("{:?}", station.dm).contains(&first));
        assert!(
            !serde_json::to_string(&station.state)
                .unwrap()
                .contains(&first)
        );
        station.dm.set_password(Some(next.clone()));
        station.mark_secrets_dirty();
        let at = station.clock.now_utc();
        time::timeout(Duration::from_secs(5), station.finish_persistence(Some(at)))
            .await
            .unwrap();
        let (mut resumed, _) = Station2Actor::from_state(
            station.config,
            station.clock,
            station.commands,
            station.events,
            station.recording,
            station.persistence,
            &station.evses,
        );
        let mut attempt = resumed.config.clone();
        assert!(
            resumed
                .network_prepare_connect(&mut attempt)
                .is_some_and(|(user, p)| user == "CP-001" && p == next)
        );
        assert_eq!(attempt.url, "ws://127.0.0.1/ocpp");
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }

    #[tokio::test]
    async fn bootstrap_basic_auth_is_opt_in_and_never_opens_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let value = uuid::Uuid::new_v4().simple().to_string();
        let mut config = StationConfig::new(format!("ws://CP-001:{value}@127.0.0.1/ocpp"))
            .with_state_dir(dir.path());
        config.protocol = Protocol::V201;
        config.bootstrap_basic_auth = true;
        assert!(config.validate().is_err());
        let refused = actor(config.clone());
        assert!(url::Url::parse(&refused.config.url).is_err());
        assert!(refused.basic_auth_password().is_none());
        config.persist = false;
        let (handle, task) = crate::Station2::spawn(config.clone(), Arc::new(crate::SystemClock));
        assert!(
            !serde_json::to_string(handle.config())
                .unwrap()
                .contains(&value)
        );
        drop(handle);
        time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(dir.path().read_dir().unwrap().next().is_none());

        config.bootstrap_basic_auth = false;
        let mut regular = actor(config);
        assert!(regular.basic_auth_password().is_none());
        regular
            .dm
            .set_password(Some(uuid::Uuid::new_v4().to_string()));
        let mut attempt = regular.config.clone();
        regular.network_prepare_connect(&mut attempt);
        assert!(attempt.url.contains(&value));
    }
}
