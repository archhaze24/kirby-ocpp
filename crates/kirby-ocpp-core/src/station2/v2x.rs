//! OCPP 2.1 V2X core (use case group Q): operation modes, setpoints and discharging.
//!
//! The pure rules live here; the smart charging module calls them:
//!
//! * admission ([`check_modes`], [`check_period`]): the operation modes per purpose
//!   (K01.FR.111 to FR.114), the supported modes (K01.FR.115, `SupportedOperationModes`), the
//!   bidirectional modes only for a transaction that negotiated bidirectional power transfer
//!   (K01.FR.116), the fields each mode takes (the table of Q 2.2, Q10.FR.02, K01.FR.126), a
//!   setpoint within `dischargeLimit` and `limit` (V2X.05) and the phase variants
//!   (`PhaseConflict`, V2X.10). `LocalLoadBalancing` is `UnsupportedParam` (Q09.FR.01);
//!   `LocalFrequency` is not supported (`InvalidOperationMode`);
//! * evaluation ([`command_w`]): the leading period (the `TxProfile`, `TxDefaultProfile` or
//!   `PriorityCharging` profile in force) supplies the mode and the setpoint. A setpoint is
//!   capped by the charging limit of all profiles and by the discharge cap (V2X.03/04,
//!   K08.FR.08); `Idle` draws nothing;
//! * the EV: discharging stops at its minimum SoC ([`discharge_wh`]).
//!
//! The actor glue (the export register, `OperationModeChanged`, the extra measurands of
//! `V2XChargingCtrlr`, `NotifyAllowedEnergyTransfer`, `AFRRSignal`) is in the second half of the
//! file.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::actor::{Station2Actor, TimerKey2};
use super::iso15118::{IsoTx, V2X, energy_transfers};
use super::transactions::{ActiveTx, EventExtra};
use crate::config::{EvConfig, EvIso15118};
use crate::ocpp::Protocol;
use crate::ocpp::responder::ReplyHandle;
use crate::ocpp::v2::messages::{ChargingProfilePurpose, TransactionEventKind, TriggerReason};
use crate::ocpp::v2::types::{ChargingState, Measurand, WireEnum};
use crate::station::LogLevel;
use crate::station::metering::EvCharge;

/// `V2XChargingCtrlr.SupportedOperationModes` (Q01.FR.30, Q01.FR.31).
pub(super) const SUPPORTED_OPERATION_MODES: &str =
    "ChargingOnly,CentralSetpoint,CentralFrequency,ExternalSetpoint,ExternalLimits,Idle";
/// `V2XChargingCtrlr.SupportedEnergyTransferModes` (Q01.FR.32): an AC station.
pub(super) const SUPPORTED_ENERGY_TRANSFER_MODES: &str =
    "AC_single_phase,AC_two_phase,AC_three_phase,AC_BPT";
/// `operationMode` when a period names none.
pub(super) const CHARGING_ONLY: &str = "ChargingOnly";

/// `OperationModeEnumType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OperationMode {
    Idle,
    ChargingOnly,
    CentralSetpoint,
    ExternalSetpoint,
    ExternalLimits,
    CentralFrequency,
    LocalFrequency,
    LocalLoadBalancing,
}

impl OperationMode {
    pub(super) const ALL: [Self; 8] = [
        Self::Idle,
        Self::ChargingOnly,
        Self::CentralSetpoint,
        Self::ExternalSetpoint,
        Self::ExternalLimits,
        Self::CentralFrequency,
        Self::LocalFrequency,
        Self::LocalLoadBalancing,
    ];

    pub(super) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }

    /// The mode of a period: `ChargingOnly` when it names none.
    pub(super) fn of(text: Option<&str>) -> Option<Self> {
        text.map_or(Some(Self::ChargingOnly), Self::parse)
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::ChargingOnly => CHARGING_ONLY,
            Self::CentralSetpoint => "CentralSetpoint",
            Self::ExternalSetpoint => "ExternalSetpoint",
            Self::ExternalLimits => "ExternalLimits",
            Self::CentralFrequency => "CentralFrequency",
            Self::LocalFrequency => "LocalFrequency",
            Self::LocalLoadBalancing => "LocalLoadBalancing",
        }
    }

    /// The modes K01.FR.116 allows only for a bidirectional transaction.
    pub(super) const fn bidirectional(self) -> bool {
        matches!(
            self,
            Self::CentralSetpoint
                | Self::CentralFrequency
                | Self::LocalFrequency
                | Self::LocalLoadBalancing
                | Self::Idle
        )
    }

    /// The modes whose periods carry a `setpoint`.
    pub(super) const fn takes_setpoint(self) -> bool {
        matches!(
            self,
            Self::CentralSetpoint | Self::CentralFrequency | Self::ExternalSetpoint
        )
    }

    /// The modes whose periods need a `limit` (the table of Q 2.2).
    pub(super) const fn needs_limit(self) -> bool {
        matches!(self, Self::ChargingOnly | Self::ExternalLimits)
    }

    fn supported(self) -> bool {
        SUPPORTED_OPERATION_MODES
            .split(',')
            .any(|mode| mode == self.as_str())
    }
}

