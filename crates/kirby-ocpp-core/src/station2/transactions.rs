//! The transaction state machine, `TransactionEvent` generation and metering.
//!
//! Each EVSE has at most one transaction. The start and stop points of the device model decide
//! when it starts and ends (`TxStartPoint`, `TxStopPoint`); the authorization module only
//! reports that a token was accepted or ended and never evaluates the points itself.
//!
//! # Events
//!
//! Every change of the transaction is one `TransactionEvent`; `seqNo` counts from 0 per
//! transaction and is assigned when the event is generated. When a trigger also lets the energy
//! offer start (a cable plugged in or a token accepted on an authorized, connected EVSE), the
//! trigger event reports the state before the offer (`EVConnected`) and a second event with
//! `ChargingStateChanged` and `Charging` follows (E03.FR.12, figures 42 and 45).
//!
//! Optional fields follow the merge rule of Part 2 section E.1.5: `evse` goes out once after the
//! EV connected, `idToken` once when the transaction is authorized and once more when
//! authorization ends by a token, `remoteStartId` once.
//!
//! # Metering
//!
//! A charging EVSE draws its nominal power; the energy register is the integral of that power
//! over monotonic time ([`Station2Actor::settle_tx_meters`] runs at the start and the end of
//! every actor loop iteration). The register is per EVSE and also counts outside
//! transactions; `Command2::AdvanceMeter` adds to it and the register survives a restart.
//!
//! # Meter values of the `Ended` event
//!
//! The `Ended` event carries, in time order: the `Transaction.Begin` sample, one sample per
//! `SampledDataCtrlr.TxEndedInterval` seconds since the start (context `Sample.Periodic`,
//! `TxEndedMeasurands`), one per `AlignedDataCtrlr.TxEndedInterval` clock boundary (context
//! `Sample.Clock`, `AlignedDataCtrlr.TxEndedMeasurands`) and the `Transaction.End` sample. An
//! interval of 0 takes no intermediate samples; empty `TxEndedMeasurands` put no sampled
//! values into the event (J02, E06.FR.11). A resumed transaction keeps the samples saved in
//! the state file.
//!
//! Each kind keeps at most [`MAX_ENDED_SAMPLES`] intermediate samples. When the list is full,
//! every second sample is dropped (the 2nd, 4th, 6th, ...; E06.FR.13) and from then on only
//! every second tick is kept, so the spacing stays even (doubled) and a transaction of any
//! length stays bounded. The begin and end samples are never dropped. Changing an interval
//! re-arms the sample timer of a running transaction, as for `TxUpdatedInterval`.
//!
//! # Clock-aligned meter values
//!
//! While `AlignedDataCtrlr.Interval` is above 0 the clock-aligned timer fires at every multiple
//! of the interval, with or without a transaction. An EVSE with a transaction reports in an
//! `Updated` event with trigger `MeterValueClock` (J01.FR.22); evseId 0 (the main meter: the sum
//! of the EVSEs) and every EVSE without a transaction report in a `MeterValues` request
//! (J01.FR.14). The `MeterValues` requests are sent only while registered and never queued
//! offline; at most [`MAX_ALIGNED_IN_FLIGHT`] may await an answer, so a silent CSMS and a short
//! interval cannot pile up calls.

mod cost;
mod limits;

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use uuid::Uuid;

use super::actor::{Station2Actor, TimerKey2};
use super::command::Outcome2;
use super::smart_charging::Flow;
use super::snapshot::{PendingAuthorization, TransactionSnapshot};
use super::tariff::AuthorizationTariff;
use super::tx_queue::QueuedEvent;
use super::types::{IdTokenRef, Origin2, Reply2, StartStopPoint, TxId2};
use super::v2x::TxSampling;
use crate::config::StationConfig;
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{
    ConnectorStatus, MeterValuesRequest, RegistrationStatus, TransactionEventKind,
    TransactionEventRequest, TriggerReason,
};
use crate::ocpp::v2::types::{
    ChargingState, Evse as WireEvse, Location, Measurand, MeterValue, ReadingContext, SampledValue,
    StopReason, Transaction, UnitOfMeasure,
};
use crate::platform::time::{self, Instant};
use crate::station::LogLevel;
use crate::station::metering::{EvCharge, PowerModel, clock_aligned_delay};

pub use cost::TransactionTariff;
pub use limits::{LimitKind, TransactionLimit2};

/// Stopped transaction ids kept for `GetTransactionStatus`.
const STOPPED_HISTORY: usize = 64;

/// Most intermediate `Ended` samples kept per kind (sampled and clock-aligned) and
/// transaction.
const MAX_ENDED_SAMPLES: usize = 120;

/// A signed reading carries the encoded data, signature and public key. Reserve six
/// ordinary readings for it so two streams of nine measurands fit the default 1 MiB
/// frame limit along with the begin and end samples.
const ENDED_READING_BUDGET: usize = MAX_ENDED_SAMPLES * 9;

/// Most clock-aligned `MeterValues` requests that may await an answer at the same time.
const MAX_ALIGNED_IN_FLIGHT: usize = 16;

/// What starts a transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct StartSpec {
    pub token: Option<IdTokenRef>,
    pub remote_start_id: Option<i32>,
    pub trigger: TriggerReason,
    pub authorized: bool,
}

/// Optional parts of a `TransactionEvent`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EventExtra {
    pub meter: Vec<MeterValue>,
    pub id_token: Option<IdTokenRef>,
    pub stopped_reason: Option<StopReason>,
    pub charging_state: Option<ChargingState>,
    pub remote_start_id: Option<i32>,
    pub transaction_limit: Option<TransactionLimit2>,
    /// OCPP 2.1: `transactionInfo.operationMode` (K01.FR.110).
    pub operation_mode: Option<String>,
}

/// A transaction in progress on an EVSE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of one transaction record"
)]
pub struct ActiveTx {
    pub id: TxId2,
    pub evse: u32,
    /// `seqNo` of the next event.
    pub next_seq_no: i32,
    pub started_at: DateTime<Utc>,
    /// When authorization and EV connection first coincided.
    #[serde(default)]
    pub ready_at: Option<DateTime<Utc>>,
    pub charging_state: ChargingState,
    pub token: Option<IdTokenRef>,
    pub remote_start_id: Option<i32>,
    /// The `remoteStartId` was attached to an event already.
    #[serde(default)]
    pub remote_sent: bool,
    pub authorized: bool,
    pub ev_connected: bool,
    /// The `evse` field went out in an event already.
    pub evse_sent: bool,
    /// The `Transaction.Begin` sample waiting for the first event that carries the EVSE.
    #[serde(default)]
    pub begin_sample: Option<MeterValue>,
    /// Buffered meter values for the final `Ended` event.
    #[serde(default)]
    pub ended_samples: TxRuntime,
    /// The `idToken` field went out in an event already.
    pub token_sent: bool,
    pub meter_start_wh: u64,
    pub energy_wh: f64,
    #[serde(default)]
    pub limit: TransactionLimit2,
    #[serde(default)]
    pub csms_limit: TransactionLimit2,
    #[serde(default)]
    pub limit_reached: Option<LimitKind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub priority_charging: bool,
    #[serde(default)]
    pub total_cost: Option<f64>,
    #[serde(default)]
    pub cost_currency: Option<String>,
    #[serde(default)]
    pub tariff: Option<TransactionTariff>,
    /// ISO 15118: the charging needs of the EV and their answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso15118: Option<super::IsoTx>,
    /// OCPP 2.1 V2X: the energy the EV gave back in this transaction, Wh. `energy_wh` stays
    /// the import, which the energy limit and the cost count.
    #[serde(default, skip_serializing_if = "super::v2x::is_zero")]
    pub export_wh: f64,
    /// OCPP 2.1 V2X: the operation mode last reported (K01.FR.110); `None` is `ChargingOnly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_mode: Option<String>,
    /// OCPP 2.1 battery swap: the battery in the slot, charged up to `BatterySwapCtrlr.MaxSoc`
    /// (its `target_soc`). It replaces the EV battery model for this transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<crate::config::EvConfig>,
}

impl ActiveTx {
    fn take_runtime(&mut self) -> TxRuntime {
        let mut runtime = std::mem::take(&mut self.ended_samples);
        runtime.ended.bound_restored();
        runtime.ended_aligned.bound_restored();
        runtime
    }
}

/// What `GetTransactionStatus` needs to know about a transaction id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxLookup {
    pub ongoing: bool,
}

/// Transactions in progress and the ids of the last stopped ones, as persisted.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TxPersist {
    pub active: Vec<ActiveTx>,
    pub stopped_ids: Vec<String>,
    /// The energy register of each EVSE in Wh, by EVSE id. A file without it restores the
    /// register of an EVSE with a transaction from the transaction and starts the others at 0.
    pub meters: BTreeMap<u32, f64>,
    /// OCPP 2.1 V2X: the export register of each EVSE in Wh, by EVSE id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub export_meters: BTreeMap<u32, f64>,
}

/// A token that was accepted before a start point could be reached.
#[derive(Debug, Clone)]
struct PendingAuth {
    token: IdTokenRef,
    connect_by: Option<DateTime<Utc>>,
    remote_start_id: Option<i32>,
    offered_tariff: AuthorizationTariff,
    /// The `groupIdToken` the CSMS named for the token.
    group: Option<String>,
}

/// Per-transaction meter samples kept for the final `Ended` event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TxRuntime {
    /// The `Transaction.Begin` sample of the `TxEndedMeasurands`, for the `Ended` event.
    ended_begin: Option<MeterValue>,
    /// `TxEndedInterval` samples for the `Ended` event.
    ended: IntervalSamples,
    /// Clock-aligned `TxEndedInterval` samples for the `Ended` event.
    ended_aligned: IntervalSamples,
}

/// The intermediate samples of one kind for the `Ended` event, at most
/// [`MAX_ENDED_SAMPLES`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct IntervalSamples {
    values: Vec<MeterValue>,
    /// Ticks seen, kept or not.
    ticks: u64,
    /// Only every `stride`th tick is kept; 0 counts as 1.
    stride: u64,
}

impl IntervalSamples {
    /// Takes the sample of the next tick, thinning the list when it is full.
    fn push(&mut self, value: MeterValue) {
        let tick = self.ticks;
        self.ticks = self.ticks.saturating_add(1);
        if !tick.is_multiple_of(self.stride.max(1)) {
            return;
        }
        let weight = Self::weight(&value);
        while self.values.len() >= MAX_ENDED_SAMPLES || !self.fits(weight) {
            if self.values.len() < 2 {
                return;
            }
            self.thin();
            if !tick.is_multiple_of(self.stride) {
                return;
            }
        }
        self.values.push(value);
    }

    fn weight(value: &MeterValue) -> usize {
        value
            .sampled_value
            .iter()
            .map(|sample| {
                if sample.signed_meter_value.is_some() {
                    6
                } else {
                    1
                }
            })
            .sum()
    }

    fn fits(&self, extra: usize) -> bool {
        self.values.iter().map(Self::weight).sum::<usize>() + extra <= ENDED_READING_BUDGET
    }

    fn thin(&mut self) {
        let mut keep = false;
        self.values.retain(|_| {
            keep = !keep;
            keep
        });
        self.stride = self.stride.max(1).saturating_mul(2);
    }

    fn bound_restored(&mut self) {
        self.values
            .retain(|v| Self::weight(v) <= ENDED_READING_BUDGET);
        while self.values.len() > MAX_ENDED_SAMPLES || !self.fits(0) {
            self.thin();
        }
    }
}

/// The simulated meter of one EVSE.
#[derive(Debug, Default)]
struct MeterRt {
    register_wh: f64,
    /// OCPP 2.1 V2X: the export register.
    export_wh: f64,
    last: Option<Instant>,
    /// The station clock at `last`: where the profiles of the next span are looked up.
    last_utc: Option<DateTime<Utc>>,
    /// The EVSE was charging at `last`.
    charging: bool,
    /// The EV was connected and not charging at `last`.
    idle: bool,
}

/// The transactions of the station.
#[derive(Debug, Default)]
pub(crate) struct TxEngine {
    active: BTreeMap<u32, ActiveTx>,
    pending: BTreeMap<u32, PendingAuth>,
    /// Remote starts awaiting Authorize, including canceled ones until their reply arrives.
    pub(super) remote_authorizing: BTreeMap<u32, Option<i32>>,
    /// The `groupIdToken` of the token that authorizes the transaction, by EVSE id.
    groups: BTreeMap<u32, String>,
    /// C15.FR.07: the transaction energy in Wh up to which a transaction keeps charging after
    /// the CSMS refused its token (`MaxEnergyOnInvalidId`), by EVSE id. Not stored: a
    /// restored transaction without authorization stays suspended.
    invalid_energy_caps: BTreeMap<u32, f64>,
    runtime: BTreeMap<u32, TxRuntime>,
    meters: BTreeMap<u32, MeterRt>,
    stopped: VecDeque<String>,
    /// The intervals the timers were armed for.
    seen_intervals: Option<MeterIntervals>,
    /// Clock-aligned `MeterValues` requests awaiting an answer.
    aligned_in_flight: usize,
    /// A skipped clock-aligned burst was logged; the next answer re-arms the warning.
    aligned_skip_logged: bool,
    /// The swap battery of the transaction `begin_battery_transaction` is starting.
    battery_start: Option<crate::config::EvConfig>,
}

/// The configured meter intervals in seconds; 0 is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MeterIntervals {
    /// `SampledDataCtrlr.TxUpdatedInterval`.
    updated: u32,
    /// `AlignedDataCtrlr.Interval`.
    aligned: u32,
    /// `SampledDataCtrlr.TxEndedInterval`.
    ended: u32,
    /// `AlignedDataCtrlr.TxEndedInterval`.
    ended_aligned: u32,
    measurands_revision: u64,
}

/// Which start point was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reached {
    Parked,
    Connected,
    Authorized,
    PowerPath,
    Energy,
    Signed,
}

impl Reached {
    fn event(self, trigger: TriggerReason) -> (TriggerReason, Option<ChargingState>) {
        match self {
            Self::Signed => (TriggerReason::SignedDataReceived, None),
            Self::Energy => (
                TriggerReason::ChargingStateChanged,
                Some(ChargingState::Charging),
            ),
            _ => (trigger, None),
        }
    }
}

/// What a start point can depend on.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent conditions of the start points"
)]
struct StartState {
    signing: bool,
    ev_ready: bool,
    parked: bool,
    connected: bool,
    authorized: bool,
    /// The EV is connected and authorized and the connector is operative and not faulted.
    can_charge: bool,
}

/// The first configured start point whose condition holds.
fn start_reached(points: &[StartStopPoint], state: StartState) -> Option<Reached> {
    points.iter().find_map(|point| match point {
        StartStopPoint::ParkingBayOccupancy if state.parked => Some(Reached::Parked),
        StartStopPoint::EvConnected if state.connected => Some(Reached::Connected),
        StartStopPoint::Authorized if state.authorized => Some(Reached::Authorized),
        StartStopPoint::PowerPathClosed if state.can_charge => Some(Reached::PowerPath),
        StartStopPoint::EnergyTransfer if state.can_charge && state.ev_ready => {
            Some(Reached::Energy)
        }
        StartStopPoint::DataSigned if state.can_charge && state.signing => Some(Reached::Signed),
        _ => None,
    })
}

/// Whether ending the authorization ends the transaction: `Authorized` and `PowerPathClosed`
/// stop on it, as does `EnergyTransfer` while charging or suspended.
fn authorization_stops(points: &[StartStopPoint], state: ChargingState) -> bool {
    points.iter().any(|point| match point {
        StartStopPoint::Authorized | StartStopPoint::PowerPathClosed => true,
        StartStopPoint::EnergyTransfer => matches!(
            state,
            ChargingState::Charging | ChargingState::SuspendedEv | ChargingState::SuspendedEvse
        ),
        StartStopPoint::EvConnected
        | StartStopPoint::ParkingBayOccupancy
        | StartStopPoint::DataSigned => false,
    })
}

/// Whether the loss of the EV connection ends the transaction (E09) rather than suspends it
/// (E10).
fn disconnect_stops(points: &[StartStopPoint], stop_on_ev_side: bool, charging: bool) -> bool {
    stop_on_ev_side
        || points.iter().any(|point| match point {
            StartStopPoint::EvConnected | StartStopPoint::PowerPathClosed => true,
            StartStopPoint::EnergyTransfer => charging,
            StartStopPoint::Authorized
            | StartStopPoint::ParkingBayOccupancy
            | StartStopPoint::DataSigned => false,
        })
}

/// Whole Wh of a register value; the fraction stays in the register.
fn whole_wh(wh: f64) -> u64 {
    if wh.is_finite() && wh > 0.0 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked finite and positive; a register never reaches 2^64 Wh"
        )]
        {
            wh.floor() as u64
        }
    } else {
        0
    }
}

/// Wh as a float for the integration.
fn wh_from(wh: u64) -> f64 {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a register of 2^53 Wh is far beyond anything simulated"
    )]
    {
        wh as f64
    }
}

/// The clock-aligned boundary nearest to `now`; `now` itself for a 0 interval.
fn nearest_boundary(now: DateTime<Utc>, interval_s: u32) -> DateTime<Utc> {
    let period_ms = i64::from(interval_s) * 1000;
    if period_ms == 0 {
        return now;
    }
    let rounded = (now.timestamp_millis() + period_ms / 2).div_euclid(period_ms) * period_ms;
    DateTime::from_timestamp_millis(rounded).unwrap_or(now)
}

/// A reading with one decimal; `None` for a value JSON cannot hold.
fn decimal(value: f64) -> Option<Number> {
    Number::from_f64((value * 10.0).round() / 10.0)
}

impl Station2Actor {
    pub(super) fn drop_pending_authorization(&mut self, evse: u32) -> bool {
        let Some(pending) = self.tx.pending.remove(&evse) else {
            return false;
        };
        if self.active_tx(evse).is_none() {
            self.unlock_cable(evse);
        }
        if let Some(id) = pending.remote_start_id {
            self.sc_forget_pending(evse, id);
        }
        self.forget_driver_tariff(&pending.token);
        // C19: a card payment whose authorization ends without a transaction is canceled.
        self.payment_authorization_dropped(evse, &pending.token);
        true
    }

    // ----- queries ---------------------------------------------------------------------

    pub(super) fn pending_authorization(&self, evse: u32) -> Option<PendingAuthorization> {
        if self.state.powered_off {
            return None;
        }
        let auth = self.tx.pending.get(&evse)?;
        Some(PendingAuthorization {
            id_token: auth.token.id_token.clone(),
            remote_start_id: auth.remote_start_id,
            expires_at: auth
                .connect_by
                .filter(|_| self.timers.is_armed(&TimerKey2::EvConnectTimeout(evse))),
        })
    }

