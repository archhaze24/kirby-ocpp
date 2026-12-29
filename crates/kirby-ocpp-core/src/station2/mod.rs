//! The OCPP 2.0.1 charge station.
//!
//! It follows the API style of the 1.6 [`station`](crate::station) module: a running station
//! is an actor behind a cloneable [`Station2Handle`]. Callers send typed [`Command2`]s, read
//! [`Snapshot2`]s and subscribe to [`Event`](crate::station::Event)s. The 1.6 and 2.0.1
//! stations share the connection layer, the timers, the recording and the event types, and
//! nothing else: the commands, outcomes and snapshots are separate types because the
//! protocols model EVSEs, connectors, transactions and configuration differently.
//!
//! # Submodules
//!
//! The actor is split by concern: `actor` (state and event loop), `link` (connect, reconnect,
//! boot, heartbeat), `calls` (outbound CALLs and the registration gate), `commands` (routing
//! of user commands), `hooks` (timer and loop hooks), `handlers/` (CSMS-originated CALLs),
//! `device_model`, `evse` and `status` (EVSEs, connectors, `StatusNotification`),
//! `transactions` and `tx_queue` (transactions and the outbound event queue),
//! `authorization`, `local_list` (the Local Authorization List), `network` (network
//! connection profiles and the priority fallback), `payment` (OCPP 2.1 card,
//! QR code and settlement), `remote`, `reservation` (reservations), `reset`, `security_events` (the security event outbox), `certificates` (installed certificates, certificate requests, OCSP and ISO 15118 contract certificates), `scripted`
//! (scenario replies), `smart_charging` (charging profiles and external limits), `der`
//! (OCPP 2.1 DER controls), `event_streams` (OCPP 2.1 periodic event streams), `iso15118`
//! (the ISO 15118 charging needs of the EV), `v2x` (OCPP 2.1 V2X: operation modes, setpoints,
//! discharging), `battery_swap` (OCPP 2.1 battery swap stations) and `persistence`.

mod actor;
mod authorization;
mod battery_swap;
mod cable;
mod calls;
mod certificates;
mod command;
mod commands;
mod der;
mod device_model;
mod event_streams;
mod evse;
mod handle;
mod handlers;
mod hooks;
mod iso15118;
mod link;
mod local_list;
mod network;
mod payment;
mod persistence;
mod problems;
mod remote;
mod reservation;
mod reset;
mod scripted;
mod security_events;
mod signed_meter;
mod smart_charging;
mod snapshot;
mod status;
mod tariff;
mod transactions;
mod tx_queue;
mod types;
mod v2x;

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};

pub use self::authorization::{AuthCachePersist, CacheEntry};
pub use self::battery_swap::{
    BatteryInput, BatterySwapPersist, BatterySwapView, BatteryView, OfferedSwap, StoredBattery,
    SwapView,
};
pub use self::certificates::{
    CertificateKeys, CertificateRequestKind, CertificatesPersist, OcspEntry, PendingKey,
};
pub use self::command::{Command2, Outcome2};
pub(crate) use self::der::{DER_CONTROL_TYPES, GRID_EVENT_FAULTS};
pub use self::device_model::DeviceModelPersist;
pub(crate) use self::event_streams::{MAX_SAMPLE_S, MAX_VALUES};
pub use self::evse::EvseAvail;
pub use self::handle::Station2Handle;
pub use self::iso15118::IsoTx;
pub use self::local_list::{ListEntry, LocalListPersist};
pub use self::network::{NetworkPersist, NetworkProfileView, NetworkSlot, NetworkView};
pub use self::payment::{
    PaymentPersist, PaymentSession, PaymentView, PendingSettlement, SettlementOutcome,
    WebPaymentView, totp_v1,
};
pub use self::reservation::{Reservation, ReservationPersist};
pub use self::security_events::PendingSecurityEvent as PendingSecurityEvent2;
pub use self::smart_charging::{SmartChargingPersist, StoredProfile2};
pub use self::snapshot::{
    ConnectorSnapshot2, EvseSnapshot, LastTransaction, PendingAuthorization, ReservationView2,
    Snapshot2, SocketCable, TransactionSnapshot, VariableView,
};
pub use self::snapshot::{DerAlarmView, DerControlView, EventStreamView};
pub use self::transactions::{
    ActiveTx, LimitKind, TransactionLimit2, TransactionTariff, TxPersist, TxRuntime,
};
pub use self::tx_queue::{QueuePersist, QueuedEvent};
pub use self::types::{IdTokenRef, StartStopPoint, TxId2};
pub use crate::ocpp::v2::is_basic_auth_password;

use self::actor::Station2Actor;
use crate::clock::Clock;
use crate::config::StationConfig;
use crate::platform::task::{self, JoinHandle};
use crate::recording::RecordSink;

/// Capacity of the command queue (back-pressure for senders).
const COMMAND_QUEUE: usize = 64;
/// Capacity of the event broadcast (slow subscribers lag).
const EVENT_BUFFER: usize = 1024;

/// Entry point: spawns OCPP 2.0.1 station actors. The station does **not** connect by itself:
/// send [`Command2::Connect`].
#[derive(Debug, Clone, Copy)]
pub struct Station2;

impl Station2 {
    /// Starts a station and returns its handle and the actor's `JoinHandle`.
    ///
    /// Must be called inside a tokio runtime. The config is **not** validated here: call
    /// [`StationConfig::validate`] first. The actor ends on [`Command2::Shutdown`] or when
    /// every handle has been dropped; await the `JoinHandle` after a shutdown to be sure it
    /// is gone.
    pub fn spawn(config: StationConfig, clock: Arc<dyn Clock>) -> (Station2Handle, JoinHandle<()>) {
        Self::spawn_recorded(config, clock, None)
    }

    /// [`Station2::spawn`] with a session recording: every frame and every command goes to
    /// `recording` (see [`crate::recording`]) before anyone else sees it.
    pub fn spawn_recorded(
        mut config: StationConfig,
        clock: Arc<dyn Clock>,
        recording: Option<RecordSink>,
    ) -> (Station2Handle, JoinHandle<()>) {
        config.normalize();
        let (command_tx, command_rx) = mpsc::channel(COMMAND_QUEUE);
        let (event_tx, _) = broadcast::channel(EVENT_BUFFER);

        let (actor, snapshot_rx) =
            Station2Actor::new(config, clock, command_rx, event_tx.clone(), recording);
        let handle = Station2Handle::new(
            actor.load.clone(),
            Arc::new(actor.config.clone()),
            command_tx,
            snapshot_rx,
            event_tx,
        );
        (handle, task::spawn(actor.run()))
    }
}