/// Whether a period with this `operationMode` text needs a `limit`; an unknown mode is
/// refused by [`check_modes`] before this matters.
pub(super) fn needs_limit(mode: Option<&str>) -> bool {
    OperationMode::of(mode).is_none_or(OperationMode::needs_limit)
}

/// A refusal: the `reasonCode` and an explanation.
pub(super) type Refusal = (&'static str, String);

fn refuse<T>(reason: &'static str, info: impl Into<String>) -> Result<T, Refusal> {
    Err((reason, info.into()))
}

/// What the modes of a profile are checked against.
#[derive(Debug, Clone, Copy)]
pub(super) struct ModeContext {
    pub purpose: ChargingProfilePurpose,
    /// `chargingProfileKind` is `Dynamic`.
    pub dynamic: bool,
    /// The transaction of the profile negotiated bidirectional power transfer; without one,
    /// `V2XChargingCtrlr.Enabled` of the EVSE (K01.FR.116).
    pub bidirectional: bool,
}

/// The periods of every schedule of a raw profile.
fn periods(raw: &Value) -> impl Iterator<Item = &Value> {
    raw.get("chargingSchedule")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|schedule| schedule.get("chargingSchedulePeriod")?.as_array())
        .flatten()
}

/// Whether a raw profile uses anything of V2X: a mode other than `ChargingOnly`, a setpoint
/// or a discharge limit. Such a profile may change the operation mode of a transaction.
pub(super) fn is_v2x_profile(raw: &Value) -> bool {
    periods(raw).any(|period| {
        period
            .get("operationMode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode != CHARGING_ONLY)
            || period.get("setpoint").is_some()
            || period.get("dischargeLimit").is_some()
    })
}

/// Whether a raw profile can make the power differ from charging under a limit: a setpoint
/// mode, `Idle`, a setpoint or a discharge limit. `ExternalLimits` alone cannot, so its
/// profiles keep the evaluation, the meter and the composite schedule of the limits.
pub(super) fn takes_signed_power(raw: &Value) -> bool {
    periods(raw).any(|period| {
        period
            .get("operationMode")
            .and_then(Value::as_str)
            .and_then(OperationMode::parse)
            .is_some_and(|mode| mode.takes_setpoint() || mode == OperationMode::Idle)
            || period.get("setpoint").is_some()
            || period.get("dischargeLimit").is_some()
    })
}

/// The operation modes of a profile (rule 4 of the admission): per purpose (K01.FR.111 to
/// FR.114), `ExternalLimits` and `ExternalSetpoint` in a `TxProfile` or `TxDefaultProfile`
/// only when it is `Dynamic` (the external system updates it, K29, Q05),
/// `LocalLoadBalancing` (Q09.FR.01), the supported modes (K01.FR.115) and the bidirectional
/// modes (K01.FR.116).
pub(super) fn check_modes(ctx: ModeContext, raw: &Value) -> Result<(), Refusal> {
    for period in periods(raw) {
        let text = period.get("operationMode").and_then(Value::as_str);
        let Some(mode) = OperationMode::of(text) else {
            return refuse(
                "InvalidOperationMode",
                format!("unknown operation mode {}", text.unwrap_or_default()),
            );
        };
        check_mode(ctx, mode)?;
    }
    Ok(())
}

fn check_mode(ctx: ModeContext, mode: OperationMode) -> Result<(), Refusal> {
    use ChargingProfilePurpose as P;
    use OperationMode as M;
    if mode == M::LocalLoadBalancing {
        return refuse("UnsupportedParam", "LocalLoadBalancing is not supported");
    }
    let purpose = ctx.purpose;
    let allowed = match purpose {
        P::ChargingStationMaxProfile | P::PriorityCharging => mode == M::ChargingOnly,
        P::ChargingStationExternalConstraints => {
            matches!(
                mode,
                M::ChargingOnly | M::ExternalLimits | M::ExternalSetpoint
            )
        }
        P::LocalGeneration => matches!(mode, M::ChargingOnly | M::ExternalLimits),
        P::TxProfile | P::TxDefaultProfile => true,
    };
    if !allowed {
        return refuse(
            "InvalidOperationMode",
            format!(
                "{} is not allowed in a {} (K01.FR.111 to FR.113)",
                mode.as_str(),
                purpose_text(purpose)
            ),
        );
    }
    if matches!(mode, M::ExternalLimits | M::ExternalSetpoint)
        && matches!(purpose, P::TxProfile | P::TxDefaultProfile)
        && !ctx.dynamic
    {
        return refuse(
            "InvalidOperationMode",
            format!(
                "{} needs external constraints, local generation or a Dynamic TxProfile or \
                 TxDefaultProfile, not a static {}",
                mode.as_str(),
                purpose_text(purpose)
            ),
        );
    }
    if !mode.supported() {
        return refuse(
            "InvalidOperationMode",
            format!("{} is not supported", mode.as_str()),
        );
    }
    if mode.bidirectional() && !ctx.bidirectional {
        return refuse(
            "InvalidOperationMode",
            format!(
                "{} needs a transaction with bidirectional power transfer (or \
                 V2XChargingCtrlr.Enabled without one)",
                mode.as_str()
            ),
        );
    }
    Ok(())
}

fn purpose_text(purpose: ChargingProfilePurpose) -> &'static str {
    purpose.as_str()
}