    /// The transaction in progress on `evse`.
    pub(super) fn active_tx(&self, evse: u32) -> Option<&ActiveTx> {
        self.tx.active.get(&evse)
    }

    pub(super) fn active_tx_mut(&mut self, evse: u32) -> Option<&mut ActiveTx> {
        self.tx.active.get_mut(&evse)
    }

    /// A transaction by id: ongoing, stopped, or unknown (`None`).
    pub(super) fn tx_by_id(&self, id: &str) -> Option<TxLookup> {
        if self.tx.active.values().any(|tx| tx.id.0 == id) {
            Some(TxLookup { ongoing: true })
        } else if self.tx.stopped.iter().any(|stopped| stopped == id) {
            Some(TxLookup { ongoing: false })
        } else {
            None
        }
    }

    /// Transaction energy is the register delta from the start, including fractional Wh.
    pub(super) fn ev_charge(&self, evse: u32) -> Option<EvCharge> {
        ev_charge(&self.config, self.active_tx(evse)?)
    }

    /// OCPP 2.1 V2X: the export register of `evse` in Wh.
    pub(super) fn export_register_wh(&self, evse: u32) -> f64 {
        self.tx
            .meters
            .get(&evse)
            .map_or(0.0, |meter| meter.export_wh)
    }

    /// The simulated power of `evse` in watts.
    pub(super) fn evse_power_w(&self, evse: u32) -> f64 {
        let charging = self
            .tx
            .active
            .get(&evse)
            .is_some_and(|tx| tx.charging_state == ChargingState::Charging);
        if charging {
            // OCPP 2.1 V2X: a setpoint or `Idle`; the export is `v2x_export_w`.
            if let Some(power) = self.v2x_power_w(evse) {
                return power.max(0.0);
            }
            let offered = self.sc_offered_w(evse);
            self.ev_charge(evse)
                .map_or(offered, |ev| ev.drawn_w(offered))
        } else {
            0.0
        }
    }