/// The V2X fields of one period (part of rule 4): the phase variants (`PhaseConflict`,
/// V2X.10), the curves of `LocalFrequency` (`UnsupportedParam`), `evseSleep` only in `Idle`
/// (K01.FR.126), no limit or setpoint in `Idle` (Q10.FR.02), a setpoint only in a setpoint
/// mode and always in `CentralSetpoint` and `CentralFrequency` (Q03.FR.02), a discharge limit
/// of at most 0 and a setpoint within `dischargeLimit` and `limit` (V2X.05).
pub(super) fn check_period(period: &Value) -> Result<(), Refusal> {
    let has = |key: &str| period.get(key).is_some();
    let number = |key: &str| period.get(key).and_then(Value::as_f64);
    let start = period
        .get("startPeriod")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    // An unknown mode was refused by `check_modes`.
    let mode = OperationMode::of(period.get("operationMode").and_then(Value::as_str))
        .unwrap_or(OperationMode::ChargingOnly);
    // Q10.FR.01/02: also the phase variants, so this comes before `PhaseConflict`.
    if mode == OperationMode::Idle
        && ["limit", "dischargeLimit", "setpoint", "setpointReactive"]
            .into_iter()
            .any(|key| has(key) || has(&format!("{key}_L2")) || has(&format!("{key}_L3")))
    {
        return refuse(
            "InvalidSchedule",
            format!("an Idle period has no limit or setpoint (period at {start} s)"),
        );
    }
    for key in [
        "limit_L2",
        "limit_L3",
        "dischargeLimit_L2",
        "dischargeLimit_L3",
        "setpoint_L2",
        "setpoint_L3",
        "setpointReactive_L2",
        "setpointReactive_L3",
    ] {
        if has(key) {
            return refuse("PhaseConflict", "limits per phase are not supported");
        }
    }
    for key in ["v2xBaseline", "v2xFreqWattCurve", "v2xSignalWattCurve"] {
        if has(key) {
            return refuse("UnsupportedParam", format!("{key} is not supported"));
        }
    }
    if period.get("evseSleep").and_then(Value::as_bool) == Some(true) && mode != OperationMode::Idle
    {
        return refuse(
            "InvalidSchedule",
            format!("evseSleep needs operationMode Idle (period at {start} s)"),
        );
    }
    if !mode.takes_setpoint() && (has("setpoint") || has("setpointReactive")) {
        return refuse(
            "InvalidSchedule",
            format!(
                "a setpoint needs a setpoint operation mode, not {} (period at {start} s)",
                mode.as_str()
            ),
        );
    }
    if matches!(
        mode,
        OperationMode::CentralSetpoint | OperationMode::CentralFrequency
    ) && !has("setpoint")
    {
        return refuse(
            "InvalidSchedule",
            format!("{} needs a setpoint (period at {start} s)", mode.as_str()),
        );
    }
    let discharge = number("dischargeLimit");
    if discharge.is_some_and(|value| value > 0.0) {
        return refuse(
            "InvalidSchedule",
            format!("dischargeLimit must be at most 0 (period at {start} s)"),
        );
    }
    if let Some(setpoint) = number("setpoint")
        && (number("limit").is_some_and(|limit| setpoint > limit)
            || discharge.is_some_and(|limit| setpoint < limit))
    {
        return refuse(
            "InvalidSchedule",
            format!("the setpoint lies outside dischargeLimit to limit (period at {start} s)"),
        );
    }
    Ok(())
}

// ---- evaluation ----------------------------------------------------------------------

/// What the leading period says at an instant, in watts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Lead {
    pub mode: OperationMode,
    /// The setpoint of the leading period.
    pub setpoint_w: Option<f64>,
    /// The discharge limits of the profiles in force merged: the one closest to 0 (at most 0).
    pub discharge_limit_w: Option<f64>,
}

impl Lead {
    pub(super) const CHARGING_ONLY: Self = Self {
        mode: OperationMode::ChargingOnly,
        setpoint_w: None,
        discharge_limit_w: None,
    };
}

/// The power the EVSE follows in watts (negative discharges), or `None` when the EV draws
/// what it accepts under `charge_cap_w` as without V2X. `Idle` draws nothing; a setpoint is
/// capped at `charge_cap_w` (V2X.03) and at `discharge_cap_w` below 0 (V2X.04);
/// `ExternalSetpoint` without a setpoint yet charges as `ChargingOnly`.
pub(super) fn command_w(lead: Lead, charge_cap_w: f64, discharge_cap_w: f64) -> Option<f64> {
    match lead.mode {
        OperationMode::Idle => Some(0.0),
        mode if mode.takes_setpoint() => lead
            .setpoint_w
            .map(|setpoint| setpoint.clamp(-discharge_cap_w.max(0.0), charge_cap_w.max(0.0))),
        _ => None,
    }
}

/// The most the EV discharges in watts: the merged discharge limit of the profiles, the
/// nominal power of the station and the EV's own maximum, or 0 when it may not discharge.
pub(super) fn discharge_cap_w(lead: Lead, nominal_w: f64, ev_max_w: Option<f64>) -> f64 {
    let Some(ev_max) = ev_max_w else {
        return 0.0;
    };
    let profile = lead.discharge_limit_w.map_or(f64::INFINITY, f64::abs);
    profile.min(nominal_w).min(ev_max).max(0.0)
}

/// The energy in Wh the EV gives back in `seconds` at `power_w` (positive), at most
/// `available_wh`, the energy above its minimum SoC.
pub(super) fn discharge_wh(power_w: f64, seconds: f64, available_wh: f64) -> f64 {
    if power_w <= 0.0 || seconds <= 0.0 {
        return 0.0;
    }
    (power_w * seconds / 3600.0).min(available_wh.max(0.0))
}

/// The measurands of `extra` not in `base`, appended to it (Q01.FR.33 to FR.35: a measurand in
/// both lists is reported once).
pub(super) fn merge_measurands<T: PartialEq + Copy>(mut base: Vec<T>, extra: &[T]) -> Vec<T> {
    for item in extra {
        if !base.contains(item) {
            base.push(*item);
        }
    }
    base
}

// ---- the actor -----------------------------------------------------------------------

/// `NotifyAllowedEnergyTransfer` (Q02.FR.05 to FR.07).
pub(super) const NOTIFY_ALLOWED_ENERGY_TRANSFER: &str = "NotifyAllowedEnergyTransfer";
/// `AFRRSignal` (Q08.FR.11).
pub(super) const AFRR_SIGNAL: &str = "AFRRSignal";

/// Which `TransactionEvent` measurand list a sample takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TxSampling {
    Started,
    Updated,
    Ended,
}

impl TxSampling {
    const fn variable(self) -> &'static str {
        match self {
            Self::Started => "TxStartedMeasurands",
            Self::Updated => "TxUpdatedMeasurands",
            Self::Ended => "TxEndedMeasurands",
        }
    }
}

/// `skip_serializing_if` of a register that is never negative.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
pub(super) fn is_zero(value: &f64) -> bool {
    *value <= 0.0
}

/// The EV of the battery model during a transaction.
#[derive(Clone, Copy)]
pub(super) struct EvState {
    /// The configuration with the target the EV announced last.
    pub config: EvConfig,
    /// The energy the battery holds above the start: import minus export, Wh.
    pub net_wh: f64,
    /// The lowest `net_wh`, at the EV's minimum SoC.
    pub min_net_wh: f64,
}

/// The transaction negotiated bidirectional power transfer: its last charging needs asked for
/// a `*_BPT` energy transfer and the CSMS did not reject them.
pub(super) fn negotiated_bpt(tx: &ActiveTx) -> bool {
    tx.iso15118.as_ref().is_some_and(|iso| {
        iso.requested_energy_transfer
            .as_deref()
            .is_some_and(|transfer| transfer.contains("BPT"))
            && iso.needs_status.as_deref() != Some("Rejected")
    })
}