    /// How many EVSEs draw power now: they share the limit of a max profile.
    pub(super) fn charging_evse_count(&self) -> u32 {
        let count = self
            .tx
            .active
            .values()
            .filter(|tx| tx.charging_state == ChargingState::Charging)
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// The token that authorizes `evse` now: of the running transaction, or of an
    /// authorization waiting for the EV.
    pub(super) fn authorized_token(&self, evse: u32) -> Option<&IdTokenRef> {
        match self.tx.active.get(&evse) {
            Some(tx) => tx.token.as_ref().filter(|_| tx.authorized),
            None => self.tx.pending.get(&evse).map(|pending| &pending.token),
        }
    }

    /// The group the CSMS named for the token that authorizes `evse`, when it did.
    pub(super) fn authorization_group(&self, evse: u32) -> Option<&str> {
        match self.tx.active.get(&evse) {
            Some(tx) if tx.authorized => self.tx.groups.get(&evse).map(String::as_str),
            Some(_) => None,
            None => self
                .tx
                .pending
                .get(&evse)
                .and_then(|pending| pending.group.as_deref()),
        }
    }

    /// Keeps the `groupIdToken` of `token` with the authorization of `evse`, provided `token`
    /// is the one that authorizes it. A missing group leaves the stored one alone.
    pub(super) fn set_authorization_group(
        &mut self,
        evse: u32,
        token: &IdTokenRef,
        group: Option<String>,
    ) {
        let Some(group) = group else {
            return;
        };
        if self.authorized_token(evse) != Some(token) {
            return;
        }
        if self.tx.active.contains_key(&evse) {
            self.tx.groups.insert(evse, group);
        } else if let Some(pending) = self.tx.pending.get_mut(&evse) {
            pending.group = Some(group);
        }
    }

    fn evse_connected(&self, evse: u32) -> bool {
        self.evse(evse)
            .is_some_and(|e| e.connectors.iter().any(|c| c.ev_connected))
    }

    /// The connector is occupied, operative and not faulted.
    fn connector_ready(&self, evse: u32) -> bool {
        self.evse_connected(evse)
            && self.connector_status(evse, 1) == Some(ConnectorStatus::Occupied)
            && self.cable_secured(evse)
    }

    // ----- meters ----------------------------------------------------------------------

    /// Adds the energy of the time that passed to every running meter.
    pub(super) fn settle_tx_meters(&mut self) {
        let v21 = self.protocol() == Protocol::V21;
        let now = time::now();
        let now_utc = self.clock.now_utc();
        let ids: Vec<u32> = self.evses.iter().map(|e| e.id).collect();
        let mut reached = Vec::new();
        for id in ids {
            let (charging_now, idle_now) = self.tx.active.get(&id).map_or((false, false), |tx| {
                let charging = tx.charging_state == ChargingState::Charging;
                (charging, tx.ev_connected && !charging)
            });
            let (last, was_charging, was_idle, last_utc) = {
                let meter = self.tx.meters.entry(id).or_default();
                (meter.last, meter.charging, meter.idle, meter.last_utc)
            };
            let elapsed = last.map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
            // The energy follows the charging profiles in force during the span; on OCPP 2.1
            // a V2X setpoint may make the EV give energy back.
            let flow = if was_charging {
                self.sc_energy_flow(id, last_utc.unwrap_or(now_utc), elapsed)
            } else {
                Flow::default()
            };
            let mut wh = flow.import_wh;
            // Hold energy at the cap until the limit check suspends charging.
            if v21
                && let Some(tx) = self.tx.active.get(&id)
                && tx.limit_reached.is_none()
                && let Some(max) = tx.limit.max_energy_wh
                && tx.energy_wh <= max
            {
                wh = wh.min(max - tx.energy_wh);
            }
            // The same for the energy allowed after an invalid token.
            if let Some(cap) = self.tx.invalid_energy_caps.get(&id)
                && let Some(tx) = self.tx.active.get(&id)
            {
                wh = wh.min((cap - tx.energy_wh).max(0.0));
            }
            let meter = self.tx.meters.entry(id).or_default();
            meter.register_wh += wh;
            meter.export_wh += flow.export_wh;
            meter.last = Some(now);
            meter.last_utc = Some(now_utc);
            meter.charging = charging_now;
            meter.idle = idle_now;
            if let Some(tx) = self.tx.active.get_mut(&id) {
                tx.energy_wh += wh;
                tx.export_wh += flow.export_wh;
                let charging = if was_charging {
                    elapsed
                } else {
                    Duration::ZERO
                };
                let idle = if was_idle { elapsed } else { Duration::ZERO };
                tx.add_local_usage(wh, charging, idle);
                tx.refresh_local_cost();
                self.arm_tx_limit(id);
            }
            // A transaction whose `Started` event is still being built reports it afterwards.
            if self.active_tx(id).is_some_and(|tx| {
                tx.next_seq_no > 0
                    && tx.charging_state != full_state(tx, TriggerReason::ChargingStateChanged).0
                    && ev_charge(&self.config, tx).is_some_and(EvCharge::target_reached)
            }) && !self.v2x_discharging(id)
            {
                reached.push(id);
            }
        }
        for evse in reached {
            if v21
                && self
                    .active_tx(evse)
                    .is_some_and(|tx| tx.limit_reached.is_none() && tx.energy_limit_reached())
            {
                self.evaluate_tx_limits(evse, false, false);
            }
            let Some((state, trigger)) = self
                .active_tx(evse)
                .map(|tx| full_state(tx, TriggerReason::ChargingStateChanged))
            else {
                continue;
            };
            self.apply_charging_state(evse, state, trigger, true);
        }
        if self.config.ev.is_some() || self.tx.active.values().any(|tx| tx.battery.is_some()) {
            if self.charging_evse_count() > 0 {
                self.timers
                    .set_if_idle(TimerKey2::EvMeter, Duration::from_secs(1));
            } else {
                self.timers.cancel(&TimerKey2::EvMeter);
            }
        }
        if self.tx.seen_intervals != Some(self.meter_intervals()) {
            self.rearm_meter_timers();
        }
        self.sync_tx_snapshot();
    }

    /// Mirrors the transactions and the meters into the snapshot.
    fn sync_tx_snapshot(&mut self) {
        for entry in &mut self.state.evses {
            entry.ev_soc = self
                .tx
                .active
                .get(&entry.id)
                .and_then(|tx| ev_charge(&self.config, tx))
                .map(EvCharge::reported_soc);
            entry.transaction = self.tx.active.get(&entry.id).map(|tx| TransactionSnapshot {
                transaction_id: tx.id.0.clone(),
                next_seq_no: tx.next_seq_no,
                charging_state: tx.charging_state,
                id_token: tx
                    .token
                    .as_ref()
                    .filter(|_| tx.authorized)
                    .map(|token| token.id_token.clone()),
                started_at: tx.started_at,
                energy_wh: whole_wh(tx.energy_wh),
                remote_start_id: tx.remote_start_id,
            });
            if entry.transaction.is_some() {
                entry.last_transaction = None;
            }
            entry.meter_wh = self
                .tx
                .meters
                .get(&entry.id)
                .map_or(0, |meter| whole_wh(meter.register_wh));
        }
    }

    /// One `MeterValue` with the readings of `evse` for the measurands this station can
    /// produce; `None` when none of them applies (the schema forbids an empty list).
    fn sample_value(
        &self,
        evse: u32,
        measurands: &[Measurand],
        context: ReadingContext,
        at: DateTime<Utc>,
        sign: bool,
    ) -> Option<MeterValue> {
        let model = PowerModel::from_config(&self.config);
        // evseId 0 is the main meter: the sum of the EVSEs, without the per-EVSE measurands.
        let main = evse == 0;
        let ids: Vec<u32> = if main {
            self.evses.iter().map(|e| e.id).collect()
        } else {
            vec![evse]
        };
        let register: f64 = ids
            .iter()
            .map(|id| self.tx.meters.get(id).map_or(0.0, |m| m.register_wh))
            .sum();
        let power: f64 = ids.iter().map(|id| self.evse_power_w(*id)).sum();
        let export_register: f64 = ids.iter().map(|id| self.export_register_wh(*id)).sum();
        let export_power: f64 = ids.iter().map(|id| self.v2x_export_w(*id)).sum();
        let ev = if main { None } else { self.ev_charge(evse) };
        let sampled: Vec<SampledValue> = measurands
            .iter()
            .filter_map(|measurand| {
                let (value, unit) = match measurand {
                    Measurand::EnergyActiveImportRegister => {
                        (Number::from(whole_wh(register)), "Wh")
                    }
                    Measurand::PowerActiveImport => (decimal(power)?, "W"),
                    Measurand::PowerOffered if !main => (decimal(self.sc_offered_w(evse))?, "W"),
                    Measurand::CurrentImport => (decimal(model.watts_to_amps(power))?, "A"),
                    Measurand::Voltage => (decimal(model.voltage_v)?, "V"),
                    Measurand::Soc => (Number::from(ev?.reported_soc()), "Percent"),
                    // OCPP 2.1 V2X: what the EV gives back.
                    Measurand::EnergyActiveExportRegister => {
                        (Number::from(whole_wh(export_register)), "Wh")
                    }
                    Measurand::PowerActiveExport => (decimal(export_power)?, "W"),
                    Measurand::CurrentExport => (decimal(model.watts_to_amps(export_power))?, "A"),
                    _ => return None,
                };
                Some(SampledValue {
                    value,
                    context: Some(context),
                    measurand: Some(*measurand),
                    phase: None,
                    location: (*measurand == Measurand::Soc).then_some(Location::Ev),
                    signed_meter_value: None,
                    unit_of_measure: Some(UnitOfMeasure {
                        unit: Some(unit.to_owned()),
                        multiplier: None,
                        custom_data: None,
                    }),
                    custom_data: None,
                })
            })
            .collect();
        let mut value = (!sampled.is_empty()).then_some(MeterValue {
            sampled_value: sampled,
            timestamp: at,
            custom_data: None,
        })?;
        if sign && let Err(error) = self.meter_signers.sign(evse, &mut value) {
            self.log(LogLevel::Warn, format!("EVSE {evse}: {error}"));
            return None;
        }
        Some(value)
    }

    /// Arms the periodic timer of `evse` for the configured `TxUpdatedInterval`.
    fn arm_periodic(&mut self, evse: u32) {
        let interval = self.tx_updated_interval();
        if interval > 0 {
            self.timers.set(
                TimerKey2::MeterPeriodic(evse),
                Duration::from_secs(u64::from(interval)),
            );
        } else {
            self.timers.cancel(&TimerKey2::MeterPeriodic(evse));
        }
    }

    fn meter_intervals(&self) -> MeterIntervals {
        MeterIntervals {
            updated: self.tx_updated_interval(),
            aligned: self.aligned_interval(),
            ended: self.tx_ended_interval(),
            ended_aligned: self.aligned_tx_ended_interval(),
            measurands_revision: self.dm.ended_measurands_revision,
        }
    }

    /// Brings the periodic and clock-aligned timers in line with the configuration. A timer
    /// that is already running keeps its schedule unless its interval changed. The
    /// clock-aligned timer also runs without a transaction (J01.FR.14).
    fn rearm_meter_timers(&mut self) {
        let current = self.meter_intervals();
        let old = self.tx.seen_intervals.unwrap_or(current);
        let ids: Vec<u32> = self.tx.active.keys().copied().collect();
        for id in ids {
            let key = TimerKey2::MeterPeriodic(id);
            if current.updated == 0 {
                self.timers.cancel(&key);
            } else {
                let delay = Duration::from_secs(u64::from(current.updated));
                if current.updated == old.updated {
                    self.timers.set_if_idle(key, delay);
                } else {
                    self.timers.set(key, delay);
                }
            }
            self.arm_tx_ended_sample(id, current.ended == old.ended);
            self.arm_tx_ended_aligned(id, current.ended_aligned == old.ended_aligned);
        }
        let aligned_delay = clock_aligned_delay(self.clock.now_utc(), current.aligned)
            .and_then(|delay| delay.to_std().ok());
        match aligned_delay {
            Some(delay) if current.aligned == old.aligned => {
                self.timers.set_if_idle(TimerKey2::MeterAligned, delay);
            }
            Some(delay) => self.timers.set(TimerKey2::MeterAligned, delay),
            None => {
                self.timers.cancel(&TimerKey2::MeterAligned);
            }
        }
        self.tx.seen_intervals = Some(current);
    }

    /// The periodic sample of `evse` is due.
    pub(super) fn on_meter_periodic(&mut self, evse: u32) {
        if !self.tx.active.contains_key(&evse) {
            return;
        }
        let measurands = self.tx_measurands_at(evse, TxSampling::Updated);
        if measurands.is_empty() {
            // J02: the event carries the configured measurands; without any it has no purpose.
            self.rearm_meter_timers();
            return;
        }
        self.settle_tx_meters();
        let sample = self.sample_value(
            evse,
            &measurands,
            ReadingContext::SamplePeriodic,
            self.clock.now_utc(),
            self.sign_updated_readings(false),
        );
        self.tx_event(
            evse,
            TransactionEventKind::Updated,
            TriggerReason::MeterValuePeriodic,
            EventExtra {
                meter: sample.into_iter().collect(),
                ..EventExtra::default()
            },
        );
        self.rearm_meter_timers();
    }

    /// The clock-aligned sample is due: `MeterValues` for evseId 0 and every EVSE without a
    /// transaction (J01.FR.14), a `MeterValueClock` event for every transaction (J01.FR.22).
    /// With `SendDuringIdle`, nothing while any transaction runs (J01.FR.20).
    pub(super) fn on_meter_aligned(&mut self) {
        self.settle_tx_meters();
        if self.aligned_send_during_idle() && !self.tx.active.is_empty() {
            self.rearm_meter_timers();
            return;
        }
        // Stamped with the nearest boundary, so a timer that fires a little early or late
        // keeps the spacing.
        let now = nearest_boundary(self.clock.now_utc(), self.aligned_interval());
        let measurands = self.aligned_measurands();
        self.send_aligned_meter_values(&measurands, now);
        let ids: Vec<u32> = self.tx.active.keys().copied().collect();
        for id in ids {
            if let Some(sample) = self.sample_value(
                id,
                &measurands,
                ReadingContext::SampleClock,
                now,
                self.sign_updated_readings(true),
            ) {
                self.tx_event(
                    id,
                    TransactionEventKind::Updated,
                    TriggerReason::MeterValueClock,
                    EventExtra {
                        meter: vec![sample],
                        ..EventExtra::default()
                    },
                );
            }
        }
        self.rearm_meter_timers();
    }

    /// Sends the clock-aligned `MeterValues` of evseId 0 and of every EVSE without a
    /// transaction, stamped `at`. Skipped while not registered (never queued offline) and
    /// while [`MAX_ALIGNED_IN_FLIGHT`] requests still await an answer.
    fn send_aligned_meter_values(&mut self, measurands: &[Measurand], at: DateTime<Utc>) {
        if measurands.is_empty()
            || self.link.conn.is_none()
            || self.state.registration != Some(RegistrationStatus::Accepted)
        {
            return;
        }
        let ids: Vec<u32> = std::iter::once(0)
            .chain(self.evses.iter().map(|e| e.id))
            .filter(|id| !self.tx.active.contains_key(id))
            .collect();
        for id in ids {
            if self.tx.aligned_in_flight >= MAX_ALIGNED_IN_FLIGHT {
                if !self.tx.aligned_skip_logged {
                    self.tx.aligned_skip_logged = true;
                    self.log(
                        LogLevel::Warn,
                        format!(
                            "{MAX_ALIGNED_IN_FLIGHT} clock-aligned MeterValues await an answer; \
                             skipping the next ones"
                        ),
                    );
                }
                return;
            }
            let Some(sample) = self.sample_value(
                id,
                measurands,
                ReadingContext::SampleClock,
                at,
                self.sign_readings(true),
            ) else {
                continue;
            };
            let request = MeterValuesRequest {
                evse_id: i32::try_from(id).unwrap_or(i32::MAX),
                meter_value: vec![sample],
                custom_data: None,
            };
            let Ok(payload) = serde_json::to_value(&request) else {
                continue;
            };
            self.tx.aligned_in_flight += 1;
            // A refused or failed CALL is already logged by the call engine.
            self.call_raw(
                Origin2::Station,
                "MeterValues",
                payload,
                true,
                Box::new(|actor, result| {
                    actor.tx.aligned_in_flight = actor.tx.aligned_in_flight.saturating_sub(1);
                    if result.is_ok() {
                        actor.tx.aligned_skip_logged = false;
                    }
                }),
            );
        }
    }

    /// Arms the next `SampledDataCtrlr.TxEndedInterval` sample of `evse`, or disarms the
    /// timer when the interval is 0 or no measurand is configured. With `keep` a running
    /// timer keeps its schedule.
    fn arm_tx_ended_sample(&mut self, evse: u32, keep: bool) {
        let interval = self.tx_ended_interval();
        let key = TimerKey2::TxEndedSample(evse);
        if interval > 0 && !self.tx_measurands_at(evse, TxSampling::Ended).is_empty() {
            let delay = Duration::from_secs(u64::from(interval));
            if keep {
                self.timers.set_if_idle(key, delay);
            } else {
                self.timers.set(key, delay);
            }
        } else {
            self.timers.cancel(&key);
        }
    }

    /// Arms the next clock-aligned `AlignedDataCtrlr.TxEndedInterval` sample of `evse`; `keep`
    /// as for [`Self::arm_tx_ended_sample`].
    fn arm_tx_ended_aligned(&mut self, evse: u32, keep: bool) {
        let delay = if self.aligned_tx_ended_measurands().is_empty() {
            None
        } else {
            clock_aligned_delay(self.clock.now_utc(), self.aligned_tx_ended_interval())
                .and_then(|delay| delay.to_std().ok())
        };
        let key = TimerKey2::TxEndedAligned(evse);
        match delay {
            Some(delay) if keep => {
                self.timers.set_if_idle(key, delay);
            }
            Some(delay) => self.timers.set(key, delay),
            None => {
                self.timers.cancel(&key);
            }
        }
    }

    /// An intermediate sample for the `Ended` event of `evse` is due.
    pub(super) fn on_tx_ended_sample(&mut self, evse: u32) {
        if !self.tx.active.contains_key(&evse) {
            return;
        }
        self.settle_tx_meters();
        let sample = self.sample_value(
            evse,
            &self.tx_measurands_at(evse, TxSampling::Ended),
            ReadingContext::SamplePeriodic,
            self.clock.now_utc(),
            self.sign_readings(false),
        );
        if let (Some(sample), Some(runtime)) = (sample, self.tx.runtime.get_mut(&evse)) {
            runtime.ended.push(sample);
            self.mark_dirty();
        }
        self.arm_tx_ended_sample(evse, false);
    }

    /// A clock-aligned sample for the `Ended` event of `evse` is due. It is stamped with the
    /// nearest boundary, so a timer that fires a little early or late keeps the spacing.
    pub(super) fn on_tx_ended_aligned(&mut self, evse: u32) {
        if !self.tx.active.contains_key(&evse) {
            return;
        }
        self.settle_tx_meters();
        let at = nearest_boundary(self.clock.now_utc(), self.aligned_tx_ended_interval());
        let sample = self.sample_value(
            evse,
            &self.aligned_tx_ended_measurands(),
            ReadingContext::SampleClock,
            at,
            self.sign_readings(true),
        );
        if let (Some(sample), Some(runtime)) = (sample, self.tx.runtime.get_mut(&evse)) {
            runtime.ended_aligned.push(sample);
            self.mark_dirty();
        }
        self.arm_tx_ended_aligned(evse, false);
    }

    /// Sends `MeterValues` outside a transaction for `evse` (every EVSE for `None`); never
    /// queued offline. Used by `Command2::AdvanceMeter` without a transaction and by
    /// `TriggerMessage(MeterValues)`.
    pub(super) fn send_meter_values(&mut self, evse: Option<u32>, origin: Origin2) {
        self.settle_tx_meters();
        let ids: Vec<u32> = match evse {
            Some(id) if self.evse(id).is_some() => vec![id],
            Some(_) => Vec::new(),
            None => self.evses.iter().map(|e| e.id).collect(),
        };
        let mut measurands = self.aligned_measurands();
        if measurands.is_empty() {
            measurands = self.tx_updated_measurands();
        }
        if measurands.is_empty() {
            measurands = vec![Measurand::EnergyActiveImportRegister];
        }
        let context = if origin == Origin2::Triggered {
            ReadingContext::Trigger
        } else {
            ReadingContext::Other
        };
        let now = self.clock.now_utc();
        for id in ids {
            let Some(sample) =
                self.sample_value(id, &measurands, context, now, self.sign_readings(false))
            else {
                continue;
            };
            let request = MeterValuesRequest {
                evse_id: i32::try_from(id).unwrap_or(i32::MAX),
                meter_value: vec![sample],
                custom_data: None,
            };
            let Ok(payload) = serde_json::to_value(&request) else {
                continue;
            };
            // A refused or failed CALL is already logged by the call engine.
            self.call_raw(origin, "MeterValues", payload, true, Box::new(|_, _| {}));
        }
    }

    // ----- events ----------------------------------------------------------------------

    /// Builds the next event of the transaction on `evse`, merging the optional fields, and
    /// takes the next `seqNo`. `None` when there is no transaction.
    #[allow(
        clippy::too_many_lines,
        reason = "assigns sequence and once-only fields together"
    )]
    fn build_event(
        &mut self,
        evse: u32,
        kind: TransactionEventKind,
        trigger: TriggerReason,
        extra: EventExtra,
    ) -> Option<QueuedEvent> {
        let now = self.clock.now_utc();
        let offline = self.link.conn.is_none();
        let mut meter = extra.meter;
        if meter.is_empty()
            && kind == TransactionEventKind::Updated
            && trigger == TriggerReason::Trigger
        {
            meter.extend(self.sample_value(
                evse,
                &self.tx_measurands_at(evse, TxSampling::Updated),
                ReadingContext::Trigger,
                now,
                self.sign_updated_readings(false),
            ));
        }
        // H01.FR.15: the event after a reservation was used names it.
        let reservation_id = self.take_reservation_claim(evse);
        let running_cost = self.tariff_enabled("RunningCost");
        // Q01.FR.02: the EVCCID of an ISO 15118-20 EV goes with the token, on the wire only.
        let evccid = self.iso_token_info(evse);
        let tx = self.tx.active.get_mut(&evse)?;
        let seq_no = tx.next_seq_no;
        tx.next_seq_no = tx.next_seq_no.saturating_add(1);
        let first_with_evse = !tx.evse_sent && tx.ev_connected;
        if first_with_evse {
            tx.evse_sent = true;
            if let Some(begin) = tx.begin_sample.take() {
                meter.insert(0, begin);
            }
        }
        // E01.FR.16 sends `evse` once; a triggered event repeats it, since a trigger without
        // `evse` covers every EVSE (F06.FR.11) and the CSMS has to tell the events apart.
        let include_evse =
            first_with_evse || (trigger == TriggerReason::Trigger && tx.ev_connected);
        let evccid = evccid.filter(|_| extra.id_token.is_none());
        let id_token = extra
            .id_token
            .or_else(|| tx.token.clone().filter(|_| tx.authorized && !tx.token_sent));
        if id_token.is_some() {
            tx.token_sent = true;
        }
        // C18.FR.06, C25.FR.04-06: the event that carries a payment token carries its limit.
        let payment_limit = self.payment.on_event_built(
            tx,
            kind,
            id_token.as_ref(),
            extra.transaction_limit.as_ref(),
        );
        let remote_start_id = extra
            .remote_start_id
            .or_else(|| tx.remote_start_id.filter(|_| !tx.remote_sent));
        if remote_start_id.is_some() {
            tx.remote_sent = true;
        }
        let charging_state = extra
            .charging_state
            .map(|state| {
                if kind == TransactionEventKind::Ended {
                    state
                } else {
                    ev_charging_state(&self.config, tx, state)
                }
            })
            .or_else(|| {
                (matches!(
                    kind,
                    TransactionEventKind::Started | TransactionEventKind::Ended
                ) || trigger == TriggerReason::Trigger)
                    .then_some(tx.charging_state)
            });
        let request = TransactionEventRequest {
            event_type: kind,
            meter_value: (!meter.is_empty()).then_some(meter),
            timestamp: if kind == TransactionEventKind::Started {
                tx.started_at
            } else {
                now
            },
            trigger_reason: trigger,
            seq_no,
            offline: offline.then_some(true),
            number_of_phases_used: None,
            cable_max_current: None,
            reservation_id,
            transaction_info: Transaction {
                transaction_id: tx.id.0.clone(),
                charging_state,
                time_spent_charging: None,
                stopped_reason: extra.stopped_reason,
                remote_start_id,
                custom_data: None,
            },
            evse: include_evse.then(|| WireEvse {
                id: i32::try_from(evse).unwrap_or(i32::MAX),
                connector_id: Some(1),
                custom_data: None,
            }),
            id_token: id_token.map(|token| {
                let mut wire = token.to_wire();
                if let Some(info) = evccid {
                    wire.additional_info.get_or_insert_with(Vec::new).push(info);
                }
                wire
            }),
            custom_data: None,
        };
        let mut payload = serde_json::to_value(&request).ok()?;
        if let Some(limit) = extra.transaction_limit.or(payment_limit) {
            payload
                .get_mut("transactionInfo")?
                .as_object_mut()?
                .insert("transactionLimit".to_owned(), limit.to_wire());
        }
        if let Some(mode) = extra.operation_mode {
            payload
                .get_mut("transactionInfo")?
                .as_object_mut()?
                .insert("operationMode".to_owned(), serde_json::Value::String(mode));
        }
        tx.write_tariff_fields(
            &mut payload,
            kind == TransactionEventKind::Ended,
            running_cost,
            trigger,
        );
        Some(QueuedEvent {
            payload,
            evse,
            transaction_id: tx.id.0.clone(),
            kind,
            seq_no,
            attempts: 0,
            offline,
        })
    }

    /// Generates a `TransactionEvent` for the transaction on `evse` and queues it. An
    /// `Updated` event with trigger `Trigger` and no meter data gets the latest values.
    pub(super) fn tx_event(
        &mut self,
        evse: u32,
        kind: TransactionEventKind,
        trigger: TriggerReason,
        extra: EventExtra,
    ) {
        self.settle_tx_meters();
        self.emit_tx_event(evse, kind, trigger, extra);
    }

    fn emit_tx_event(
        &mut self,
        evse: u32,
        kind: TransactionEventKind,
        trigger: TriggerReason,
        extra: EventExtra,
    ) {
        match self.build_event(evse, kind, trigger, extra) {
            Some(event) => self.queue_push(event),
            None => self.log(
                LogLevel::Warn,
                format!("no transaction on EVSE {evse}: TransactionEvent not generated"),
            ),
        }
        // ISO 15118: the EV hands over its charging needs once the token went out.
        self.iso_after_tx_event(evse);
        self.sync_tx_snapshot();
    }

    // ----- start -----------------------------------------------------------------------

    /// Starts a transaction on `evse` now, whatever the start points say. The `Started`
    /// event is followed by `Updated`/`ChargingStateChanged` when the energy offer can start.
    #[allow(
        dead_code,
        reason = "kept for starting a transaction regardless of the start points; no caller yet"
    )]
    pub(super) fn begin_transaction(
        &mut self,
        evse: u32,
        spec: StartSpec,
    ) -> Result<TxId2, StationError> {
        self.begin_inner(evse, spec, None, AuthorizationTariff::Default)
    }

    /// OCPP 2.1 battery swap (S04.FR.01-03): the charging transaction of a battery that was
    /// put into slot `evse` (the connector is already occupied). It starts with
    /// `CablePluggedIn`, `EVConnected` and `token`, whatever the start points say.
    pub(super) fn begin_battery_transaction(
        &mut self,
        evse: u32,
        token: IdTokenRef,
        battery: crate::config::EvConfig,
    ) -> Result<TxId2, StationError> {
        self.tx.battery_start = Some(battery);
        let spec = StartSpec {
            token: Some(token),
            remote_start_id: None,
            trigger: TriggerReason::CablePluggedIn,
            authorized: true,
        };
        let result = self.begin_inner(evse, spec, None, AuthorizationTariff::Default);
        self.tx.battery_start = None;
        result
    }

    /// The SoC of the swap battery charging on `evse`, in whole percent.
    pub(super) fn battery_tx_soc(&self, evse: u32) -> Option<u8> {
        self.active_tx(evse)
            .filter(|tx| tx.battery.is_some())
            .and_then(|tx| ev_charge(&self.config, tx))
            .map(EvCharge::reported_soc)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "transaction initialization and its Started event share the initial state"
    )]
    fn begin_inner(
        &mut self,
        evse: u32,
        spec: StartSpec,
        initial: Option<ChargingState>,
        offered_tariff: AuthorizationTariff,
    ) -> Result<TxId2, StationError> {
        if self.evse(evse).is_none() {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        }
        if self.tx.active.contains_key(&evse) {
            return Err(StationError::InvalidState {
                connector: None,
                reason: format!("a transaction is already running on EVSE {evse}"),
            });
        }
        if self.queue_full() {
            return Err(queue_full_error());
        }
        self.settle_tx_meters();
        let now = self.clock.now_utc();
        let connected = self.evse_connected(evse);
        // E01.FR.04: obtain the signed reading before allocating a transaction or
        // consuming the authorization. A signing failure cannot open the power path.
        let signed_start = if spec.trigger == TriggerReason::SignedDataReceived {
            let reading = self.sample_value(
                evse,
                &[Measurand::EnergyActiveImportRegister],
                ReadingContext::TransactionBegin,
                now,
                true,
            );
            if reading.is_none() {
                self.unlock_cable(evse);
                return Err(StationError::InvalidState {
                    connector: None,
                    reason: format!("EVSE {evse}: no signed start reading"),
                });
            }
            reading
        } else {
            None
        };
        let id = TxId2(Uuid::new_v4().hyphenated().to_string());
        let register = self.tx.meters.entry(evse).or_default().register_wh;
        let state = initial.unwrap_or(if connected {
            ChargingState::EvConnected
        } else {
            ChargingState::Idle
        });
        self.sc_tx_started(evse, &id.0, spec.remote_start_id);
        self.tx.groups.remove(&evse);
        self.tx.invalid_energy_caps.remove(&evse);
        self.tx.active.insert(
            evse,
            ActiveTx {
                id: id.clone(),
                evse,
                next_seq_no: 0,
                started_at: now,
                ready_at: (spec.authorized && connected).then_some(now),
                charging_state: state,
                token: spec.token,
                remote_start_id: spec.remote_start_id,
                remote_sent: false,
                authorized: spec.authorized,
                ev_connected: connected,
                evse_sent: false,
                begin_sample: None,
                ended_samples: TxRuntime::default(),
                token_sent: false,
                meter_start_wh: whole_wh(register),
                energy_wh: 0.0,
                limit: TransactionLimit2::default(),
                csms_limit: TransactionLimit2::default(),
                limit_reached: None,
                total_cost: None,
                cost_currency: None,
                tariff: None,
                priority_charging: false,
                iso15118: None,
                export_wh: 0.0,
                operation_mode: None,
                battery: self.tx.battery_start.take(),
            },
        );
        if spec.authorized {
            self.associate_tariff(evse, offered_tariff);
        }
        self.drop_pending_authorization(evse);
        let started = self.tx_measurands_at(evse, TxSampling::Started);
        let sign = self.sign_started_readings();
        let begin = signed_start
            .filter(|_| sign && started == [Measurand::EnergyActiveImportRegister])
            .or_else(|| {
                self.sample_value(evse, &started, ReadingContext::TransactionBegin, now, sign)
            });
        if let Some(tx) = self.tx.active.get_mut(&evse) {
            tx.begin_sample = begin;
        }
        let ended_begin = self.sample_value(
            evse,
            &self.tx_measurands_at(evse, TxSampling::Ended),
            ReadingContext::TransactionBegin,
            now,
            self.sign_readings(false),
        );
        self.tx.runtime.insert(
            evse,
            TxRuntime {
                ended_begin,
                ..TxRuntime::default()
            },
        );
        if connected {
            self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
        } else if spec.authorized {
            self.timers.set(
                TimerKey2::EvConnectTimeout(evse),
                self.ev_connection_timeout(),
            );
        }
        self.arm_periodic(evse);
        self.arm_tx_ended_sample(evse, false);
        self.arm_tx_ended_aligned(evse, false);
        self.rearm_meter_timers();
        self.tx_event(
            evse,
            TransactionEventKind::Started,
            if spec.trigger == TriggerReason::SignedDataReceived && spec.remote_start_id.is_some() {
                TriggerReason::RemoteStart
            } else {
                spec.trigger
            },
            EventExtra {
                charging_state: Some(state),
                ..EventExtra::default()
            },
        );
        self.maybe_start_energy(evse);
        Ok(id)
    }

    /// An EV may signal that it is not ready before the connector is inserted (E03).
    /// It can resume its own suspension, but cannot lift a suspension imposed by the EVSE.
    pub(super) fn set_ev_ready(&mut self, evse: u32, ready: bool) -> Result<(), StationError> {
        let Some(unit) = self.evse_mut(evse) else {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        };
        unit.ev_ready = ready;
        self.sync_evse_snapshot();
        if !self.connector_ready(evse) {
            return Ok(());
        }
        match self.active_tx(evse).map(|tx| tx.charging_state) {
            None if ready && self.tx.pending.contains_key(&evse) => self.on_ev_connected(evse),
            Some(ChargingState::Charging) if !ready => self.set_charging_state_internal(
                evse,
                ChargingState::SuspendedEv,
                TriggerReason::ChargingStateChanged,
            ),
            Some(ChargingState::SuspendedEv) if ready => self.set_charging_state_internal(
                evse,
                ChargingState::Charging,
                TriggerReason::ChargingStateChanged,
            ),
            _ => {}
        }
        Ok(())
    }

    /// The first energy offer moves the state to `Charging` or `SuspendedEV`.
    fn maybe_start_energy(&mut self, evse: u32) {
        let ready = self.tx.active.get(&evse).is_some_and(|tx| {
            tx.charging_state == ChargingState::EvConnected && tx.authorized && tx.ev_connected
        }) && self.connector_ready(evse);
        if ready {
            let state = if self.evse(evse).is_some_and(|e| e.ev_ready) {
                ChargingState::Charging
            } else {
                ChargingState::SuspendedEv
            };
            self.set_charging_state_internal(evse, state, TriggerReason::ChargingStateChanged);
        }
    }

    /// Authorization decided `token` is valid on `evse`. Starts the transaction when this
    /// reaches a start point, adds the token to the running one (an event with `idToken`), or
    /// keeps the authorization until the EV connects and arms `EvConnectTimeout`. The
    /// authorization module never evaluates start or stop points itself.
    ///
    /// The event carries `trigger`; when the start point is reached by this authorization the
    /// `Started` event carries it too. An energy offer that starts as a result follows in a
    /// separate `ChargingStateChanged` event.
    pub(super) fn on_authorized_with_tariff(
        &mut self,
        evse: u32,
        token: IdTokenRef,
        remote_start_id: Option<i32>,
        trigger: TriggerReason,
        offered_tariff: AuthorizationTariff,
    ) -> Result<(), StationError> {
        if self.evse(evse).is_none() {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        }
        if !self.tx.active.contains_key(&evse) && self.queue_full() {
            return Err(queue_full_error());
        }
        if self.retained_cable(evse).is_some() && self.authorized_token(evse).is_none() {
            return Err(StationError::InvalidState {
                connector: None,
                reason: format!("EVSE {evse}: present the original token to unlock the cable"),
            });
        }
        if self.evse_connected(evse) && !self.lock_cable(evse) {
            self.reservation_release_claim(evse);
            self.forget_driver_tariff(&token);
            return Ok(());
        }
        self.settle_tx_meters();
        if let Some(tx) = self.tx.active.get_mut(&evse) {
            if tx.authorized {
                return Ok(());
            }
            tx.authorized = true;
            tx.token = Some(token);
            tx.token_sent = false;
            let connected = tx.ev_connected;
            if connected {
                tx.ready_at.get_or_insert_with(|| self.clock.now_utc());
            }
            if remote_start_id.is_some() {
                tx.remote_start_id = remote_start_id;
                tx.remote_sent = false;
                let tx_id = tx.id.0.clone();
                self.sc_tx_started(evse, &tx_id, remote_start_id);
            }
            if !connected {
                self.timers.set(
                    TimerKey2::EvConnectTimeout(evse),
                    self.ev_connection_timeout(),
                );
            }
            self.associate_tariff(evse, offered_tariff);
            self.tx_event(
                evse,
                TransactionEventKind::Updated,
                trigger,
                EventExtra::default(),
            );
            self.maybe_start_energy(evse);
            return Ok(());
        }
        let connected = self.evse_connected(evse);
        let can_charge = connected && self.connector_ready(evse);
        // An EVSE that is held or inoperative reaches no start point; the authorization waits.
        let reached = if self.evse_operative(evse) {
            start_reached(
                &self.tx_start_points(),
                self.start_state(evse, connected, true, can_charge),
            )
        } else {
            None
        };
        if let Some(reached) = reached {
            let (trigger, initial) = reached.event(trigger);
            self.begin_inner(
                evse,
                StartSpec {
                    token: Some(token),
                    remote_start_id,
                    trigger,
                    authorized: true,
                },
                initial,
                offered_tariff,
            )?;
        } else {
            self.remember_pending_authorization(evse, &token, remote_start_id, offered_tariff);
            if !connected {
                self.timers.set(
                    TimerKey2::EvConnectTimeout(evse),
                    self.ev_connection_timeout(),
                );
            }
        }
        Ok(())
    }

    fn remember_pending_authorization(
        &mut self,
        evse: u32,
        token: &IdTokenRef,
        remote_start_id: Option<i32>,
        offered_tariff: AuthorizationTariff,
    ) {
        let connect_by = chrono::Duration::from_std(self.ev_connection_timeout())
            .ok()
            .and_then(|delay| self.clock.now_utc().checked_add_signed(delay));
        let pending = PendingAuth {
            token: token.clone(),
            connect_by,
            remote_start_id,
            offered_tariff,
            group: None,
        };
        if let Some(previous) = self.tx.pending.insert(evse, pending) {
            if &previous.token != token {
                self.forget_driver_tariff(&previous.token);
            }
            if let Some(id) = previous.remote_start_id
                && Some(id) != remote_start_id
            {
                self.sc_forget_pending(evse, id);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn on_authorized(
        &mut self,
        evse: u32,
        token: IdTokenRef,
        remote_start_id: Option<i32>,
        trigger: TriggerReason,
    ) -> Result<(), StationError> {
        self.on_authorized_with_tariff(
            evse,
            token,
            remote_start_id,
            trigger,
            AuthorizationTariff::Default,
        )
    }

    /// An EV was plugged in on `evse`.
    ///
    /// Without a transaction this starts one when `EVConnected` is a start point, or when the
    /// token that was accepted earlier completes another start point (`CablePluggedIn`). A
    /// running transaction gets an `Updated` event with `CablePluggedIn` and the `evse` field.
    pub(super) fn on_ev_connected(&mut self, evse: u32) {
        self.settle_tx_meters();
        if self.authorized_token(evse).is_some()
            && !self.lock_cable(evse)
            && self.drop_pending_authorization(evse)
        {
            self.reservation_release_claim(evse);
        }
        if let Some(tx) = self.tx.active.get_mut(&evse) {
            self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
            tx.ev_connected = true;
            if tx.authorized {
                tx.ready_at.get_or_insert_with(|| self.clock.now_utc());
            }
            tx.evse_sent = false;
            let state = if tx.limit_reached.is_some() {
                ChargingState::SuspendedEvse
            } else {
                ChargingState::EvConnected
            };
            let state = ev_charging_state(&self.config, tx, state);
            tx.charging_state = state;
            self.tx_event(
                evse,
                TransactionEventKind::Updated,
                TriggerReason::CablePluggedIn,
                EventExtra {
                    charging_state: Some(state),
                    ..EventExtra::default()
                },
            );
            self.maybe_start_energy(evse);
            return;
        }
        let pending = self.tx.pending.get(&evse).cloned();
        let authorized = pending.is_some();
        let can_charge = authorized && self.connector_ready(evse);
        // An EVSE that is held or inoperative reaches no start point.
        let reached = if self.evse_operative(evse) {
            start_reached(
                &self.tx_start_points(),
                self.start_state(evse, true, authorized, can_charge),
            )
        } else {
            None
        };
        let Some(reached) = reached else {
            // A connected EV can wait for energy transfer past EVConnectionTimeOut.
            if !authorized || self.evse_connected(evse) {
                self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
            }
            return;
        };
        self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
        let (trigger, initial) = reached.event(TriggerReason::CablePluggedIn);
        let (token, remote_start_id, group, offered_tariff) = match pending {
            Some(pending) => (
                Some(pending.token),
                pending.remote_start_id,
                pending.group,
                pending.offered_tariff,
            ),
            None => (None, None, None, AuthorizationTariff::Default),
        };
        // F02.FR.21: the first event after a RequestStartTransaction says RemoteStart.
        let trigger = if remote_start_id.is_some() && reached != Reached::Signed {
            TriggerReason::RemoteStart
        } else {
            trigger
        };
        let spec = StartSpec {
            token,
            remote_start_id,
            trigger,
            authorized,
        };
        match self.begin_inner(evse, spec, initial, offered_tariff) {
            Ok(_) => {
                if let Some(group) = group {
                    self.tx.groups.insert(evse, group);
                }
            }
            Err(error) => {
                // The connect timeout is cancelled, so a kept authorization would never expire.
                if self.drop_pending_authorization(evse) {
                    self.reservation_release_claim(evse);
                }
                self.log(LogLevel::Warn, format!("transaction not started: {error}"));
            }
        }
    }

    /// The start point conditions of `evse`, with the parking bay read from the EVSE.
    fn start_state(
        &self,
        evse: u32,
        connected: bool,
        authorized: bool,
        can_charge: bool,
    ) -> StartState {
        StartState {
            signing: self.sign_readings(false),
            ev_ready: self.evse(evse).is_some_and(|evse| evse.ev_ready),
            parked: self.bay_occupied(evse),
            connected,
            authorized,
            can_charge,
        }
    }

    /// An EV drove into the parking bay of `evse`. With the start point `ParkingBayOccupancy`
    /// a transaction starts with `EVDetected` (E01.FR.01), carrying a token that was accepted
    /// before.
    pub(super) fn on_bay_occupied(&mut self, evse: u32) {
        self.settle_tx_meters();
        if self.tx.active.contains_key(&evse)
            || !self.evse_operative(evse)
            || !self
                .tx_start_points()
                .contains(&StartStopPoint::ParkingBayOccupancy)
        {
            return;
        }
        let (token, remote_start_id, group, offered_tariff) = match self.tx.pending.get(&evse) {
            Some(pending) => (
                Some(pending.token.clone()),
                pending.remote_start_id,
                pending.group.clone(),
                pending.offered_tariff.clone(),
            ),
            None => (None, None, None, AuthorizationTariff::Default),
        };
        let spec = StartSpec {
            authorized: token.is_some(),
            token,
            remote_start_id,
            // F02.FR.21: the first event after a RequestStartTransaction says RemoteStart.
            trigger: if remote_start_id.is_some() {
                TriggerReason::RemoteStart
            } else {
                TriggerReason::EvDetected
            },
        };
        match self.begin_inner(evse, spec, None, offered_tariff) {
            Ok(_) => {
                if let Some(group) = group {
                    self.tx.groups.insert(evse, group);
                }
            }
            Err(error) => self.log(LogLevel::Warn, format!("transaction not started: {error}")),
        }
    }

    /// The EV left the parking bay of `evse`. With the stop point `ParkingBayOccupancy` the
    /// transaction ends with `EVDeparted` and reason `Local` (E06.FR.01).
    pub(super) fn on_bay_vacated(&mut self, evse: u32) {
        self.settle_tx_meters();
        if self.tx.active.contains_key(&evse)
            && self
                .tx_stop_points()
                .contains(&StartStopPoint::ParkingBayOccupancy)
        {
            self.finish(evse, StopReason::Local, TriggerReason::EvDeparted, None);
            self.after_model_change();
        }
    }

    /// The EV on `evse` was unplugged. With `StopTxOnEVSideDisconnect` or a stop point that the
    /// connection loss ends, the transaction ends (`EVCommunicationLost`, `EVDisconnected`);
    /// otherwise it continues with charging state `Idle` and resumes when the cable is
    /// plugged in again (E10).
    pub(super) fn on_ev_disconnected(&mut self, evse: u32) {
        self.settle_tx_meters();
        if self.stop_tx_on_ev_side_disconnect() && self.unlock_on_ev_side_disconnect() {
            self.unlock_cable(evse);
        } else {
            self.retain_cable(evse);
        }
        let Some(tx) = self.tx.active.get_mut(&evse) else {
            if self.drop_pending_authorization(evse) {
                self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
                self.reservation_release_claim(evse);
            }
            return;
        };
        tx.ev_connected = false;
        let charging = tx.charging_state == ChargingState::Charging;
        if disconnect_stops(
            &self.tx_stop_points(),
            self.stop_tx_on_ev_side_disconnect(),
            charging,
        ) {
            self.finish(
                evse,
                StopReason::EvDisconnected,
                TriggerReason::EvCommunicationLost,
                None,
            );
        } else {
            // No EV is connected: `Idle`, also for an EV that had reached its target.
            self.apply_charging_state(
                evse,
                ChargingState::Idle,
                TriggerReason::EvCommunicationLost,
                false,
            );
            // E10.FR.02 applies only to permanently attached cables.
            if !self.config.hardware.detachable_cable
                && self.tx.active.get(&evse).is_some_and(|tx| tx.authorized)
            {
                self.timers.set(
                    TimerKey2::EvConnectTimeout(evse),
                    self.ev_connection_timeout(),
                );
            }
        }
    }

    /// The EV did not connect in time on `evse`: a transaction that never had the EV ends
    /// with `EVConnectTimeout` and `Timeout` (E03.FR.05, F02.FR.07); one whose EV was
    /// unplugged is deauthorized (E10.FR.02); an authorization without a transaction is
    /// dropped.
    pub(super) fn on_ev_connect_timeout(&mut self, evse: u32) {
        self.settle_tx_meters();
        let tx = self.tx.active.get(&evse);
        // `evse` goes out as soon as an EV connects, so it marks an EV that was there.
        if tx.is_some_and(|tx| !tx.ev_connected && tx.evse_sent) {
            if self.config.hardware.detachable_cable {
                return;
            }
            self.deauthorize(
                evse,
                TriggerReason::EvConnectTimeout,
                StopReason::Timeout,
                None,
            );
            return;
        }
        let waiting = tx.is_some_and(|tx| !tx.ev_connected);
        if waiting {
            self.finish(
                evse,
                StopReason::Timeout,
                TriggerReason::EvConnectTimeout,
                None,
            );
        } else if self.drop_pending_authorization(evse) {
            self.reservation_authorization_timed_out(evse);
            self.log(
                LogLevel::Info,
                format!("EV did not connect to EVSE {evse} in time: authorization dropped"),
            );
        }
    }

    // ----- state changes ---------------------------------------------------------------

    /// Changes the charging state of the transaction on `evse` from inside the station and
    /// sends the event. When energy stops and `EnergyTransfer` is a stop point the transaction
    /// ends instead.
    pub(super) fn set_charging_state_internal(
        &mut self,
        evse: u32,
        state: ChargingState,
        trigger: TriggerReason,
    ) {
        self.settle_tx_meters();
        let target_reached = self.ev_charge(evse).is_some_and(EvCharge::target_reached);
        let (state, trigger) = match self.active_tx(evse) {
            Some(tx) if target_reached => full_state(tx, trigger),
            _ => (state, trigger),
        };
        if state == ChargingState::Charging
            && self
                .active_tx(evse)
                .is_some_and(|tx| tx.time_limit_reached(self.clock.now_utc()))
        {
            self.check_tx_limits(evse);
            return;
        }
        self.apply_charging_state(evse, state, trigger, target_reached);
    }

    fn apply_charging_state(
        &mut self,
        evse: u32,
        state: ChargingState,
        trigger: TriggerReason,
        target_reached: bool,
    ) {
        // C15.FR.07: energy left after an invalid token lets the EV charge without authorization.
        let energy_left = self.tx.invalid_energy_caps.contains_key(&evse);
        if state == ChargingState::Charging
            && (!self.evse_connected(evse)
                || !self.cable_secured(evse)
                || self.evse(evse).is_some_and(|e| !e.ev_ready))
        {
            return;
        }
        let Some(tx) = self.tx.active.get_mut(&evse) else {
            return;
        };
        if tx.charging_state == state
            || (state == ChargingState::Charging
                && ((!tx.authorized && !energy_left) || tx.limit_reached.is_some()))
        {
            return;
        }
        let was_charging = tx.charging_state == ChargingState::Charging;
        let ev_connected = tx.ev_connected;
        tx.charging_state = state;
        if was_charging
            && state != ChargingState::Charging
            && !target_reached
            && self
                .tx_stop_points()
                .contains(&StartStopPoint::EnergyTransfer)
        {
            let reason = if state == ChargingState::SuspendedEv {
                StopReason::StoppedByEv
            } else {
                StopReason::Other
            };
            self.finish(evse, reason, trigger, None);
            return;
        }
        let extra = EventExtra {
            charging_state: Some(state),
            ..EventExtra::default()
        };
        if target_reached {
            let meter = self.tx.meters.entry(evse).or_default();
            meter.charging = false;
            meter.idle = ev_connected;
            self.arm_tx_limit(evse);
            self.emit_tx_event(evse, TransactionEventKind::Updated, trigger, extra);
        } else {
            self.arm_tx_limit(evse);
            self.tx_event(evse, TransactionEventKind::Updated, trigger, extra);
        }
    }

    /// C15.FR.07: after the CSMS refused the token of the transaction on `evse` with
    /// `StopTxOnInvalidId` `false`, charging goes on while the transaction has delivered less
    /// than `MaxEnergyOnInvalidId`. Returns `false` when no energy is left.
    pub(super) fn allow_energy_on_invalid_id(&mut self, evse: u32) -> bool {
        self.settle_tx_meters();
        let cap = f64::from(self.max_energy_on_invalid_id());
        if !self.active_tx(evse).is_some_and(|tx| tx.energy_wh < cap) {
            return false;
        }
        self.tx.invalid_energy_caps.insert(evse, cap);
        self.arm_tx_limit(evse);
        self.log(
            LogLevel::Info,
            format!("EVSE {evse}: token refused, charging goes on up to {cap} Wh"),
        );
        true
    }

    /// Suspends charging on `evse` once the energy allowed after an invalid token is used up
    /// (C15.FR.06).
    pub(super) fn check_energy_on_invalid_id(&mut self, evse: u32) {
        let Some(&cap) = self.tx.invalid_energy_caps.get(&evse) else {
            return;
        };
        // The meter holds the energy at the cap, give or take rounding.
        if self
            .active_tx(evse)
            .is_some_and(|tx| tx.energy_wh + 1e-6 < cap)
        {
            return;
        }
        self.tx.invalid_energy_caps.remove(&evse);
        self.set_charging_state_internal(
            evse,
            ChargingState::SuspendedEvse,
            TriggerReason::ChargingStateChanged,
        );
    }

    /// `Command2::SetChargingState`.
    pub(super) fn cmd_set_charging_state(
        &mut self,
        evse: u32,
        state: ChargingState,
        reply: Reply2,
    ) {
        let result = if self.tx.active.contains_key(&evse) {
            self.set_charging_state_internal(evse, state, TriggerReason::ChargingStateChanged);
            Ok(Outcome2::Done)
        } else {
            Err(no_transaction(evse))
        };
        // The requester may have gone away; nothing to do about that.
        let _ = reply.send(result);
    }

    /// Authorization on `evse` ended (the token was presented again, or the CSMS reported it
    /// invalid). Ends the transaction when a stop point ends, otherwise sends an event with the
    /// token once more; drops a pending authorization that has no transaction yet.
    ///
    /// With `StopAuthorized` the stopping event carries the `idToken` of the transaction. In
    /// the event that does not end the transaction the charging state returns to
    /// `EVConnected`.
    pub(super) fn on_deauthorized(
        &mut self,
        evse: u32,
        trigger: TriggerReason,
        reason: StopReason,
    ) {
        self.deauthorize(evse, trigger, reason, None);
    }

    /// [`Self::on_deauthorized`] for a token that was presented to stop: with `StopAuthorized`
    /// the stopping event carries `presented` instead of the token of the transaction (a
    /// token of the same group, C09.FR.03).
    pub(super) fn on_stopped_by_token(&mut self, evse: u32, presented: IdTokenRef) {
        self.deauthorize(
            evse,
            TriggerReason::StopAuthorized,
            StopReason::Local,
            Some(presented),
        );
    }

    fn deauthorize(
        &mut self,
        evse: u32,
        trigger: TriggerReason,
        reason: StopReason,
        presented: Option<IdTokenRef>,
    ) {
        self.settle_tx_meters();
        self.cancel_remote_authorization(evse);
        let Some(tx) = self.tx.active.get(&evse) else {
            if self.drop_pending_authorization(evse) {
                self.reservation_release_claim(evse);
            }
            self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
            return;
        };
        if !tx.authorized {
            return;
        }
        let stop_token = (trigger == TriggerReason::StopAuthorized)
            .then(|| presented.or_else(|| tx.token.clone()))
            .flatten();
        if authorization_stops(&self.tx_stop_points(), tx.charging_state) {
            self.finish(evse, reason, trigger, stop_token);
        } else {
            self.stop_energy(evse, trigger, stop_token);
        }
    }

    /// `RequestStopTransaction` accepted for the transaction on `evse`: `Ended` when a stop
    /// point ends, otherwise `Updated` with `RemoteStop` and energy delivery stops (F03.FR.02,
    /// F03.FR.03).
    pub(super) fn remote_stop(&mut self, evse: u32) {
        self.settle_tx_meters();
        let Some(tx) = self.tx.active.get(&evse) else {
            return;
        };
        if authorization_stops(&self.tx_stop_points(), tx.charging_state) {
            self.finish(evse, StopReason::Remote, TriggerReason::RemoteStop, None);
        } else {
            self.stop_energy(evse, TriggerReason::RemoteStop, None);
        }
    }

    /// Ends the authorization of a transaction that keeps running: energy stops and the state
    /// returns to `EVConnected` (or `Idle` without an EV), reported in one event.
    fn stop_energy(&mut self, evse: u32, trigger: TriggerReason, token: Option<IdTokenRef>) {
        self.unlock_cable(evse);
        let Some(tx) = self.tx.active.get_mut(&evse) else {
            return;
        };
        let state = if tx.ev_connected {
            ChargingState::EvConnected
        } else {
            ChargingState::Idle
        };
        let state = ev_charging_state(&self.config, tx, state);
        tx.authorized = false;
        tx.charging_state = state;
        tx.limit = TransactionLimit2::default();
        tx.csms_limit = TransactionLimit2::default();
        tx.limit_reached = None;
        self.tx.groups.remove(&evse);
        self.tx.invalid_energy_caps.remove(&evse);
        self.tx_event(
            evse,
            TransactionEventKind::Updated,
            trigger,
            EventExtra {
                charging_state: Some(state),
                id_token: token,
                ..EventExtra::default()
            },
        );
    }

    /// A fault was injected on `evse`: the transaction ends (`AbnormalCondition`, `Other`)
    /// and a waiting authorization is dropped.
    pub(super) fn on_fault(&mut self, evse: u32) {
        self.settle_tx_meters();
        self.cancel_remote_authorization(evse);
        if self.drop_pending_authorization(evse) {
            self.reservation_release_claim(evse);
        }
        if self.tx.active.contains_key(&evse) {
            self.finish(
                evse,
                StopReason::Other,
                TriggerReason::AbnormalCondition,
                None,
            );
        }
    }

    // ----- end -------------------------------------------------------------------------

    /// Ends the transaction on `evse`.
    pub(super) fn end_transaction(
        &mut self,
        evse: u32,
        reason: StopReason,
        trigger: TriggerReason,
    ) -> Result<(), StationError> {
        self.end_with(evse, reason, trigger, None)
    }

    /// Ends the transaction after settling the meters, logging any error.
    fn finish(
        &mut self,
        evse: u32,
        reason: StopReason,
        trigger: TriggerReason,
        token: Option<IdTokenRef>,
    ) {
        if let Err(error) = self.end_with_settled_meters(evse, reason, trigger, token) {
            self.log(LogLevel::Warn, format!("transaction not ended: {error}"));
        }
    }

    fn end_with(
        &mut self,
        evse: u32,
        reason: StopReason,
        trigger: TriggerReason,
        token: Option<IdTokenRef>,
    ) -> Result<(), StationError> {
        if !self.tx.active.contains_key(&evse) {
            return Err(no_transaction(evse));
        }
        self.settle_tx_meters();
        self.end_with_settled_meters(evse, reason, trigger, token)
    }

    /// Ends the transaction and applies availability changes and resets waiting for idle.
    fn end_with_settled_meters(
        &mut self,
        evse: u32,
        reason: StopReason,
        trigger: TriggerReason,
        token: Option<IdTokenRef>,
    ) -> Result<(), StationError> {
        self.end_core(evse, reason, trigger, token, false)?;
        self.flush_now();
        self.on_transaction_ended(evse);
        self.reset_on_transaction_ended(evse);
        Ok(())
    }

    /// The meter values of the `Ended` event before the end sample: the begin sample (of the
    /// `TxEndedMeasurands`; none when that list is empty, E06.FR.11) and the intermediate
    /// samples, oldest first.
    fn ended_samples(&mut self, evse: u32) -> Vec<MeterValue> {
        let Some(runtime) = self.tx.runtime.get_mut(&evse) else {
            return Vec::new();
        };
        let mut meter: Vec<MeterValue> = runtime.ended_begin.take().into_iter().collect();
        let mut intermediate = std::mem::take(&mut runtime.ended.values);
        intermediate.append(&mut runtime.ended_aligned.values);
        // Stable, so equal timestamps keep the sampled before the aligned one.
        intermediate.sort_by_key(|value| value.timestamp);
        meter.append(&mut intermediate);
        meter
    }

    /// Generates the `Ended` event with the begin and end samples, removes the transaction and
    /// queues the event. With `quiet` nothing is written or sent (state restore).
    fn end_core(
        &mut self,
        evse: u32,
        reason: StopReason,
        trigger: TriggerReason,
        token: Option<IdTokenRef>,
        quiet: bool,
    ) -> Result<(), StationError> {
        if !self.tx.active.contains_key(&evse) {
            return Err(no_transaction(evse));
        }
        if trigger != TriggerReason::EvCommunicationLost || self.retained_cable(evse).is_none() {
            self.unlock_cable(evse);
        }
        let now = self.clock.now_utc();
        let mut meter = self.ended_samples(evse);
        meter.extend(self.sample_value(
            evse,
            &self.tx_measurands_at(evse, TxSampling::Ended),
            ReadingContext::TransactionEnd,
            now,
            self.sign_readings(false),
        ));
        let state = match self.tx.active.get_mut(&evse) {
            Some(tx) => {
                tx.charging_state = if tx.ev_connected {
                    ChargingState::EvConnected
                } else {
                    ChargingState::Idle
                };
                tx.charging_state
            }
            None => return Err(no_transaction(evse)),
        };
        let event = self.build_event(
            evse,
            TransactionEventKind::Ended,
            trigger,
            EventExtra {
                meter,
                id_token: token,
                stopped_reason: Some(reason),
                charging_state: Some(state),
                remote_start_id: None,
                transaction_limit: None,
                operation_mode: None,
            },
        );
        if let Some(soc) = self.battery_tx_soc(evse) {
            self.battery_charged_to(evse, soc);
        }
        // The transaction is gone before the queue is written, so a saved state never holds
        // both the transaction and its `Ended` event.
        if let Some(tx) = self.tx.active.remove(&evse) {
            self.record_ended_cost(evse, &tx, event.as_ref());
            if let Some(token) = tx
                .tariff
                .as_ref()
                .and_then(TransactionTariff::driver_binding)
                .map(|(token, _)| token)
                .or(tx.token.as_ref())
            {
                self.remove_ended_driver_tariff(token);
            }
            if tx.has_local_cost() && !quiet {
                self.set_tariff_problem(None);
            }
            // K01.FR.04: the profiles of the transaction end with it.
            self.sc_tx_ended(&tx.id.0);
            self.tx.stopped.push_back(tx.id.0);
            while self.tx.stopped.len() > STOPPED_HISTORY {
                self.tx.stopped.pop_front();
            }
        }
        self.tx.runtime.remove(&evse);
        self.drop_pending_authorization(evse);
        self.tx.groups.remove(&evse);
        self.tx.invalid_energy_caps.remove(&evse);
        if let Some(meter) = self.tx.meters.get_mut(&evse) {
            meter.charging = false;
            meter.idle = false;
        }
        self.timers.cancel(&TimerKey2::MeterPeriodic(evse));
        self.timers.cancel(&TimerKey2::TxEndedSample(evse));
        self.timers.cancel(&TimerKey2::TxEndedAligned(evse));
        self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
        self.timers.cancel(&TimerKey2::TxLimit(evse));
        self.timers.cancel(&TimerKey2::RunningCost(evse));
        self.sync_tx_snapshot();
        match event {
            Some(event) if quiet => self.queue_enqueue(event),
            Some(event) => self.queue_push(event),
            None => self.log(
                LogLevel::Warn,
                format!("EVSE {evse}: Ended event could not be generated"),
            ),
        }
        Ok(())
    }

    /// `Command2::StopTransaction`: a local stop. The trigger follows the reason.
    pub(super) fn cmd_stop_transaction(&mut self, evse: u32, reason: StopReason, reply: Reply2) {
        let result = self.stop_locally(evse, reason);
        // The requester may have gone away; nothing to do about that.
        let _ = reply.send(result.map(|()| Outcome2::Done));
    }

    /// The EVSEs with a running transaction, in id order.
    pub(super) fn active_tx_evses(&self) -> Vec<u32> {
        let mut evses: Vec<u32> = self.tx.active.keys().copied().collect();
        evses.sort_unstable();
        evses
    }

    /// Ends the transaction on `evse` for a master pass token (C16): `Ended` with
    /// `StopAuthorized` and `MasterPass`, whatever the stop points say.
    pub(super) fn end_by_master_pass(
        &mut self,
        evse: u32,
        token: IdTokenRef,
    ) -> Result<(), StationError> {
        self.end_with(
            evse,
            StopReason::MasterPass,
            TriggerReason::StopAuthorized,
            Some(token),
        )
    }

    fn stop_locally(&mut self, evse: u32, reason: StopReason) -> Result<(), StationError> {
        let Some(tx) = self.tx.active.get(&evse) else {
            return Err(no_transaction(evse));
        };
        let trigger = match reason {
            StopReason::Local => TriggerReason::StopAuthorized,
            StopReason::EvDisconnected => TriggerReason::EvCommunicationLost,
            StopReason::Remote => TriggerReason::RemoteStop,
            StopReason::DeAuthorized => TriggerReason::Deauthorized,
            StopReason::Timeout => TriggerReason::EvConnectTimeout,
            StopReason::ImmediateReset | StopReason::Reboot => TriggerReason::ResetCommand,
            _ => TriggerReason::AbnormalCondition,
        };
        let token = (trigger == TriggerReason::StopAuthorized)
            .then(|| tx.token.clone())
            .flatten();
        self.end_with(evse, reason, trigger, token)
    }

    // ----- meter commands --------------------------------------------------------------

    /// `Command2::AdvanceMeter`: adds to the register of `evse` (and to the running
    /// transaction). Without a transaction the new reading goes out as `MeterValues`.
    pub(super) fn cmd_advance_meter(&mut self, evse: u32, wh_delta: u64, reply: Reply2) {
        if self.evse(evse).is_none() {
            // The requester may have gone away; nothing to do about that.
            let _ = reply.send(Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            ))));
            return;
        }
        self.settle_tx_meters();
        let delta = wh_from(wh_delta);
        self.tx.meters.entry(evse).or_default().register_wh += delta;
        let in_transaction = match self.tx.active.get_mut(&evse) {
            Some(tx) => {
                tx.energy_wh += delta;
                tx.add_local_usage(delta, Duration::ZERO, Duration::ZERO);
                tx.refresh_local_cost();
                true
            }
            None => false,
        };
        self.sync_tx_snapshot();
        let _ = reply.send(Ok(Outcome2::Done));
        // The register and the delivered energy are part of the state a restart keeps.
        self.mark_dirty();
        if !in_transaction {
            self.send_meter_values(Some(evse), Origin2::Station);
        }
    }

    /// `Command2::SampleMeter`: one meter sample as the periodic timer would take it. Inside a
    /// transaction it is an `Updated` event with trigger reason `MeterValuePeriodic`, outside
    /// one a `MeterValues`. The periodic timer keeps its schedule.
    pub(super) fn cmd_sample_meter(&mut self, evse: u32, reply: Reply2) {
        if self.evse(evse).is_none() {
            // The requester may have gone away; nothing to do about that.
            let _ = reply.send(Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            ))));
            return;
        }
        let _ = reply.send(Ok(Outcome2::Done));
        if self.tx.active.contains_key(&evse) {
            self.on_meter_periodic(evse);
        } else {
            self.send_meter_values(Some(evse), Origin2::Station);
        }
    }

    // ----- persistence -----------------------------------------------------------------

    /// Active transactions and the ids of the last stopped ones, for the state file.
    pub(super) fn tx_persist(&self) -> TxPersist {
        TxPersist {
            active: self
                .tx
                .active
                .values()
                .cloned()
                .map(|mut tx| {
                    if let Some(runtime) = self.tx.runtime.get(&tx.evse) {
                        tx.ended_samples = runtime.clone();
                    }
                    tx
                })
                .collect(),
            stopped_ids: self.tx.stopped.iter().cloned().collect(),
            meters: self
                .tx
                .meters
                .iter()
                .map(|(evse, meter)| (*evse, meter.register_wh))
                .collect(),
            export_meters: self
                .tx
                .meters
                .iter()
                .filter(|(_, meter)| meter.export_wh > 0.0)
                .map(|(evse, meter)| (*evse, meter.export_wh))
                .collect(),
        }
    }

    /// B13: transactions suspended by a reset wait for its accepted boot. E17 resumes other
    /// transactions after a short interruption when enabled. Otherwise, the EV counts as
    /// disconnected and transactions end with `PowerLoss`.
    pub(super) fn tx_restore(&mut self, tx: TxPersist, saved_at: Option<DateTime<Utc>>) {
        let timeout = self.tx_resumption_timeout();
        let resume = self.protocol() == Protocol::V21
            && timeout > 0
            && saved_at.is_some_and(|saved| {
                let interruption = self.clock.now_utc() - saved;
                interruption >= chrono::Duration::zero()
                    && interruption <= chrono::Duration::seconds(i64::from(timeout))
            });
        let skip = tx.stopped_ids.len().saturating_sub(STOPPED_HISTORY);
        self.tx.stopped = tx.stopped_ids.into_iter().skip(skip).collect();
        let mut restored_registers = Vec::new();
        for (evse, register) in tx.meters {
            if self.evse(evse).is_some() && register.is_finite() && register >= 0.0 {
                self.tx.meters.entry(evse).or_default().register_wh = register;
                restored_registers.push(evse);
            }
        }
        for (evse, register) in tx.export_meters {
            if self.evse(evse).is_some() && register.is_finite() && register >= 0.0 {
                self.tx.meters.entry(evse).or_default().export_wh = register;
            }
        }
        for mut active in tx.active {
            let evse = active.evse;
            if self.protocol() != Protocol::V21 && active.tariff.take().is_some() {
                active.total_cost = None;
            }
            if active.total_cost.is_none() {
                active.cost_currency = None;
            }
            if self.tx.active.contains_key(&evse) {
                continue;
            }
            if !restored_registers.contains(&evse) {
                // A file from before the registers were stored.
                self.tx.meters.entry(evse).or_default().register_wh =
                    wh_from(active.meter_start_wh) + active.energy_wh;
            }
            let reset_resume = self
                .reset
                .as_ref()
                .is_some_and(|plan| plan.resumes_transaction(evse, &active.id, true));
            if (reset_resume || resume) && self.evse(evse).is_some() {
                self.restore_running_tx(active, reset_resume);
                continue;
            }
            active.ev_connected = false;
            self.tx.runtime.insert(evse, active.take_runtime());
            self.tx.active.insert(evse, active);
            if let Err(error) = self.end_core(
                evse,
                StopReason::PowerLoss,
                TriggerReason::AbnormalCondition,
                None,
                true,
            ) {
                self.log(
                    LogLevel::Warn,
                    format!("restored transaction not ended: {error}"),
                );
            }
        }
        self.release_restored_requests();
        if resume || !self.tx.active.is_empty() {
            self.account_all_statuses();
            self.sync_evse_snapshot();
            self.settle_tx_meters();
        }
        self.sync_tx_snapshot();
    }

    fn restore_running_tx(&mut self, mut tx: ActiveTx, reset_resume: bool) {
        let evse = tx.evse;
        if self.config.hardware.basic_profile {
            tx.priority_charging = false;
        }
        if let Some(iso) = tx.iso15118.as_mut() {
            iso.resume_unanswered();
        }
        if tx.ev_connected {
            if let Some(evse) = self.evse_mut(evse) {
                for connector in &mut evse.connectors {
                    connector.ev_connected = true;
                    if let Some(cable) = &mut connector.socket_cable {
                        *cable = if tx.authorized {
                            super::SocketCable::Locked
                        } else {
                            super::SocketCable::Unlocked
                        };
                    }
                }
            }
        } else {
            tx.charging_state = ChargingState::Idle;
            if tx.authorized && tx.evse_sent && self.config.hardware.detachable_cable {
                if let Some(c) = self.evse_mut(evse).and_then(|e| e.connectors.first_mut()) {
                    c.socket_cable = Some(super::SocketCable::Locked);
                    c.retained_by.clone_from(&tx.token);
                }
            } else if tx.authorized {
                self.timers.set(
                    TimerKey2::EvConnectTimeout(evse),
                    self.ev_connection_timeout(),
                );
            }
        }
        let time_limit_reached = tx.time_limit_reached(self.clock.now_utc());
        if !reset_resume {
            tx.charging_state = self.resumed_charging_state(&tx, tx.charging_state);
        }
        tx.charging_state = ev_charging_state(&self.config, &tx, tx.charging_state);
        let charging_state = Some(tx.charging_state);
        self.tx.runtime.insert(evse, tx.take_runtime());
        self.tx.active.insert(evse, tx);
        self.arm_running_cost(evse);
        if reset_resume {
            return;
        }
        if let Some(event) = self.build_event(
            evse,
            TransactionEventKind::Updated,
            TriggerReason::TxResumed,
            EventExtra {
                charging_state,
                ..EventExtra::default()
            },
        ) {
            self.queue_enqueue(event);
        }
        if time_limit_reached {
            self.evaluate_tx_limits(evse, false, true);
        }
    }

    /// Applies energy transfer restrictions to the state selected for resumption.
    pub(super) fn resumed_charging_state(
        &self,
        tx: &ActiveTx,
        previous: ChargingState,
    ) -> ChargingState {
        if !tx.ev_connected {
            ChargingState::Idle
        } else if ev_charge(&self.config, tx).is_some_and(EvCharge::target_reached) {
            full_state(tx, TriggerReason::ChargingStateChanged).0
        } else if !tx.authorized && previous == ChargingState::Charging {
            ChargingState::EvConnected
        } else if tx.limit_reached.is_some()
            || tx.time_limit_reached(self.clock.now_utc())
            || (previous == ChargingState::Charging
                && (!self.tx_allow_energy_transfer_resumption() || !self.connector_ready(tx.evse)))
        {
            ChargingState::SuspendedEvse
        } else if previous == ChargingState::Charging
            && self.evse(tx.evse).is_some_and(|evse| !evse.ev_ready)
        {
            ChargingState::SuspendedEv
        } else {
            previous
        }
    }

    /// Power changes during a reset do not evaluate the transaction's stop points.
    pub(super) fn tx_reset_update(
        &mut self,
        evse: u32,
        state: ChargingState,
        trigger: TriggerReason,
    ) {
        self.settle_tx_meters();
        let Some(tx) = self.tx.active.get_mut(&evse) else {
            return;
        };
        let state = ev_charging_state(&self.config, tx, state);
        tx.charging_state = state;
        self.tx_event(
            evse,
            TransactionEventKind::Updated,
            trigger,
            EventExtra {
                charging_state: Some(state),
                ..EventExtra::default()
            },
        );
    }
}