impl Station2Actor {
    /// The measurands of a `TransactionEvent` sample of `evse`: those of `SampledDataCtrlr` and,
    /// on OCPP 2.1, those of `V2XChargingCtrlr` for the operation mode of the transaction
    /// (Q01.FR.33 to FR.35).
    pub(super) fn tx_measurands_at(&self, evse: u32, sampling: TxSampling) -> Vec<Measurand> {
        let base = match sampling {
            TxSampling::Started => self.tx_started_measurands(),
            TxSampling::Updated => self.tx_updated_measurands(),
            TxSampling::Ended => self.tx_ended_measurands(),
        };
        if self.protocol() != Protocol::V21 {
            return base;
        }
        let mode = self
            .active_tx(evse)
            .and_then(|tx| tx.operation_mode.as_deref())
            .unwrap_or(CHARGING_ONLY);
        let extra = self
            .dm
            .evse_measurands(V2X, sampling.variable(), Some(mode), evse);
        merge_measurands(base, &extra)
    }

    /// K01.FR.116: whether a bidirectional mode may be set for `evse`: its transaction
    /// negotiated bidirectional power transfer; without one, `V2XChargingCtrlr.Enabled` (of any
    /// EVSE for EVSE 0).
    pub(super) fn v2x_bidirectional(&self, evse: u32) -> bool {
        if self.protocol() != Protocol::V21 {
            return false;
        }
        match self.active_tx(evse) {
            Some(tx) => negotiated_bpt(tx),
            None if evse == 0 => self.evses.iter().any(|e| self.iso_v2x_enabled(e.id)),
            None => self.iso_v2x_enabled(evse),
        }
    }

    /// The most the EV on `evse` may discharge in watts, `None` when it may not: OCPP 2.1, an
    /// ISO 15118-20 EV with `max_discharge_w`, `V2XChargingCtrlr.Enabled`, a transaction that
    /// negotiated bidirectional power transfer and no priority charging. A swap battery never
    /// discharges.
    pub(super) fn v2x_discharge_max_w(&self, evse: u32) -> Option<f64> {
        let ev = self.config.ev?;
        let tx = self.active_tx(evse)?;
        let allowed = self.protocol() == Protocol::V21
            && tx.battery.is_none()
            && ev.iso15118 == EvIso15118::Iso20
            && self.iso_v2x_enabled(evse)
            && !tx.priority_charging
            && negotiated_bpt(tx);
        ev.max_discharge_w.filter(|_| allowed).map(f64::from)
    }

    /// The EV of the transaction on `evse`, when the battery model is on: the swap battery of
    /// a slot transaction, otherwise the EV model of the station.
    pub(super) fn v2x_ev_state(&self, evse: u32) -> Option<EvState> {
        let tx = self.active_tx(evse)?;
        let mut config = tx.battery.or(self.config.ev)?;
        if let Some(target) = tx.iso15118.as_ref().and_then(|iso| iso.target_soc) {
            config.target_soc = target;
        }
        let battery = f64::from(config.battery_wh);
        Some(EvState {
            config,
            net_wh: tx.energy_wh - tx.export_wh,
            min_net_wh: battery * (f64::from(config.min_soc) - f64::from(config.initial_soc))
                / 100.0,
        })
    }

    /// The power of a charging `evse` in watts while a V2X command applies (negative
    /// discharges): the setpoint as far as the EV accepts it, 0 in `Idle` and at the minimum
    /// SoC. `None` when the EV charges as without V2X.
    pub(super) fn v2x_power_w(&self, evse: u32) -> Option<f64> {
        let tx = self.active_tx(evse)?;
        if tx.charging_state != ChargingState::Charging || tx.limit_reached.is_some() {
            return None;
        }
        let command = self.sc_command_w(evse, self.clock.now_utc())?;
        let ev = self.v2x_ev_state(evse);
        let nominal = f64::from(self.config.nominal_power_w);
        Some(if command > 0.0 {
            ev.map_or(command, |ev| {
                EvCharge::new(ev.config, nominal, ev.net_wh).drawn_w(command)
            })
        } else if command < 0.0 && ev.is_some_and(|ev| ev.net_wh - ev.min_net_wh > 1e-9) {
            command
        } else {
            0.0
        })
    }

    /// The power `evse` exports now in watts.
    pub(super) fn v2x_export_w(&self, evse: u32) -> f64 {
        self.v2x_power_w(evse)
            .map_or(0.0, |power| (-power).max(0.0))
    }

    /// The EV on `evse` gives energy back now.
    pub(super) fn v2x_discharging(&self, evse: u32) -> bool {
        self.v2x_power_w(evse).is_some_and(|power| power < 0.0)
    }

    /// After the meters are settled: on OCPP 2.1 a transaction whose leading period changed
    /// its operation mode reports it with `OperationModeChanged` (K01.FR.110), and the timer
    /// waits for the next profile change of a transaction with V2X profiles.
    pub(super) fn v2x_after_settle(&mut self) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        let now = self.clock.now_utc();
        let mut next: Option<DateTime<Utc>> = None;
        for evse in self.active_tx_evses() {
            let mode = self.sc_v2x_lead(evse, now).mode.as_str();
            let reported = self
                .active_tx(evse)
                .map(|tx| tx.operation_mode.as_deref().unwrap_or(CHARGING_ONLY) == mode);
            if reported == Some(false) {
                self.report_operation_mode(evse, mode);
            }
            if let Some(at) = self.sc_next_change(evse, now) {
                next = Some(next.map_or(at, |earlier| earlier.min(at)));
            }
        }
        match next.and_then(|at| (at - now).to_std().ok()) {
            Some(delay) => self.timers.set(TimerKey2::V2xMode, delay),
            None => {
                self.timers.cancel(&TimerKey2::V2xMode);
            }
        }
    }

    fn report_operation_mode(&mut self, evse: u32, mode: &'static str) {
        if let Some(tx) = self.active_tx_mut(evse) {
            tx.operation_mode = (mode != CHARGING_ONLY).then(|| mode.to_owned());
        }
        self.mark_dirty();
        self.log(
            LogLevel::Info,
            format!("EVSE {evse}: operation mode {mode}"),
        );
        self.tx_event(
            evse,
            TransactionEventKind::Updated,
            TriggerReason::OperationModeChanged,
            EventExtra {
                operation_mode: Some(mode.to_owned()),
                ..EventExtra::default()
            },
        );
    }

    /// `NotifyAllowedEnergyTransfer` (Q02.FR.05 to FR.07): `Rejected` with `TxNotFound` for a
    /// transaction the station does not run; otherwise `Accepted`, and the EV of an ISO 15118
    /// transaction renegotiates: its charging needs go out again with the new list.
    pub(super) fn on_notify_allowed_energy_transfer(
        &mut self,
        payload: &Value,
        reply: ReplyHandle,
    ) {
        let tx_id = payload.get("transactionId").and_then(Value::as_str);
        let evse = self.active_tx_evses().into_iter().find(|evse| {
            self.active_tx(*evse)
                .is_some_and(|tx| Some(tx.id.0.as_str()) == tx_id)
        });
        let answer = if evse.is_some() {
            json!({"status": "Accepted"})
        } else {
            json!({"status": "Rejected", "statusInfo": {
                "reasonCode": "TxNotFound",
                "additionalInfo": "no such transaction is ongoing",
            }})
        };
        if let Err(error) = reply.accept_value(answer) {
            self.log(
                LogLevel::Warn,
                format!("could not reply to {NOTIFY_ALLOWED_ENERGY_TRANSFER}: {error}"),
            );
        }
        let Some(evse) = evse else {
            return;
        };
        let allowed = energy_transfers(
            payload
                .get("allowedEnergyTransfer")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
        self.log(
            LogLevel::Info,
            format!("EVSE {evse}: allowed energy transfer {}", allowed.join(",")),
        );
        let now = self.clock.now_utc();
        let offline = self.link.conn.is_none();
        // Before the EV handed over its needs (the token has not gone out yet), the list waits
        // on the transaction for the first needs.
        let Some(iso) = self
            .active_tx_mut(evse)
            .map(|tx| tx.iso15118.get_or_insert_with(IsoTx::default))
        else {
            return;
        };
        iso.allowed_energy_transfer = allowed;
        if iso.needs_at.is_some() {
            // The simulated service renegotiation (Q02.FR.06/07).
            iso.needs_at = Some(now);
            iso.needs_offline = offline;
            iso.needs_pending = true;
        }
        self.mark_dirty();
        self.iso_flush_needs();
    }

    /// `AFRRSignal`: the station runs no `LocalFrequency` period, so no
    /// `v2xSignalWattCurve` is active (Q08.FR.11).
    pub(super) fn on_afrr_signal(&mut self, reply: ReplyHandle) {
        let answer = json!({"status": "Rejected", "statusInfo": {
            "reasonCode": "NoSignalWattCurve",
            "additionalInfo": "no LocalFrequency period with a v2xSignalWattCurve is active",
        }});
        if let Err(error) = reply.accept_value(answer) {
            self.log(
                LogLevel::Warn,
                format!("could not reply to {AFRR_SIGNAL}: {error}"),
            );
        }
    }

    /// Mirrors the export registers, the operation modes and the power into the snapshot.
    pub(super) fn refresh_v2x_views(&mut self) {
        let views: Vec<(u64, Option<String>, f64)> = self
            .state
            .evses
            .iter()
            .map(|entry| {
                let evse = entry.id;
                let mode = self
                    .active_tx(evse)
                    .filter(|_| self.protocol() == Protocol::V21)
                    .map(|tx| {
                        tx.operation_mode
                            .clone()
                            .unwrap_or_else(|| CHARGING_ONLY.to_owned())
                    });
                let power = self
                    .v2x_power_w(evse)
                    .unwrap_or_else(|| self.evse_power_w(evse));
                (
                    whole(self.export_register_wh(evse)),
                    mode,
                    power.round() + 0.0,
                )
            })
            .collect();
        for (entry, (export, mode, power)) in self.state.evses.iter_mut().zip(views) {
            entry.export_wh = export;
            entry.operation_mode = mode;
            entry.power_w = power;
        }
    }
}