fn ev_charge(config: &StationConfig, tx: &ActiveTx) -> Option<EvCharge> {
    let mut ev = tx.battery.or(config.ev)?;
    // K20.FR.01: the target the EV announced last.
    if let Some(target) = tx.iso15118.as_ref().and_then(|iso| iso.target_soc) {
        ev.target_soc = target;
    }
    // OCPP 2.1 V2X: the battery keeps the import minus the export.
    Some(EvCharge::new(
        ev,
        f64::from(config.nominal_power_w),
        tx.energy_wh - tx.export_wh,
    ))
}

/// The state and trigger once the battery of `tx` is full: the EV stops itself
/// (`SuspendedEV`); a battery swap station suspends the slot at `MaxSoc` with
/// `EnergyLimitReached` (S04.FR.06).
fn full_state(tx: &ActiveTx, trigger: TriggerReason) -> (ChargingState, TriggerReason) {
    if tx.battery.is_some() {
        (
            ChargingState::SuspendedEvse,
            TriggerReason::EnergyLimitReached,
        )
    } else {
        (ChargingState::SuspendedEv, trigger)
    }
}

fn ev_charging_state(config: &StationConfig, tx: &ActiveTx, state: ChargingState) -> ChargingState {
    if ev_charge(config, tx).is_some_and(EvCharge::target_reached) {
        full_state(tx, TriggerReason::ChargingStateChanged).0
    } else {
        state
    }
}