/// Whole Wh of a register.
fn whole(wh: f64) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a register is finite, not negative and far below u64::MAX"
    )]
    {
        wh.max(0.0).round() as u64
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ctx(purpose: ChargingProfilePurpose, dynamic: bool, bidirectional: bool) -> ModeContext {
        ModeContext {
            purpose,
            dynamic,
            bidirectional,
        }
    }

    fn with_mode(mode: &str) -> Value {
        json!({"chargingSchedule": [{"chargingSchedulePeriod": [
            {"startPeriod": 0, "limit": 1000.0, "operationMode": mode}
        ]}]})
    }

    fn code(result: Result<(), Refusal>) -> &'static str {
        result.err().map_or("Accepted", |(code, _)| code)
    }

    #[test]
    fn the_modes_follow_the_purpose_the_support_and_the_transaction() {
        use ChargingProfilePurpose as P;
        let cases = [
            (P::TxProfile, false, true, "CentralSetpoint", "Accepted"),
            (
                P::TxDefaultProfile,
                false,
                true,
                "CentralFrequency",
                "Accepted",
            ),
            (P::TxDefaultProfile, false, true, "Idle", "Accepted"),
            (
                P::TxProfile,
                false,
                false,
                "CentralSetpoint",
                "InvalidOperationMode",
            ),
            (P::TxProfile, false, false, "Idle", "InvalidOperationMode"),
            (P::TxProfile, false, false, "ChargingOnly", "Accepted"),
            (P::TxProfile, true, false, "ExternalSetpoint", "Accepted"),
            (
                P::TxProfile,
                false,
                true,
                "ExternalSetpoint",
                "InvalidOperationMode",
            ),
            (P::TxProfile, true, true, "ExternalLimits", "Accepted"),
            (
                P::TxProfile,
                true,
                true,
                "LocalFrequency",
                "InvalidOperationMode",
            ),
            (
                P::TxProfile,
                true,
                true,
                "LocalLoadBalancing",
                "UnsupportedParam",
            ),
            (P::TxProfile, true, true, "Turbo", "InvalidOperationMode"),
            (
                P::ChargingStationMaxProfile,
                false,
                true,
                "CentralSetpoint",
                "InvalidOperationMode",
            ),
            (
                P::PriorityCharging,
                false,
                true,
                "Idle",
                "InvalidOperationMode",
            ),
            (
                P::ChargingStationExternalConstraints,
                false,
                true,
                "ExternalSetpoint",
                "Accepted",
            ),
            (
                P::ChargingStationExternalConstraints,
                false,
                true,
                "CentralSetpoint",
                "InvalidOperationMode",
            ),
            (
                P::LocalGeneration,
                false,
                true,
                "ExternalLimits",
                "Accepted",
            ),
            (
                P::LocalGeneration,
                false,
                true,
                "ExternalSetpoint",
                "InvalidOperationMode",
            ),
        ];
        for (purpose, dynamic, bidirectional, mode, expected) in cases {
            assert_eq!(
                code(check_modes(
                    ctx(purpose, dynamic, bidirectional),
                    &with_mode(mode)
                )),
                expected,
                "{purpose:?} {mode} dynamic={dynamic} bidirectional={bidirectional}"
            );
        }
    }

    #[test]
    fn the_fields_follow_the_mode() {
        let cases = [
            (
                json!({"startPeriod": 0, "limit": 1.0, "limit_L2": 1.0}),
                "PhaseConflict",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": 1.0, "setpoint_L3": 1.0}),
                "PhaseConflict",
            ),
            (
                json!({"startPeriod": 0, "limit": 1.0, "dischargeLimit_L2": -1.0}),
                "PhaseConflict",
            ),
            (
                json!({"startPeriod": 0, "limit": 1.0, "v2xBaseline": 1.0}),
                "UnsupportedParam",
            ),
            (
                json!({"startPeriod": 0, "limit": 1.0, "evseSleep": true}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "evseSleep": true}),
                "Accepted",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "preconditioningRequest": true}),
                "Accepted",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "limit": 0.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "dischargeLimit": 0.0}),
                "InvalidSchedule",
            ),
            // Q10.FR.01/02: the phase variants are no limit or setpoint of an Idle period either.
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "limit_L2": 0.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "Idle", "setpointReactive_L3": 0.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "limit": 1.0, "setpoint": 1.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "limit": 1.0, "dischargeLimit": -1.0}),
                "Accepted",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint"}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -3000.0}),
                "Accepted",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "ExternalSetpoint"}),
                "Accepted",
            ),
            // V2X.05: -750 W is outside -500 W to 1000 W.
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -750.0,
                       "limit": 1000.0, "dischargeLimit": -500.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": 1500.0,
                       "limit": 1000.0}),
                "InvalidSchedule",
            ),
            (
                json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -500.0,
                       "limit": 1000.0, "dischargeLimit": -500.0, "setpointReactive": 10.0}),
                "Accepted",
            ),
        ];
        for (period, expected) in cases {
            assert_eq!(code(check_period(&period)), expected, "{period}");
        }
    }

    #[test]
    fn a_setpoint_is_capped_by_the_limits() {
        let lead = |mode, setpoint| Lead {
            mode,
            setpoint_w: setpoint,
            discharge_limit_w: None,
        };
        let central = OperationMode::CentralSetpoint;
        assert_eq!(
            command_w(lead(central, Some(2000.0)), 1000.0, 5000.0),
            Some(1000.0)
        );
        assert_eq!(
            command_w(lead(central, Some(-2000.0)), 1000.0, 1000.0),
            Some(-1000.0)
        );
        assert_eq!(
            command_w(lead(central, Some(-2000.0)), 1000.0, 0.0),
            Some(0.0)
        );
        assert_eq!(
            command_w(lead(central, Some(500.0)), 1000.0, 0.0),
            Some(500.0)
        );
        assert_eq!(
            command_w(lead(OperationMode::Idle, None), 1000.0, 1000.0),
            Some(0.0)
        );
        assert_eq!(
            command_w(lead(OperationMode::ChargingOnly, None), 1000.0, 0.0),
            None
        );
        assert_eq!(
            command_w(lead(OperationMode::ExternalSetpoint, None), 1000.0, 0.0),
            None
        );
        let limited = Lead {
            discharge_limit_w: Some(-1500.0),
            ..lead(central, Some(-4000.0))
        };
        assert_eq!(discharge_cap_w(limited, 11_000.0, Some(3000.0)), 1500.0);
        assert_eq!(discharge_cap_w(limited, 1000.0, Some(3000.0)), 1000.0);
        assert_eq!(discharge_cap_w(limited, 11_000.0, None), 0.0);
        assert_eq!(
            discharge_cap_w(Lead::CHARGING_ONLY, 11_000.0, Some(3000.0)),
            3000.0
        );
    }

    #[test]
    fn discharging_stops_at_the_minimum_soc() {
        assert!((discharge_wh(3600.0, 2.0, 100.0) - 2.0).abs() < 1e-9);
        assert!((discharge_wh(3600.0, 20.0, 5.0) - 5.0).abs() < 1e-9);
        assert!(discharge_wh(3600.0, 2.0, -1.0).abs() < 1e-9);
        assert!(discharge_wh(0.0, 2.0, 100.0).abs() < 1e-9);
    }

    #[test]
    fn measurands_in_both_lists_are_reported_once() {
        assert_eq!(merge_measurands(vec![1, 2], &[2, 3, 3]), vec![1, 2, 3]);
    }

    #[test]
    fn only_v2x_content_marks_a_profile() {
        assert!(!is_v2x_profile(&with_mode("ChargingOnly")));
        assert!(is_v2x_profile(&with_mode("Idle")));
        assert!(is_v2x_profile(&with_mode("ExternalLimits")));
        assert!(!takes_signed_power(&with_mode("ExternalLimits")));
        assert!(takes_signed_power(&with_mode("Idle")));
        assert!(takes_signed_power(&with_mode("ExternalSetpoint")));
        assert!(is_v2x_profile(
            &json!({"chargingSchedule": [{"chargingSchedulePeriod": [
                {"startPeriod": 0, "limit": 1.0, "dischargeLimit": -1.0}
            ]}]})
        ));
        assert!(needs_limit(None) && needs_limit(Some("ExternalLimits")));
        assert!(!needs_limit(Some("CentralSetpoint")) && !needs_limit(Some("Idle")));
    }
}