/// The error for a transaction that cannot start because the event queue is full.
fn queue_full_error() -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: "the transaction event queue is full".to_owned(),
    }
}

/// The error for a command that needs a transaction on `evse`.
fn no_transaction(evse: u32) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: format!("no transaction is running on EVSE {evse}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Value, json};
    use tokio::sync::{broadcast, mpsc, oneshot};

    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::config::StationConfig;
    use crate::ocpp::Protocol;
    use crate::ocpp::v2::types::{Component, IdTokenType, Variable};

    /// A station without a connection and without persistence: every event is queued offline.
    fn actor() -> Station2Actor {
        station(false)
    }

    fn station(detachable_cable: bool) -> Station2Actor {
        let mut config = StationConfig::new("ws://127.0.0.1:1")
            .with_connectors(2)
            .without_persistence();
        config.hardware.detachable_cable = detachable_cable;
        config.protocol = Protocol::V201;
        let (_commands, receiver) = mpsc::channel(4);
        let (events, _) = broadcast::channel(64);
        Station2Actor::new(
            config,
            Arc::new(ManualClock::new(Utc::now())),
            receiver,
            events,
            None,
        )
        .0
    }

    fn token(id: &str) -> IdTokenRef {
        IdTokenRef::new(id, IdTokenType::Local)
    }

    fn set_var(actor: &mut Station2Actor, component: &str, variable: &str, value: &str) {
        let component = Component {
            evse: None,
            name: component.to_owned(),
            instance: None,
            custom_data: None,
        };
        let variable = Variable {
            name: variable.to_owned(),
            instance: None,
            custom_data: None,
        };
        actor
            .dm
            .set_value(&component, &variable, None, value)
            .expect("variable accepted");
    }

    fn plug(actor: &mut Station2Actor, evse: u32) {
        let (reply, _answer) = oneshot::channel();
        actor.cmd_plug_in(evse, reply);
    }

    fn unplug(actor: &mut Station2Actor, evse: u32) {
        let (reply, _answer) = oneshot::channel();
        actor.cmd_unplug(evse, reply);
    }

    fn park(actor: &mut Station2Actor, evse: u32, occupied: bool) {
        let (reply, _answer) = oneshot::channel();
        actor.cmd_park(evse, occupied, reply);
    }

    #[tokio::test]
    async fn socket_stays_occupied_until_the_station_end_is_removed() {
        let mut a = station(true);
        set_var(&mut a, "OCPPCommCtrlr", "UnlockOnEVSideDisconnect", "true");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        unplug(&mut a, 1);
        assert!(a.active_tx(1).is_none());
        assert_eq!(a.connector_status_text(1, 1), Some("Occupied"));
        assert_eq!(a.connector_status_text(2, 1), Some("Available"));
        let event = payloads(&a).pop().unwrap();
        assert_eq!(event["triggerReason"], "EVCommunicationLost");
        assert_eq!(event["transactionInfo"]["chargingState"], "Idle");
        a.unplug_station(1).unwrap();
        assert_eq!(a.connector_status_text(1, 1), Some("Available"));
        assert!(a.unplug_station(1).is_err());
    }

    #[tokio::test]
    async fn socket_retains_the_cable_for_the_original_driver() {
        let mut a = station(true);
        set_var(&mut a, "OCPPCommCtrlr", "UnlockOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        assert!(a.unplug_station(1).is_err());
        unplug(&mut a, 1);
        assert!(a.active_tx(1).is_none());
        assert!(a.unplug_station(1).is_err());
        plug(&mut a, 1);
        unplug(&mut a, 1);
        assert_eq!(a.retained_cable(1), Some(&token("TAG")));
        assert!(!a.present_unlock_token(None, &token("OTHER")));
        assert!(!a.present_unlock_token(Some(2), &token("TAG")));
        assert!(a.unplug_station(1).is_err());
        let (reply, mut answer) = oneshot::channel();
        a.cmd_present_token(None, "TAG".into(), IdTokenType::Local, reply);
        assert!(answer.try_recv().unwrap().is_ok());
        assert!(a.authorized_token(1).is_none());
        a.unplug_station(1).unwrap();
    }

    #[tokio::test]
    async fn socket_keeps_the_authorization_and_lock_until_the_driver_stops() {
        let mut a = station(true);
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        unplug(&mut a, 1);
        a.on_ev_connect_timeout(1);
        assert!(a.active_tx(1).unwrap().authorized);
        assert!(a.unplug_station(1).is_err());
        plug(&mut a, 1);
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::Charging
        );
        a.on_stopped_by_token(1, token("TAG"));
        a.unplug_station(1).unwrap();
        assert_eq!(a.connector_status_text(1, 1), Some("Available"));
    }

    #[tokio::test]
    async fn socket_restore_keeps_the_station_end_locked_while_the_ev_is_away() {
        let mut a = station(true);
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        unplug(&mut a, 1);
        let mut b = station(true);
        b.restore_running_tx(a.tx_persist().active.pop().unwrap(), false);
        assert_eq!(b.connector_status_text(1, 1), Some("Occupied"));
        assert!(!b.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        assert_eq!(b.retained_cable(1), Some(&token("TAG")));
        assert!(b.unplug_station(1).is_err());
        b.on_stopped_by_token(1, token("TAG"));
        b.unplug_station(1).unwrap();
    }

    #[tokio::test]
    async fn unready_connected_ev_does_not_time_out_or_resume_at_a_higher_limit() {
        let mut a = station(true);
        a.config.protocol = Protocol::V21;
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "EnergyTransfer");
        a.set_ev_ready(1, false).unwrap();
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        plug(&mut a, 1);
        assert!(!a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        a.set_ev_ready(1, true).unwrap();
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::Charging
        );
        a.tx_limit_set(
            1,
            TransactionLimit2 {
                max_energy_wh: Some(0.0),
                ..Default::default()
            },
        );
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::SuspendedEvse
        );
        a.set_ev_ready(1, false).unwrap();
        a.tx_limit_set(
            1,
            TransactionLimit2 {
                max_energy_wh: Some(200.0),
                ..Default::default()
            },
        );
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::SuspendedEv
        );
        a.set_ev_ready(1, true).unwrap();
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::Charging
        );
    }

    #[tokio::test]
    async fn ended_sample_timers_follow_the_measurands_at_a_constant_interval() {
        let mut a = actor();
        for component in ["SampledDataCtrlr", "AlignedDataCtrlr"] {
            set_var(&mut a, component, "TxEndedMeasurands", "");
            set_var(&mut a, component, "TxEndedInterval", "5");
        }
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        a.settle_tx_meters();
        for (component, key) in [
            ("SampledDataCtrlr", TimerKey2::TxEndedSample(1)),
            ("AlignedDataCtrlr", TimerKey2::TxEndedAligned(1)),
        ] {
            assert!(!a.timers.is_armed(&key));
            set_var(
                &mut a,
                component,
                "TxEndedMeasurands",
                "Energy.Active.Import.Register",
            );
            a.settle_tx_meters();
            assert!(a.timers.is_armed(&key));
            set_var(&mut a, component, "TxEndedMeasurands", "");
            a.settle_tx_meters();
            assert!(!a.timers.is_armed(&key));
        }
    }

    #[tokio::test]
    async fn socket_unlock_stops_the_remaining_energy_after_a_token_rejection() {
        let mut a = station(true);
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        a.active_tx_mut(1).unwrap().authorized = false;
        a.tx.invalid_energy_caps.insert(1, 100.0);
        a.remote_unlock_cable(1);
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::SuspendedEvse
        );
        a.set_charging_state_internal(
            1,
            ChargingState::Charging,
            TriggerReason::ChargingStateChanged,
        );
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::SuspendedEvse
        );
        a.unplug_station(1).unwrap();
    }

    #[tokio::test]
    async fn socket_must_be_empty_before_changing_to_battery_swap() {
        let mut a = station(true);
        a.config.protocol = Protocol::V21;
        let component = Component {
            name: "BatterySwapCtrlr".to_owned(),
            evse: None,
            instance: None,
            custom_data: None,
        };
        let variable = Variable {
            name: "Enabled".to_owned(),
            instance: None,
            custom_data: None,
        };
        plug(&mut a, 1);
        unplug(&mut a, 1);
        assert!(
            a.swap_enable_refusal(&component, &variable, "true")
                .is_some()
        );
        a.unplug_station(1).unwrap();
        assert_eq!(a.swap_enable_refusal(&component, &variable, "true"), None);
    }

    #[tokio::test]
    async fn socket_lock_failure_blocks_energy_in_either_order() {
        for token_first in [true, false] {
            let mut a = station(true);
            if !token_first {
                a.plug_loose(1).unwrap();
            }
            a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
                .unwrap();
            if token_first {
                a.plug_loose(1).unwrap();
            }
            assert!(a.lock_problem(1));
            assert!(a.active_tx(1).is_none());
            assert!(a.authorized_token(1).is_none());
            assert_eq!(a.problems.len(), 1);
            assert_eq!(a.problems[0].event_data[0].actual_value, "true");
            a.unplug_station(1).unwrap();
            assert!(!a.lock_problem(1));
            assert_eq!(a.problems[1].event_data[0].actual_value, "false");
            plug(&mut a, 1);
            assert!(a.active_tx(1).is_none());
        }
    }

    #[tokio::test]
    async fn fixed_cable_has_no_remote_unlock_setting() {
        let mut a = actor();
        assert!(a.unplug_station(1).is_err());
        assert!(a.plug_loose(1).is_err());
        assert_eq!(
            a.dm.station_text("OCPPCommCtrlr", "UnlockOnEVSideDisconnect", None),
            "false"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn data_signed_starts_only_after_a_signed_reading() {
        for sign in [false, true] {
            for token_first in [true, false] {
                let mut a = actor();
                set_var(&mut a, "TxCtrlr", "TxStartPoint", "DataSigned");
                set_var(
                    &mut a,
                    "SampledDataCtrlr",
                    "SignReadings",
                    &sign.to_string(),
                );
                if !token_first {
                    plug(&mut a, 1);
                }
                assert!(
                    summary(&a).is_empty(),
                    "unexpected events: {:?}",
                    summary(&a)
                );
                a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
                    .unwrap();
                if token_first {
                    assert!(
                        summary(&a).is_empty(),
                        "unexpected events: {:?}",
                        summary(&a)
                    );
                    plug(&mut a, 1);
                }
                let events = payloads(&a);
                if !sign {
                    assert_eq!(events, Vec::<serde_json::Value>::new());
                    continue;
                }
                assert_eq!(events[0]["triggerReason"], "SignedDataReceived");
                assert_eq!(events[0]["eventType"], "Started");
                let sample = &events[0]["meterValue"][0]["sampledValue"][0];
                assert_eq!(sample["context"], "Transaction.Begin");
                assert!(sample["signedMeterValue"]["signedMeterData"].is_string());
                assert_eq!(events[1]["transactionInfo"]["chargingState"], "Charging");
            }
        }
    }

    #[tokio::test]
    async fn unplugging_an_unready_ev_releases_its_pending_authorization() {
        for socket in [false, true] {
            let mut a = station(socket);
            set_var(&mut a, "TxCtrlr", "TxStartPoint", "EnergyTransfer");
            a.set_ev_ready(1, false).unwrap();
            plug(&mut a, 1);
            a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
                .unwrap();
            assert!(a.active_tx(1).is_none());
            assert_eq!(a.authorized_token(1), Some(&token("TAG")));
            unplug(&mut a, 1);
            assert!(a.authorized_token(1).is_none());
            if socket {
                a.unplug_station(1).unwrap();
            }
            plug(&mut a, 1);
            assert!(a.active_tx(1).is_none());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_power_loss_preserves_signed_begin_and_intermediate_samples() {
        let mut a = actor();
        set_var(&mut a, "SampledDataCtrlr", "SignReadings", "true");
        set_var(&mut a, "SampledDataCtrlr", "TxEndedInterval", "5");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        a.on_tx_ended_sample(1);
        let mut b = actor();
        set_var(&mut b, "SampledDataCtrlr", "SignReadings", "true");
        b.tx_restore(a.tx_persist(), None);
        let event = payloads(&b).pop().unwrap();
        let meter = event["meterValue"].as_array().unwrap();
        assert_eq!(meter.len(), 3);
        assert_eq!(meter[0]["sampledValue"][0]["context"], "Transaction.Begin");
        assert_eq!(meter[1]["sampledValue"][0]["context"], "Sample.Periodic");
        assert_eq!(meter[2]["sampledValue"][0]["context"], "Transaction.End");
        for sample in meter {
            assert!(sample["sampledValue"][0]["signedMeterValue"]["signedMeterData"].is_string());
        }
    }

    #[tokio::test]
    async fn an_ev_can_be_unready_before_plugging_in() {
        for point in ["Authorized", "PowerPathClosed", "EnergyTransfer"] {
            let mut a = actor();
            set_var(&mut a, "TxCtrlr", "TxStartPoint", point);
            a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
                .unwrap();
            a.set_ev_ready(1, false).unwrap();
            assert!(!a.state.evses[0].ev_ready);
            plug(&mut a, 1);
            if point == "EnergyTransfer" {
                assert!(a.active_tx(1).is_none());
            } else {
                let events = payloads(&a);
                let last = events.last().unwrap();
                assert_eq!(last["triggerReason"], "ChargingStateChanged");
                assert_eq!(last["transactionInfo"]["chargingState"], "SuspendedEV");
                assert!(
                    !events
                        .iter()
                        .any(|e| e["transactionInfo"]["chargingState"] == "Charging")
                );
            }
            a.set_ev_ready(1, true).unwrap();
            assert_eq!(
                a.active_tx(1).unwrap().charging_state,
                ChargingState::Charging
            );
            a.set_ev_ready(1, false).unwrap();
            assert_eq!(
                a.active_tx(1).unwrap().charging_state,
                ChargingState::SuspendedEv
            );
            unplug(&mut a, 1);
            assert!(a.state.evses[0].ev_ready);
        }
    }

    #[tokio::test]
    async fn the_parking_bay_starts_and_ends_the_transaction() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "ParkingBayOccupancy");
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "ParkingBayOccupancy");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        park(&mut a, 1, true);
        assert!(a.state.evses[0].bay_occupied);
        plug(&mut a, 1);
        unplug(&mut a, 1);
        park(&mut a, 1, false);
        let rows = summary(&a);
        // E01.FR.01, E06.FR.01: the cable comes and goes inside the transaction.
        assert_eq!(rows[0], row("Started", "EVDetected", 0, Some("Idle")));
        assert_eq!(
            rows.last().cloned(),
            Some(row("Ended", "EVDeparted", 3, Some("Idle")))
        );
        let ended = payloads(&a).pop().expect("event");
        assert_eq!(ended["transactionInfo"]["stoppedReason"], "Local");
        assert!(a.tx.active.is_empty());
    }

    #[tokio::test]
    async fn without_the_start_point_parking_starts_nothing() {
        let mut a = actor();
        park(&mut a, 1, true);
        park(&mut a, 1, false);
        assert_eq!(summary(&a).len(), 0);
    }

    #[tokio::test]
    async fn the_cable_timeout_deauthorizes_a_transaction_the_parking_bay_holds() {
        // E10.FR.02 with TxStopPoint ParkingBayOccupancy: deauthorized, not ended (TC_E_27).
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "ParkingBayOccupancy");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        unplug(&mut a, 1);
        a.on_ev_connect_timeout(1);
        let last = payloads(&a).pop().expect("event");
        assert_eq!(last["eventType"], "Updated");
        assert_eq!(last["triggerReason"], "EVConnectTimeout");
        assert!(a.active_tx(1).is_some_and(|tx| !tx.authorized));
    }

    fn payloads(actor: &Station2Actor) -> Vec<Value> {
        actor
            .queued_events()
            .into_iter()
            .map(|event| event.payload)
            .collect()
    }

    /// `(eventType, triggerReason, seqNo, chargingState)` of each queued event.
    fn summary(actor: &Station2Actor) -> Vec<(String, String, i64, Option<String>)> {
        payloads(actor)
            .iter()
            .map(|p| {
                (
                    p["eventType"].as_str().unwrap_or_default().to_owned(),
                    p["triggerReason"].as_str().unwrap_or_default().to_owned(),
                    p["seqNo"].as_i64().unwrap_or(-1),
                    p["transactionInfo"]["chargingState"]
                        .as_str()
                        .map(str::to_owned),
                )
            })
            .collect()
    }

    fn row(
        kind: &str,
        trigger: &str,
        seq: i64,
        state: Option<&str>,
    ) -> (String, String, i64, Option<String>) {
        (
            kind.to_owned(),
            trigger.to_owned(),
            seq,
            state.map(str::to_owned),
        )
    }

    #[test]
    fn start_points_follow_the_configuration() {
        use StartStopPoint::{
            Authorized, EnergyTransfer, EvConnected, ParkingBayOccupancy, PowerPathClosed,
        };
        let state = |connected, authorized, can_charge| StartState {
            signing: false,
            ev_ready: true,
            parked: false,
            connected,
            authorized,
            can_charge,
        };
        assert_eq!(
            start_reached(&[EvConnected], state(true, false, false)),
            Some(Reached::Connected)
        );
        assert_eq!(
            start_reached(&[EvConnected], state(false, true, false)),
            None
        );
        assert_eq!(
            start_reached(&[Authorized], state(false, true, false)),
            Some(Reached::Authorized)
        );
        assert_eq!(
            start_reached(&[PowerPathClosed], state(true, true, false)),
            None
        );
        assert_eq!(
            start_reached(&[PowerPathClosed], state(true, true, true)),
            Some(Reached::PowerPath)
        );
        assert_eq!(
            start_reached(&[EnergyTransfer], state(true, true, true)),
            Some(Reached::Energy)
        );
        assert_eq!(
            start_reached(&[ParkingBayOccupancy], state(true, true, true)),
            None
        );
        let parked = StartState {
            parked: true,
            ..state(false, false, false)
        };
        assert_eq!(
            start_reached(&[ParkingBayOccupancy], parked),
            Some(Reached::Parked)
        );
        assert!(authorization_stops(&[Authorized], ChargingState::Idle));
        assert!(authorization_stops(
            &[EvConnected, PowerPathClosed],
            ChargingState::EvConnected
        ));
        assert!(!authorization_stops(
            &[EvConnected],
            ChargingState::Charging
        ));
        assert!(!authorization_stops(&[EnergyTransfer], ChargingState::Idle));
        for state in [
            ChargingState::Charging,
            ChargingState::SuspendedEv,
            ChargingState::SuspendedEvse,
        ] {
            assert!(authorization_stops(&[EnergyTransfer], state));
        }
        assert!(disconnect_stops(&[Authorized], true, false));
        assert!(!disconnect_stops(&[Authorized], false, false));
        assert!(disconnect_stops(&[EvConnected], false, false));
    }

    #[tokio::test]
    async fn default_session_has_ordered_events_and_merged_fields() {
        let mut a = actor();
        plug(&mut a, 1);
        assert!(summary(&a).is_empty(), "plug alone starts nothing");
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        unplug(&mut a, 1);
        assert_eq!(
            summary(&a),
            [
                row("Started", "Authorized", 0, Some("EVConnected")),
                row("Updated", "ChargingStateChanged", 1, Some("Charging")),
                row("Ended", "EVCommunicationLost", 2, Some("Idle")),
            ]
        );
        let events = payloads(&a);
        let id = events[0]["transactionInfo"]["transactionId"]
            .as_str()
            .expect("transaction id");
        assert_eq!(id.len(), 36);
        assert!(
            events
                .iter()
                .all(|e| e["transactionInfo"]["transactionId"] == id)
        );
        // Merge rule: `evse` and `idToken` only in the first event.
        assert_eq!(events[0]["evse"], json!({"id": 1, "connectorId": 1}));
        assert_eq!(
            events[0]["idToken"],
            json!({"idToken": "TAG", "type": "Local"})
        );
        for later in &events[1..] {
            assert!(later.get("evse").is_none(), "{later}");
            assert!(later.get("idToken").is_none(), "{later}");
        }
        // Generated without a link: flagged offline.
        assert!(events.iter().all(|e| e["offline"] == true));
        // Begin and end samples in the final event.
        let contexts: Vec<&str> = events[2]["meterValue"]
            .as_array()
            .expect("meter values")
            .iter()
            .map(|m| m["sampledValue"][0]["context"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(contexts, ["Transaction.Begin", "Transaction.End"]);
        assert_eq!(
            events[2]["transactionInfo"]["stoppedReason"],
            "EVDisconnected"
        );
        assert_eq!(a.tx_by_id(id), Some(TxLookup { ongoing: false }));
        assert!(a.state.evses[0].transaction.is_none());
    }

    #[tokio::test]
    async fn token_first_waits_for_the_cable() {
        let mut a = actor();
        a.on_authorized(1, token("TAG"), Some(7), TriggerReason::RemoteStart)
            .expect("authorized");
        assert_eq!(summary(&a).len(), 0);
        assert!(a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        assert_eq!(a.authorized_token(1), Some(&token("TAG")));
        plug(&mut a, 1);
        assert!(!a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        assert_eq!(
            summary(&a),
            [
                // F02.FR.21: the first event after a remote start says RemoteStart.
                row("Started", "RemoteStart", 0, Some("EVConnected")),
                row("Updated", "ChargingStateChanged", 1, Some("Charging")),
            ]
        );
        let events = payloads(&a);
        assert_eq!(events[0]["transactionInfo"]["remoteStartId"], 7);
        assert!(events[1]["transactionInfo"].get("remoteStartId").is_none());
        assert_eq!(events[0]["idToken"]["idToken"], "TAG");
    }

    #[tokio::test]
    async fn pending_authorization_shows_the_actual_evse_and_connection_deadline() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "EVConnectionTimeOut", "31");
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "EnergyTransfer");
        a.set_ev_ready(2, false).unwrap();
        a.on_authorized(2, token("REMOTE"), Some(17), TriggerReason::RemoteStart)
            .unwrap();
        a.on_authorized(1, token("LOCAL"), None, TriggerReason::Authorized)
            .unwrap();
        a.publish();
        let view = &a.state.evses[1].pending_authorization;
        let expected = PendingAuthorization {
            id_token: "REMOTE".to_owned(),
            remote_start_id: Some(17),
            expires_at: Some(a.clock.now_utc() + chrono::Duration::seconds(31)),
        };
        assert_eq!(view.as_ref(), Some(&expected));
        let local = a.state.evses[0].pending_authorization.as_ref().unwrap();
        assert_eq!(local.id_token, "LOCAL");
        assert_eq!(local.remote_start_id, None);
        a.on_ev_connect_timeout(1);
        plug(&mut a, 2);
        a.publish();
        assert!(a.state.evses[0].pending_authorization.is_none());
        assert_eq!(
            a.state.evses[1].pending_authorization,
            Some(PendingAuthorization {
                expires_at: None,
                ..expected
            })
        );
        a.set_ev_ready(2, true).unwrap();
        a.publish();
        assert!(a.state.evses[1].pending_authorization.is_none());
        assert!(a.state.evses[1].transaction.is_some());
    }

    #[tokio::test]
    async fn connect_timeout_drops_a_waiting_authorization() {
        let mut a = actor();
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.on_ev_connect_timeout(1);
        assert!(a.authorized_token(1).is_none());
        assert_eq!(summary(&a).len(), 0);
        plug(&mut a, 1);
        assert!(summary(&a).is_empty(), "the dropped token starts nothing");
    }

    #[tokio::test]
    async fn a_plug_that_starts_nothing_keeps_the_connect_timeout_armed() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "PowerPathClosed");
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        // The connector is not occupied, so the power path stays open.
        a.on_ev_connected(1);
        assert!(a.tx.active.is_empty(), "nothing starts");
        assert!(a.tx.pending.contains_key(&1), "the token is still waiting");
        assert!(
            a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)),
            "the pending token must still expire"
        );
    }

    #[tokio::test]
    async fn authorized_start_point_ends_with_the_connect_timeout() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "Authorized");
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.on_ev_connect_timeout(1);
        assert_eq!(
            summary(&a),
            [
                row("Started", "Authorized", 0, Some("Idle")),
                row("Ended", "EVConnectTimeout", 1, Some("Idle")),
            ]
        );
        let events = payloads(&a);
        assert!(events[0].get("evse").is_none(), "the EVSE is not known yet");
        assert!(events[0].get("meterValue").is_none());
        assert_eq!(events[1]["transactionInfo"]["stoppedReason"], "Timeout");
    }

    #[tokio::test]
    async fn begin_sample_waits_for_the_first_event_with_the_evse() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "Authorized");
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        plug(&mut a, 1);
        assert_eq!(
            summary(&a),
            [
                row("Started", "Authorized", 0, Some("Idle")),
                row("Updated", "CablePluggedIn", 1, Some("EVConnected")),
                row("Updated", "ChargingStateChanged", 2, Some("Charging")),
            ]
        );
        let events = payloads(&a);
        assert_eq!(events[1]["evse"]["id"], 1);
        assert_eq!(
            events[1]["meterValue"][0]["sampledValue"][0]["context"],
            "Transaction.Begin"
        );
        assert!(events[2].get("meterValue").is_none());
    }

    #[tokio::test]
    async fn cable_start_then_late_token() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStartPoint", "EVConnected");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.on_deauthorized(1, TriggerReason::StopAuthorized, StopReason::Local);
        assert_eq!(
            summary(&a),
            [
                row("Started", "CablePluggedIn", 0, Some("EVConnected")),
                row("Updated", "Authorized", 1, None),
                row("Updated", "ChargingStateChanged", 2, Some("Charging")),
                row("Ended", "StopAuthorized", 3, Some("EVConnected")),
            ]
        );
        let events = payloads(&a);
        assert!(events[0].get("idToken").is_none());
        assert_eq!(events[1]["idToken"]["idToken"], "TAG");
        assert_eq!(events[3]["idToken"]["idToken"], "TAG");
        assert_eq!(events[3]["transactionInfo"]["stoppedReason"], "Local");
    }

    #[tokio::test]
    async fn deauthorization_keeps_a_transaction_that_stops_on_the_cable() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "EVConnected");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.on_deauthorized(1, TriggerReason::Deauthorized, StopReason::DeAuthorized);
        assert!(a.active_tx(1).is_some());
        assert!(a.authorized_token(1).is_none());
        assert_eq!(
            summary(&a).last().cloned(),
            Some(row("Updated", "Deauthorized", 2, Some("EVConnected")))
        );
        unplug(&mut a, 1);
        assert_eq!(
            summary(&a).last().cloned(),
            Some(row("Ended", "EVCommunicationLost", 3, Some("Idle")))
        );
    }

    #[tokio::test]
    async fn remote_stop_ends_or_updates_by_the_stop_points() {
        let mut ends = actor();
        plug(&mut ends, 1);
        ends.on_authorized(1, token("TAG"), None, TriggerReason::RemoteStart)
            .expect("authorized");
        ends.remote_stop(1);
        let last = payloads(&ends).pop().expect("event");
        assert_eq!(last["eventType"], "Ended");
        assert_eq!(last["triggerReason"], "RemoteStop");
        assert_eq!(last["transactionInfo"]["stoppedReason"], "Remote");

        let mut stays = actor();
        set_var(&mut stays, "TxCtrlr", "TxStopPoint", "EVConnected");
        plug(&mut stays, 1);
        stays
            .on_authorized(1, token("TAG"), None, TriggerReason::RemoteStart)
            .expect("authorized");
        stays.remote_stop(1);
        let last = payloads(&stays).pop().expect("event");
        assert_eq!(last["eventType"], "Updated");
        assert_eq!(last["triggerReason"], "RemoteStop");
        assert_eq!(last["transactionInfo"]["chargingState"], "EVConnected");
        assert!(stays.active_tx(1).is_some());
    }

    #[tokio::test]
    async fn unplug_suspends_when_the_transaction_survives_the_cable() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        unplug(&mut a, 1);
        plug(&mut a, 1);
        let rows = summary(&a);
        assert_eq!(
            rows[2..],
            [
                row("Updated", "EVCommunicationLost", 2, Some("Idle")),
                row("Updated", "CablePluggedIn", 3, Some("EVConnected")),
                row("Updated", "ChargingStateChanged", 4, Some("Charging")),
            ]
        );
        let events = payloads(&a);
        assert_eq!(
            events[3]["evse"]["id"], 1,
            "evse is sent again after replug"
        );
    }

    #[tokio::test]
    async fn unplugging_a_suspended_ev_reports_idle() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.set_charging_state_internal(
            1,
            ChargingState::SuspendedEv,
            TriggerReason::ChargingStateChanged,
        );
        unplug(&mut a, 1);
        let rows = summary(&a);
        assert_eq!(
            rows[2..],
            [
                row("Updated", "ChargingStateChanged", 2, Some("SuspendedEV")),
                row("Updated", "EVCommunicationLost", 3, Some("Idle")),
            ]
        );
    }

    #[tokio::test]
    async fn the_cable_not_plugged_back_in_time_ends_the_transaction() {
        // E10.FR.02, TC_E_27: the station's cable is attached (`cType2`).
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        unplug(&mut a, 1);
        assert!(a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
        a.on_ev_connect_timeout(1);
        let rows = summary(&a);
        assert_eq!(
            rows[2..],
            [
                row("Updated", "EVCommunicationLost", 2, Some("Idle")),
                row("Ended", "EVConnectTimeout", 3, Some("Idle")),
            ]
        );
        let events = payloads(&a);
        assert_eq!(events[3]["transactionInfo"]["stoppedReason"], "Timeout");
        assert!(a.tx.active.is_empty());
    }

    #[tokio::test]
    async fn plugging_back_in_cancels_the_cable_timeout() {
        let mut a = actor();
        set_var(&mut a, "TxCtrlr", "TxStopPoint", "Authorized");
        set_var(&mut a, "TxCtrlr", "StopTxOnEVSideDisconnect", "false");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        unplug(&mut a, 1);
        plug(&mut a, 1);
        assert!(!a.timers.is_armed(&TimerKey2::EvConnectTimeout(1)));
    }

    #[tokio::test]
    async fn fault_ends_the_transaction() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        a.on_fault(1);
        let last = payloads(&a).pop().expect("event");
        assert_eq!(last["eventType"], "Ended");
        assert_eq!(last["triggerReason"], "AbnormalCondition");
        assert_eq!(last["transactionInfo"]["stoppedReason"], "Other");
    }

    #[tokio::test]
    async fn trigger_event_gets_the_latest_meter_values() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        let before = a.queued_events().len();
        a.tx_event(
            1,
            TransactionEventKind::Updated,
            TriggerReason::Trigger,
            EventExtra::default(),
        );
        let events = payloads(&a);
        let last = &events[before];
        assert_eq!(last["triggerReason"], "Trigger");
        assert_eq!(last["transactionInfo"]["chargingState"], "Charging");
        assert_eq!(
            last["meterValue"][0]["sampledValue"][0]["context"],
            "Trigger"
        );
    }

    #[tokio::test]
    async fn local_stop_picks_the_trigger_from_the_reason() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        let (reply, _answer) = oneshot::channel();
        a.cmd_stop_transaction(1, StopReason::Local, reply);
        let last = payloads(&a).pop().expect("event");
        assert_eq!(last["triggerReason"], "StopAuthorized");
        assert_eq!(last["transactionInfo"]["stoppedReason"], "Local");
        let (reply, answer) = oneshot::channel();
        a.cmd_stop_transaction(1, StopReason::Local, reply);
        assert!(answer.await.expect("answered").is_err(), "nothing to stop");
    }

    #[tokio::test]
    async fn advance_meter_moves_the_register_and_the_transaction_energy() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        let (reply, _answer) = oneshot::channel();
        a.cmd_advance_meter(1, 1500, reply);
        let snapshot = &a.state.evses[0];
        assert!(snapshot.meter_wh >= 1500);
        assert!(
            snapshot
                .transaction
                .as_ref()
                .expect("transaction")
                .energy_wh
                >= 1500
        );
        // The other EVSE is untouched.
        assert_eq!(a.state.evses[1].meter_wh, 0);
        let (reply, answer) = oneshot::channel();
        a.cmd_advance_meter(9, 1, reply);
        assert!(answer.await.expect("answered").is_err());
    }

    #[tokio::test]
    async fn a_second_transaction_on_the_same_evse_is_refused() {
        let mut a = actor();
        let spec = StartSpec {
            token: None,
            remote_start_id: None,
            trigger: TriggerReason::CablePluggedIn,
            authorized: false,
        };
        let first = a.begin_transaction(1, spec.clone()).expect("started");
        assert!(a.begin_transaction(1, spec.clone()).is_err());
        let other = a.begin_transaction(2, spec).expect("started");
        assert_ne!(first, other, "ids are unique");
        assert_eq!(first.0.len(), 36);
    }

    #[tokio::test]
    async fn late_cost_cannot_replace_the_total_of_a_newer_transaction() {
        let mut a = actor();
        let spec = StartSpec {
            token: None,
            remote_start_id: None,
            trigger: TriggerReason::CablePluggedIn,
            authorized: false,
        };
        let mut finish = || {
            let tx = a.begin_transaction(1, spec.clone()).unwrap();
            a.end_transaction(1, StopReason::Local, TriggerReason::StopAuthorized)
                .unwrap();
            tx.0
        };
        let old = finish();
        let new = finish();
        a.on_ended_cost(1, &old, 99.0);
        a.on_ended_cost(2, &new, 98.0);
        let last = a.state.evse(1).unwrap().last_transaction.as_ref().unwrap();
        assert_eq!(last.transaction_id, new);
        assert_eq!(last.total_cost, None);
        a.on_ended_cost(1, &new, 0.0);
        a.on_ended_cost(1, &old, 101.0);
        assert_eq!(
            a.state
                .evse(1)
                .unwrap()
                .last_transaction
                .as_ref()
                .unwrap()
                .total_cost,
            Some(0.0)
        );
    }

    #[tokio::test]
    async fn queue_cap_thins_updated_and_keeps_started_and_ended() {
        let mut a = actor();
        a.set_queue_cap(4);
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        for _ in 0..20 {
            a.on_meter_periodic(1);
        }
        let kinds: Vec<TransactionEventKind> = a.queued_events().iter().map(|e| e.kind).collect();
        assert!(kinds.len() <= 5, "bounded: {}", kinds.len());
        assert_eq!(kinds[0], TransactionEventKind::Started);
        let seqs: Vec<i32> = a.queued_events().iter().map(|e| e.seq_no).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "order kept: {seqs:?}");
        unplug(&mut a, 1);
        let last = a.queued_events().pop().expect("event");
        assert_eq!(last.kind, TransactionEventKind::Ended);
        assert_eq!(a.state.queued_events as usize, a.queued_events().len());
    }

    #[tokio::test]
    async fn a_start_refused_for_a_full_queue_drops_the_waiting_authorization() {
        let mut a = actor();
        a.set_queue_cap(1);
        // A token waits for the cable of EVSE 1 (the default start point needs the EV).
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(a.tx.pending.contains_key(&1));
        // One event fills the queue.
        plug(&mut a, 2);
        a.on_authorized(2, token("OTHER"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(a.queue_full(), "the second EVSE filled the queue");
        plug(&mut a, 1);
        assert!(!a.tx.active.contains_key(&1), "the start was refused");
        assert!(
            !a.tx.pending.contains_key(&1),
            "a refused start must not keep an authorization without a timeout"
        );
    }

    fn restored(seq: i32) -> ActiveTx {
        ActiveTx {
            id: TxId2("restored-id".to_owned()),
            evse: 1,
            next_seq_no: seq,
            started_at: Utc::now(),
            ready_at: None,
            charging_state: ChargingState::Charging,
            token: Some(token("TAG")),
            remote_start_id: None,
            remote_sent: false,
            authorized: true,
            ev_connected: true,
            evse_sent: true,
            begin_sample: None,
            ended_samples: TxRuntime::default(),
            token_sent: true,
            meter_start_wh: 100,
            energy_wh: 50.0,
            limit: TransactionLimit2::default(),
            csms_limit: TransactionLimit2::default(),
            limit_reached: None,
            total_cost: None,
            cost_currency: None,
            tariff: None,
            priority_charging: false,
            iso15118: None,
            export_wh: 0.0,
            operation_mode: None,
            battery: None,
        }
    }

    #[test]
    fn tx_limit_round_trips_and_old_active_transactions_get_defaults() {
        let mut tx = restored(4);
        tx.limit = TransactionLimit2 {
            max_energy_wh: Some(120.5),
            max_time_s: Some(300),
            max_cost: Some(5.0),
        };
        tx.csms_limit = TransactionLimit2 {
            max_cost: Some(10.0),
            ..TransactionLimit2::default()
        };
        tx.limit_reached = Some(LimitKind::Cost);
        tx.total_cost = Some(5.5);
        tx.cost_currency = Some("USD".to_owned());
        tx.remote_start_id = Some(42);
        tx.remote_sent = true;
        tx.priority_charging = true;
        let mut value = serde_json::to_value(&tx).unwrap();
        assert_eq!(
            serde_json::from_value::<ActiveTx>(value.clone()).unwrap(),
            tx
        );
        let object = value.as_object_mut().unwrap();
        object.remove("cost_currency");
        let old_cost: ActiveTx = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(old_cost.total_cost, Some(5.5));
        assert_eq!(old_cost.cost_currency, None);

        let object = value.as_object_mut().unwrap();
        for key in [
            "limit",
            "csms_limit",
            "limit_reached",
            "total_cost",
            "remote_sent",
            "priority_charging",
            "begin_sample",
            "ended_samples",
        ] {
            object.remove(key);
        }
        let old: ActiveTx = serde_json::from_value(value).unwrap();
        assert_eq!(old.limit, TransactionLimit2::default());
        assert_eq!(old.csms_limit, TransactionLimit2::default());
        assert_eq!(old.limit_reached, None);
        assert_eq!(old.total_cost, None);
        assert_eq!(old.cost_currency, None);
        assert!(!old.remote_sent);
        assert!(!old.priority_charging);
        assert!(old.begin_sample.is_none());
        assert_eq!(old.ended_samples, TxRuntime::default());
    }

    #[tokio::test]
    async fn restored_transaction_ends_with_power_loss_after_the_restored_queue() {
        let mut a = actor();
        let queued = |seq: i32| QueuedEvent {
            payload: json!({"seqNo": seq}),
            evse: 1,
            transaction_id: "restored-id".to_owned(),
            kind: TransactionEventKind::Updated,
            seq_no: seq,
            attempts: 2,
            offline: false,
        };
        // The order of `restore_persisted`: transactions first, then the queue.
        a.tx_restore(
            TxPersist {
                active: vec![restored(5)],
                stopped_ids: (0..70).map(|i| format!("old-{i}")).collect(),
                ..TxPersist::default()
            },
            None,
        );
        a.queue_restore(crate::station2::QueuePersist {
            events: vec![queued(3), queued(4)],
        });
        assert!(a.active_tx(1).is_none());
        assert_eq!(a.tx_by_id("restored-id"), Some(TxLookup { ongoing: false }));
        assert_eq!(a.tx_by_id("old-5"), None, "history keeps the last 64");
        assert_eq!(a.tx_by_id("old-69"), Some(TxLookup { ongoing: false }));
        let events = a.queued_events();
        assert_eq!(
            events.iter().map(|e| e.seq_no).collect::<Vec<_>>(),
            [3, 4, 5]
        );
        assert!(
            events
                .iter()
                .all(|e| e.offline && e.payload["offline"] == true)
        );
        assert_eq!(events[0].attempts, 2, "attempts are kept");
        let ended = &events[2].payload;
        assert_eq!(ended["eventType"], "Ended");
        assert_eq!(ended["triggerReason"], "AbnormalCondition");
        assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
        assert_eq!(ended["transactionInfo"]["chargingState"], "Idle");
        // The end sample shows the register: start 100 + 50 Wh delivered.
        assert_eq!(ended["meterValue"][0]["sampledValue"][0]["value"], 150);
        assert!(a.queue_has_messages_for(Some("restored-id")));
        assert!(!a.queue_has_messages_for(Some("other")));
    }

    #[tokio::test]
    async fn persisted_state_holds_active_transactions_and_stopped_ids() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        let persisted = a.tx_persist();
        assert_eq!(persisted.active.len(), 1);
        assert_eq!(persisted.active[0].next_seq_no, 2);
        assert_eq!(persisted.stopped_ids.len(), 0);
        unplug(&mut a, 1);
        let persisted = a.tx_persist();
        assert_eq!(persisted.active.len(), 0);
        assert_eq!(persisted.stopped_ids.len(), 1);
        assert_eq!(a.queue_persist().events.len(), 3);
    }

    // ----- Ended event meter values, SampleMeter, register persistence -------------------

    /// `actor()` with a clock the test can move.
    fn actor_with_clock(start: DateTime<Utc>) -> (Station2Actor, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new(start));
        let mut a = actor();
        a.clock = clock.clone();
        (a, clock)
    }

    /// `(context, timestamp)` of the first sampled value of each meter value of the last
    /// queued event.
    fn last_meter_contexts(actor: &Station2Actor) -> Vec<(String, DateTime<Utc>)> {
        let event = payloads(actor).pop().expect("an event");
        event["meterValue"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .map(|value| {
                        let timestamp = value["timestamp"]
                            .as_str()
                            .and_then(|text| text.parse().ok())
                            .expect("timestamp");
                        let context = value["sampledValue"][0]["context"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        (context, timestamp)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn sample_at(second: i64) -> MeterValue {
        MeterValue {
            sampled_value: Vec::new(),
            timestamp: DateTime::<Utc>::UNIX_EPOCH + chrono::Duration::seconds(second),
            custom_data: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn signed_intervals_fit_one_ended_event_even_after_restore() {
        let mut a = actor();
        let reading = a
            .sample_value(
                1,
                &[Measurand::EnergyActiveImportRegister; 9],
                ReadingContext::SamplePeriodic,
                a.clock.now_utc(),
                true,
            )
            .expect("signed energy");
        let mut tx = restored(3);
        tx.priority_charging = true;
        tx.ended_samples.ended_begin = Some(reading.clone());
        tx.ended_samples.ended.values = vec![reading.clone(); MAX_ENDED_SAMPLES];
        for _ in 0..250 {
            tx.ended_samples.ended_aligned.push(reading.clone());
        }
        let signature = reading.sampled_value[0].signed_meter_value.clone();
        let json = serde_json::to_vec(&tx).unwrap();
        a.config.hardware.basic_profile = true;
        a.restore_running_tx(serde_json::from_slice(&json).unwrap(), true);
        assert!(!a.tx.active[&1].priority_charging);
        let mut all = a.ended_samples(1);
        assert!(all.len() >= 3);
        assert_eq!(all[0].sampled_value[0].signed_meter_value, signature);
        all.push(reading);
        assert!(serde_json::to_vec(&all).unwrap().len() < 1_000_000);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn signed_readings_follow_the_event_and_meter_settings() {
        let mut a = actor();
        set_var(&mut a, "SampledDataCtrlr", "SignReadings", "true");
        set_var(&mut a, "SampledDataCtrlr", "SignStartedReadings", "false");
        set_var(&mut a, "SampledDataCtrlr", "SignUpdatedReadings", "false");
        assert!(!a.sign_updated_readings(true));
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .unwrap();
        a.on_meter_periodic(1);
        let signed = |event: &Value| {
            let sample = &event["meterValue"][0]["sampledValue"][0];
            assert!(sample["value"].is_number(), "{event}");
            sample["signedMeterValue"]["signedMeterData"].is_string()
        };
        let events = payloads(&a);
        assert!(!signed(&events[0]));
        assert!(!signed(events.last().unwrap()));
        set_var(&mut a, "SampledDataCtrlr", "SignUpdatedReadings", "true");
        a.on_meter_periodic(1);
        assert!(signed(payloads(&a).last().unwrap()));
        unplug(&mut a, 1);
        assert!(signed(payloads(&a).last().unwrap()));
        set_var(&mut a, "SampledDataCtrlr", "SignReadings", "false");
        set_var(&mut a, "AlignedDataCtrlr", "SignReadings", "true");
        assert!(a.sign_updated_readings(true));
        assert!(!a.sign_updated_readings(false));
    }

    #[test]
    fn interval_samples_stay_bounded_and_evenly_spaced() {
        let mut samples = IntervalSamples::default();
        for second in 0..10_000 {
            samples.push(sample_at(second));
            assert!(samples.values.len() <= MAX_ENDED_SAMPLES);
        }
        assert!(samples.values.len() > MAX_ENDED_SAMPLES / 2);
        let times: Vec<i64> = samples
            .values
            .iter()
            .map(|value| value.timestamp.timestamp())
            .collect();
        assert_eq!(times[0], 0, "the first sample is never dropped");
        let step = times[1] - times[0];
        assert!(step > 1, "the spacing doubled while thinning");
        assert!(times.windows(2).all(|pair| pair[1] - pair[0] == step));
        // Below the cap nothing is dropped.
        let mut short = IntervalSamples::default();
        for second in 0..i64::try_from(MAX_ENDED_SAMPLES).expect("fits") {
            short.push(sample_at(second));
        }
        assert_eq!(short.values.len(), MAX_ENDED_SAMPLES);
    }

    #[tokio::test]
    async fn ended_event_carries_one_sample_per_tx_ended_interval() {
        // A whole second: the wire format keeps milliseconds.
        let (mut a, clock) = actor_with_clock("2026-03-01T12:00:00Z".parse().expect("time"));
        set_var(&mut a, "SampledDataCtrlr", "TxEndedInterval", "5");
        // The begin sample of the `Ended` event follows `TxEndedMeasurands`, not
        // `TxStartedMeasurands`.
        set_var(
            &mut a,
            "SampledDataCtrlr",
            "TxEndedMeasurands",
            "Energy.Active.Import.Register,Voltage",
        );
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        let start = clock.now_utc();
        for _ in 0..3 {
            clock.advance(chrono::Duration::seconds(5));
            a.on_tx_ended_sample(1);
        }
        clock.advance(chrono::Duration::seconds(2));
        unplug(&mut a, 1);
        assert!(!a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        let contexts = last_meter_contexts(&a);
        let names: Vec<&str> = contexts.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(
            names,
            [
                "Transaction.Begin",
                "Sample.Periodic",
                "Sample.Periodic",
                "Sample.Periodic",
                "Transaction.End"
            ]
        );
        let seconds: Vec<i64> = contexts
            .iter()
            .map(|(_, at)| (*at - start).num_seconds())
            .collect();
        assert_eq!(seconds, [0, 5, 10, 15, 17]);
        let ended = payloads(&a).pop().expect("Ended");
        for value in ended["meterValue"].as_array().expect("meter values") {
            assert_eq!(value["sampledValue"].as_array().map(Vec::len), Some(2));
        }
        // The intermediate samples reach the CSMS only with the Ended event.
        for event in &payloads(&a)[..payloads(&a).len() - 1] {
            let contexts = event["meterValue"].as_array().map_or(0, Vec::len);
            assert!(contexts <= 1, "{event}");
        }
    }

    #[tokio::test]
    async fn tx_ended_interval_zero_keeps_only_the_begin_and_end_samples() {
        let (mut a, clock) = actor_with_clock(Utc::now());
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(!a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        clock.advance(chrono::Duration::seconds(30));
        unplug(&mut a, 1);
        let names: Vec<String> = last_meter_contexts(&a).into_iter().map(|c| c.0).collect();
        assert_eq!(names, ["Transaction.Begin", "Transaction.End"]);
    }

    #[tokio::test]
    async fn empty_tx_ended_measurands_put_no_sampled_values_into_the_ended_event() {
        let (mut a, _clock) = actor_with_clock(Utc::now());
        set_var(&mut a, "SampledDataCtrlr", "TxEndedInterval", "5");
        set_var(&mut a, "SampledDataCtrlr", "TxEndedMeasurands", "");
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(!a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        unplug(&mut a, 1);
        let ended = payloads(&a).pop().expect("Ended");
        assert_eq!(ended["eventType"], "Ended");
        assert!(ended.get("meterValue").is_none(), "{ended}");
    }

    #[tokio::test]
    async fn clock_aligned_ended_samples_are_stamped_with_their_boundary() {
        let start = "2026-03-01T12:00:07Z"
            .parse::<DateTime<Utc>>()
            .expect("time");
        let (mut a, clock) = actor_with_clock(start);
        set_var(&mut a, "AlignedDataCtrlr", "TxEndedInterval", "60");
        set_var(
            &mut a,
            "AlignedDataCtrlr",
            "TxEndedMeasurands",
            "Energy.Active.Import.Register",
        );
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(a.timers.is_armed(&TimerKey2::TxEndedAligned(1)));
        // Timers fire a little late and a little early; the stamp is the boundary.
        clock.set("2026-03-01T12:01:00.040Z".parse().expect("time"));
        a.on_tx_ended_aligned(1);
        clock.set("2026-03-01T12:01:59.970Z".parse().expect("time"));
        a.on_tx_ended_aligned(1);
        clock.set("2026-03-01T12:02:30Z".parse().expect("time"));
        unplug(&mut a, 1);
        let contexts = last_meter_contexts(&a);
        let shape: Vec<(&str, String)> = contexts
            .iter()
            .map(|(context, at)| (context.as_str(), at.format("%H:%M:%S").to_string()))
            .collect();
        assert_eq!(
            shape,
            [
                ("Transaction.Begin", "12:00:07".to_owned()),
                ("Sample.Clock", "12:01:00".to_owned()),
                ("Sample.Clock", "12:02:00".to_owned()),
                ("Transaction.End", "12:02:30".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn clock_aligned_ended_samples_alone_carry_only_sample_clock() {
        let start = "2026-03-01T12:00:07Z"
            .parse::<DateTime<Utc>>()
            .expect("time");
        let (mut a, clock) = actor_with_clock(start);
        set_var(&mut a, "SampledDataCtrlr", "TxEndedMeasurands", "");
        set_var(&mut a, "AlignedDataCtrlr", "TxEndedInterval", "60");
        set_var(
            &mut a,
            "AlignedDataCtrlr",
            "TxEndedMeasurands",
            "Energy.Active.Import.Register",
        );
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        clock.set("2026-03-01T12:01:00Z".parse().expect("time"));
        a.on_tx_ended_aligned(1);
        unplug(&mut a, 1);
        let names: Vec<String> = last_meter_contexts(&a).into_iter().map(|c| c.0).collect();
        assert_eq!(names, ["Sample.Clock"]);
    }

    #[tokio::test]
    async fn changing_tx_ended_interval_during_a_transaction_arms_the_timer() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        assert!(!a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        set_var(&mut a, "SampledDataCtrlr", "TxEndedInterval", "5");
        a.settle_tx_meters();
        assert!(a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
        set_var(&mut a, "SampledDataCtrlr", "TxEndedInterval", "0");
        a.settle_tx_meters();
        assert!(!a.timers.is_armed(&TimerKey2::TxEndedSample(1)));
    }

    #[tokio::test]
    async fn sample_meter_in_a_transaction_is_a_periodic_update() {
        let mut a = actor();
        plug(&mut a, 1);
        a.on_authorized(1, token("TAG"), None, TriggerReason::Authorized)
            .expect("authorized");
        let before = payloads(&a).len();
        let (reply, answer) = oneshot::channel();
        a.cmd_sample_meter(1, reply);
        assert!(answer.await.expect("answered").is_ok());
        let events = payloads(&a);
        assert_eq!(events.len(), before + 1);
        let update = &events[before];
        assert_eq!(update["eventType"], "Updated");
        assert_eq!(update["triggerReason"], "MeterValuePeriodic");
        assert_eq!(
            update["meterValue"][0]["sampledValue"][0]["context"],
            "Sample.Periodic"
        );
        let (reply, answer) = oneshot::channel();
        a.cmd_sample_meter(9, reply);
        assert!(matches!(
            answer.await.expect("answered"),
            Err(StationError::InvalidArgument(_))
        ));
    }

    #[tokio::test]
    async fn registers_are_persisted_and_restored() {
        let mut a = actor();
        a.tx.meters.entry(1).or_default().register_wh = 1234.5;
        a.tx.meters.entry(2).or_default().register_wh = 7.0;
        let persisted = a.tx_persist();
        assert_eq!(persisted.meters, BTreeMap::from([(1, 1234.5), (2, 7.0)]));
        // Through the file format, with an EVSE that does not exist and bad values.
        let mut json = serde_json::to_value(&persisted).expect("serializes");
        json["meters"]["9"] = json!(5.0);
        let mut restored: TxPersist = serde_json::from_value(json).expect("loads");
        restored.meters.insert(2, -1.0);
        let mut b = actor();
        b.tx_restore(restored, None);
        assert_eq!(b.state.evses[0].meter_wh, 1234);
        assert_eq!(
            b.state.evses[1].meter_wh, 0,
            "a negative register is refused"
        );
        assert!(!b.tx.meters.contains_key(&9));
        // A file from before the registers were stored has no `meters` key.
        let old: TxPersist = serde_json::from_value(json!({"active": [], "stopped_ids": []}))
            .expect("old file loads");
        assert!(old.meters.is_empty());
    }

    #[tokio::test]
    async fn the_register_of_a_restored_transaction_wins_over_the_start_value() {
        let mut a = actor();
        a.tx_restore(
            TxPersist {
                active: vec![restored(5)],
                meters: BTreeMap::from([(1, 999.5)]),
                ..TxPersist::default()
            },
            None,
        );
        assert_eq!(a.state.evses[0].meter_wh, 999);
    }
}
