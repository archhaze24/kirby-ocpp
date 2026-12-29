//! Smart charging of the OCPP 2.x station (use case group K).
//!
//! The CSMS shapes the power of an EVSE (or the whole station) with charging profiles:
//! `SetChargingProfile` installs one, `ClearChargingProfile` removes some,
//! `GetChargingProfiles` reports the installed ones and `GetCompositeSchedule` reports the
//! limit that results from all of them. A `RequestStartTransaction` may carry a `TxProfile`
//! (K05). A simulated external system (an energy management system) limits the station with
//! `ChargingStationExternalConstraints` profiles (K11 to K13) and, on OCPP 2.1, reports local
//! generation (K27) and updates Dynamic limits (K29).
//!
//! # Evaluation
//!
//! The limit math is the one of the 1.6 station ([`crate::station::smart_charging`]). An
//! adapter turns each stored 2.x profile into the 1.6 form and runs that code:
//!
//! * the EVSE id is the connector id (EVSE 0 is the station);
//!   `ChargingStationMaxProfile` is the 1.6 `ChargePointMaxProfile`;
//! * only `chargingSchedule[0]` counts (a request with more schedules is rejected, except a
//!   `TxProfile` of an ISO 15118 transaction with up to three, of which the EV picks the
//!   first);
//! * `validTo` is exclusive in 2.x (K01.FR.37) and inclusive in 1.6, so the adapter hands
//!   over `validTo` minus one nanosecond;
//! * a `TxProfile` is evaluated only for the transaction it names; the 2.x transaction id is a
//!   string, so the adapter binds every `TxProfile` to one fixed 1.6 id and drops the ones of
//!   other transactions before the call;
//! * `ChargingStationExternalConstraints` profiles are evaluated apart from the rest and cap
//!   the result: at every instant the limit is the lower of both. On EVSE 0 such a profile
//!   acts like a max profile, on another EVSE like a default profile of that EVSE;
//! * `LocalGeneration` profiles (OCPP 2.1) are evaluated apart too and added on top of that
//!   result (SC.01): on an EVSE to its limit, on EVSE 0 to the station cap (the max profile
//!   and the external constraints of EVSE 0), never above the nominal power.
//!
//! The composite schedule compares limits in watts like the meter, then expresses the
//! result in the selected rate unit. Where no profile applies, the schedule shows the
//! station's nominal power. `SmartChargingCtrlr.Enabled` false makes every profile inert.
//!
//! # Admission
//!
//! See [`admit`]: the first rule that fails decides the `reasonCode` of the `Rejected` answer.
//! Profiles that the station does not implement are refused with the code OCPP 2.1 names for
//! them: the operation modes and V2X fields the rules of `station2::v2x` refuse, the offline and
//! the ISO 15118 fields.
//!
//! # V2X
//!
//! On OCPP 2.1 the leading period may carry a setpoint mode or `Idle`; `bidirectional`
//! evaluates it next to the adapter, which keeps computing the charging limit.
//!
//! # State
//!
//! A profile is stored as the validated JSON that arrived (`StoredProfile2`), so a
//! `ReportChargingProfiles` can retain its optional fields, together with the parsed copy the
//! evaluation uses. A new profile replaces the stored one with the same id, and the one with
//! the same EVSE, purpose and stack level. A `TxProfile` ends with its transaction. Everything
//! else survives a restart (K01.FR.27).

mod admission;
mod bidirectional;
mod dynamic;
mod eval;
mod external;
mod report;

pub(super) use self::bidirectional::Flow;
pub(super) use self::external::ExternalUpdate;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use self::admission::{Admit, Limits, Origin, Rejection, admit, has_room, install, reject};
use self::eval::{Eval, TxView, legacy_of, legacy_unit, wire_composite};
use self::report::report_requests;
use super::actor::{Station2Actor, TimerKey2};
use super::command::Outcome2;
use super::link::sanitize;
use super::types::Origin2;
use crate::error::{CallError, StationError};
use crate::ids::TxId;
use crate::ocpp::Protocol;
use crate::ocpp::action::Action;
use crate::ocpp::frame::ErrorCode;
use crate::ocpp::responder::Responder;
use crate::ocpp::v2::messages::{
    ChargingProfile, ChargingProfileKind, ChargingProfilePurpose, ChargingProfileStatus,
    ClearChargingProfile, ClearChargingProfileRequest, ClearChargingProfileResponse,
    ClearChargingProfileStatus, CompositeScheduleStatus, GetChargingProfileStatus,
    GetChargingProfiles, GetChargingProfilesRequest, GetChargingProfilesResponse,
    GetCompositeSchedule, GetCompositeScheduleRequest, GetCompositeScheduleResponse,
    NotifyPriorityCharging, NotifyPriorityChargingRequest, PriorityChargingStatus,
    ReportChargingProfilesRequest, SetChargingProfile, SetChargingProfileRequest,
    SetChargingProfileResponse, UpdateDynamicSchedule, UpdateDynamicScheduleRequest,
    UpdateDynamicScheduleResponse, UsePriorityCharging, UsePriorityChargingRequest,
    UsePriorityChargingResponse,
};
use crate::ocpp::v2::types::{ChargingState, StatusInfo};
use crate::platform::time::Instant;
use crate::station::LogLevel;
use crate::station::charging_profiles::StoredProfile as LegacyStored;
use crate::station::metering::{PowerModel, energy_wh_for};
use crate::station::smart_charging::{MAX_COMPOSITE_DURATION_S, MAX_COMPOSITE_PERIODS};

/// The most profiles the station holds (`SmartChargingCtrlr.Entries` maximum).
pub(super) const MAX_PROFILES: i32 = 10;
const MAX_PROFILE_BYTES: usize = 64 * 1024;
const MAX_PRIORITY_NOTICES: usize = 16;
const NS: TimeDelta = TimeDelta::nanoseconds(1);

/// `chargingLimitSource` of the profiles the CSMS sets.
const CSMS_SOURCE: &str = "CSO";
/// `chargingLimitSource` of the limits of the simulated external system.
const EXTERNAL_SOURCE: &str = "EMS";

/// The 1.6 transaction every `TxProfile` is bound to during evaluation.
const BOUND: TxId = TxId::Local(0);

/// A charging profile as stored and persisted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredProfile2 {
    /// The EVSE the profile was set for; 0 is the station.
    pub evse: u32,
    /// The validated `ChargingProfileType`, including the latest Dynamic limit and timestamp.
    pub profile: Value,
    /// The transaction a `TxProfile` belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
    /// When the profile was installed: the start of a schedule that names none.
    pub installed_at: DateTime<Utc>,
    /// The `chargingLimitSource`: `CSO` for the CSMS, `EMS` for an external limit.
    pub source: String,
}

/// The charging profiles as persisted. `TxProfile`s are left out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartChargingPersist {
    pub profiles: Vec<StoredProfile2>,
    #[serde(default)]
    pub protocol: Option<String>,
}

/// An installed profile with the parsed copies the evaluation reads.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    stored: StoredProfile2,
    typed: ChargingProfile,
    legacy: LegacyStored,
    dynamic: Option<DynamicState>,
}

#[derive(Debug, Clone, Default)]
struct DynamicState {
    /// A queued pull and its answer are only valid while this revision is installed.
    revision: Arc<()>,
    retry_at: Option<Instant>,
}

impl Entry {
    /// Parses a stored profile; `Err` for one the station cannot evaluate.
    fn new(stored: StoredProfile2) -> Result<Self, String> {
        let typed: ChargingProfile =
            serde_json::from_value(stored.profile.clone()).map_err(|error| error.to_string())?;
        Self::from_typed(stored, typed).ok_or_else(|| "the profile cannot be evaluated".to_owned())
    }

    fn from_typed(stored: StoredProfile2, typed: ChargingProfile) -> Option<Self> {
        let legacy = legacy_of(&stored, &typed)?;
        let dynamic = (typed.charging_profile_kind == ChargingProfileKind::Dynamic)
            .then(DynamicState::default);
        Some(Self {
            stored,
            typed,
            legacy,
            dynamic,
        })
    }

    fn id(&self) -> i32 {
        self.typed.id
    }

    fn purpose(&self) -> ChargingProfilePurpose {
        self.typed.charging_profile_purpose
    }

    fn is_external(&self) -> bool {
        self.purpose() == ChargingProfilePurpose::ChargingStationExternalConstraints
    }

    /// A `LocalGeneration` profile (K27): evaluated apart and added to the limit.
    fn is_local_generation(&self) -> bool {
        self.purpose() == ChargingProfilePurpose::LocalGeneration
    }

    /// Set by the simulated external system (external constraints and its local generation):
    /// the CSMS can neither clear nor update it.
    fn by_external_system(&self) -> bool {
        self.stored.source == EXTERNAL_SOURCE
    }

    fn id_allowed(&self, maximum: i32) -> bool {
        admission::id_allowed(&self.typed, self.by_external_system(), maximum)
    }

    /// `validTo` is exclusive (K01.FR.37).
    fn expired(&self, now: DateTime<Utc>) -> bool {
        self.typed.valid_to.is_some_and(|to| to <= now)
    }

    fn dynamic_end(&self) -> Option<DateTime<Utc>> {
        let duration = self.legacy.profile.charging_schedule.duration?;
        self.typed
            .dyn_update_time?
            .checked_add_signed(TimeDelta::seconds(i64::from(duration)))
    }

    fn valid_until(&self) -> Option<DateTime<Utc>> {
        self.legacy
            .profile
            .valid_to
            .into_iter()
            .chain(self.dynamic_end())
            .min()
    }

    fn priority_on(&self, evse: u32) -> bool {
        self.purpose() == ChargingProfilePurpose::PriorityCharging
            && (self.stored.evse == evse || self.stored.evse == 0)
    }

    fn pull_interval(&self) -> Option<TimeDelta> {
        TimeDelta::try_seconds(self.typed.dyn_update_interval?.max(1))
    }

    /// The same profile for the transaction `tx_id`, installed at `now`.
    fn bound(mut self, tx_id: &str, now: DateTime<Utc>) -> Self {
        self.stored.transaction_id = Some(tx_id.to_owned());
        self.stored.installed_at = now;
        self.legacy.installed_at = Some(now);
        if let Some(object) = self.stored.profile.as_object_mut() {
            object.insert("transactionId".to_owned(), Value::String(tx_id.to_owned()));
        }
        self.typed.transaction_id = Some(tx_id.to_owned());
        self
    }
}

// ---- state ---------------------------------------------------------------------------

/// A `TxProfile` of an accepted remote start that waits for its transaction.
#[derive(Debug)]
struct PendingStart {
    remote_start_id: i32,
    entry: Entry,
}

/// The installed profiles and the reports in progress.
#[derive(Debug, Default)]
pub(crate) struct SmartCharging {
    entries: Vec<Entry>,
    pending: BTreeMap<u32, PendingStart>,
    /// `ReportChargingProfiles` requests still to send, in order.
    reports: VecDeque<ReportChargingProfilesRequest>,
    report_in_flight: bool,
    priority_notices: VecDeque<NotifyPriorityChargingRequest>,
    priority_notice_in_flight: bool,
    dynamic_pulls: BTreeSet<i32>,
}

impl SmartCharging {
    fn admit(
        &self,
        evse: i32,
        raw: &Value,
        ctx: &Admit<'_>,
        now: DateTime<Utc>,
        source: &str,
    ) -> Result<Entry, Rejection> {
        let entry = admit(&self.entries, evse, raw, ctx, now, source)?;
        if self
            .pending
            .values()
            .any(|pending| pending.entry.id() == entry.id())
        {
            return Err(reject(
                "InvalidProfileId",
                "the id belongs to a pending remote start",
            ));
        }
        let max = ctx.limits.max_entries;
        let available = max.saturating_sub(self.pending.len());
        let has_room = if ctx.origin == Origin::RemoteStart {
            self.entries.len() < available
        } else {
            has_room(&self.entries, &entry, available)
        };
        if !has_room {
            return Err(reject("TooManyElements", format!("at most {max} profiles")));
        }
        Ok(entry)
    }

    /// A report is queued or on its way.
    fn report_busy(&self) -> bool {
        self.report_in_flight || !self.reports.is_empty()
    }
}

fn status_info(reason: &str, info: &str) -> StatusInfo {
    StatusInfo {
        reason_code: reason.to_owned(),
        additional_info: Some(info.to_owned()),
        custom_data: None,
    }
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl Station2Actor {
    fn sc_limits(&self) -> Limits {
        Limits {
            evse_count: u32::try_from(self.evses.len()).unwrap_or(u32::MAX),
            phases: self.config.phases.clamp(1, 3),
            max_stack: self.smart_stack_limit(),
            max_periods: self.smart_period_limit(),
            max_entries: usize::try_from(MAX_PROFILES).unwrap_or(usize::MAX),
            max_external_id: self.smart_max_external_id(),
            units: self.smart_rate_units(),
            purposes: self.smart_additional_purposes(),
            tx_schedules: 1,
            bidirectional: false,
        }
    }

    /// An installed profile or an accepted remote start that needs its current ID.
    pub(super) fn sc_conflicting_id(&self, maximum: i32) -> Option<i32> {
        let now = self.clock.now_utc();
        self.charging
            .entries
            .iter()
            .filter(|entry| !entry.expired(now))
            .chain(self.charging.pending.values().map(|start| &start.entry))
            .find(|entry| !entry.id_allowed(maximum))
            .map(Entry::id)
    }

    /// The evaluation of the installed profiles; inert while smart charging is disabled.
    fn sc_eval(&self) -> Eval<'_> {
        let entries: &[Entry] = if self.smart_charging_enabled() {
            &self.charging.entries
        } else {
            &[]
        };
        Eval {
            entries,
            model: PowerModel::from_config(&self.config),
            evse_count: u32::try_from(self.evses.len()).unwrap_or(u32::MAX),
        }
    }

    fn sc_tx_view(&self, evse: u32) -> Option<TxView<'_>> {
        self.active_tx(evse).map(|tx| TxView {
            id: &tx.id.0,
            started_at: tx.started_at,
            relative_start: if self.protocol() == Protocol::V21 {
                tx.ready_at
            } else {
                Some(tx.started_at)
            },
            priority_charging: self.protocol() == Protocol::V21 && tx.priority_charging,
            bidirectional: self.protocol() == Protocol::V21 && super::v2x::negotiated_bpt(tx),
        })
    }

    /// The power in watts an EVSE may draw now: the nominal power under the limit in force.
    pub(super) fn sc_offered_w(&self, evse: u32) -> f64 {
        if self.active_tx(evse).is_some_and(|tx| {
            tx.limit_reached.is_some()
                || (self.protocol() == Protocol::V21
                    && tx.charging_state == ChargingState::SuspendedEvse)
        }) {
            return 0.0;
        }
        self.sc_effective_limit_w(evse, self.clock.now_utc())
    }

    fn sc_effective_limit_w(&self, evse: u32, at: DateTime<Utc>) -> f64 {
        let eval = self.sc_eval();
        eval.model.effective_w(eval.limit_w(
            evse,
            self.sc_tx_view(evse),
            self.charging_evse_count(),
            at,
        ))
    }

    /// What the snapshot shows of the profiles of an EVSE: the power they allow when that is
    /// below the nominal power, and whether an external constraint covers it.
    pub(super) fn sc_view(&self, evse: u32) -> (Option<f64>, bool) {
        let eval = self.sc_eval();
        let offered = self.sc_offered_w(evse);
        let limited = offered < eval.model.nominal_w;
        let external = eval.entries.iter().any(|entry| {
            entry.is_external() && (entry.stored.evse == evse || entry.stored.evse == 0)
        });
        (limited.then_some(offered), external)
    }

    /// ISO 15118: the composite schedule of `evse` for `duration_s` in `unit`, which the EV
    /// follows (K15.FR.19, K18.FR.19). It starts at the next whole second, so a profile that
    /// started within the current second covers its first period.
    pub(super) fn sc_ev_schedule(
        &self,
        evse: u32,
        duration_s: i32,
        unit: crate::ocpp::v2::messages::ChargingRateUnit,
    ) -> Option<crate::ocpp::v2::messages::CompositeSchedule> {
        use chrono::Timelike;
        let now = self.clock.now_utc();
        let start = if now.nanosecond() == 0 {
            now
        } else {
            now.with_nanosecond(0)?
                .checked_add_signed(TimeDelta::seconds(1))?
        };
        if let Some(schedule) = self.sc_v2x_composite(evse, duration_s, Some(unit), Some(start)) {
            return Some(schedule);
        }
        let composite = self
            .sc_eval()
            .composite(
                evse,
                duration_s,
                Some(legacy_unit(unit)),
                start,
                self.sc_tx_view(evse),
            )
            .ok()?;
        let request = GetCompositeScheduleRequest {
            duration: duration_s,
            charging_rate_unit: Some(unit),
            evse_id: i32::try_from(evse).ok()?,
            custom_data: None,
        };
        Some(wire_composite(composite, &request))
    }

    /// Profiles installed.
    pub(super) fn sc_profile_count(&self) -> usize {
        self.charging.entries.len()
    }

    /// The energy in Wh an EVSE draws in `elapsed` from `from`, under the limit in force.
    pub(super) fn sc_energy_wh(&self, evse: u32, from: DateTime<Utc>, elapsed: Duration) -> f64 {
        let eval = self.sc_eval();
        let ev = self.ev_charge(evse);
        if eval.entries.is_empty() {
            return ev.map_or_else(
                || energy_wh_for(eval.model.nominal_w, elapsed),
                |mut ev| ev.energy_wh(eval.model.nominal_w, elapsed.as_secs_f64()),
            );
        }
        let to = chrono::Duration::from_std(elapsed)
            .ok()
            .and_then(|elapsed| from.checked_add_signed(elapsed))
            .unwrap_or(from);
        let tx = self.sc_tx_view(evse);
        let charging = self.charging_evse_count();
        if let Some(mut ev) = ev {
            eval.energy_wh_with(evse, tx, charging, (from, to), |power, seconds| {
                ev.energy_wh(power, seconds)
            })
        } else {
            eval.energy_wh(evse, tx, charging, from, to)
        }
    }

    /// `SmartChargingCtrlr.Entries`: the profiles installed and not expired.
    pub(super) fn charging_profile_count(&self) -> usize {
        let now = self.clock.now_utc();
        self.charging
            .entries
            .iter()
            .filter(|entry| !entry.expired(now))
            .count()
    }

    /// Drops the profiles whose `validTo` has passed.
    fn sc_prune(&mut self, now: DateTime<Utc>) {
        let before = self.charging.entries.len();
        self.charging.entries.retain(|entry| !entry.expired(now));
        if self.charging.entries.len() != before {
            self.arm_dynamic_profiles();
            self.mark_dirty();
        }
    }

    /// A station reboot keeps the same profiles as the state file. After a
    /// TxResumed event the CSMS can send the transaction profile again (B13.FR.31).
    pub(super) fn sc_reboot(&mut self) {
        self.charging.pending.clear();
        self.charging
            .entries
            .retain(|entry| entry.purpose() != ChargingProfilePurpose::TxProfile);
        self.arm_dynamic_profiles();
    }

    /// A transaction ended: its `TxProfile`s end with it (K01.FR.04).
    pub(super) fn sc_tx_ended(&mut self, tx_id: &str) {
        self.charging.entries.retain(|entry| {
            !(entry.purpose() == ChargingProfilePurpose::TxProfile
                && entry.stored.transaction_id.as_deref() == Some(tx_id))
        });
        self.arm_dynamic_profiles();
    }

    /// A transaction started on `evse`: binds the `TxProfile` its remote start carried (K05).
    pub(super) fn sc_tx_started(&mut self, evse: u32, tx_id: &str, remote_start_id: Option<i32>) {
        if let Some(id) = remote_start_id
            && let Some(pending) = self.sc_take_pending(evse, id)
        {
            self.sc_bind(pending.entry, tx_id);
        }
    }

    fn sc_bind(&mut self, entry: Entry, tx_id: &str) {
        let now = self.clock.now_utc();
        let entry = entry.bound(tx_id, now);
        self.log(
            LogLevel::Info,
            format!("TxProfile {} installed for the remote start", entry.id()),
        );
        install(&mut self.charging.entries, entry);
        self.arm_dynamic_profiles();
        // The profile may have replaced a stored one.
        self.mark_dirty();
    }

    fn sc_take_pending(&mut self, evse: u32, remote_start_id: i32) -> Option<PendingStart> {
        if self
            .charging
            .pending
            .get(&evse)
            .is_some_and(|pending| pending.remote_start_id == remote_start_id)
        {
            self.charging.pending.remove(&evse)
        } else {
            None
        }
    }

    /// Releases the profile reservation of a remote start that will not use it.
    pub(super) fn sc_forget_pending(&mut self, evse: u32, remote_start_id: i32) {
        self.sc_take_pending(evse, remote_start_id);
    }

    /// The profile of a `RequestStartTransaction` (K05). `Ok` when it is accepted or ignored
    /// (smart charging is disabled, K05.FR.04); the profile is installed when the transaction
    /// starts. `Err` carries the answer to send (K05.FR.05).
    pub(super) fn sc_remote_start_profile(
        &mut self,
        evse: u32,
        raw: &Value,
        remote_start_id: i32,
    ) -> Result<(), StatusInfo> {
        if !self.smart_charging_enabled() {
            self.log(
                LogLevel::Info,
                "RequestStartTransaction: the charging profile is ignored (smart charging is disabled)"
                    .to_owned(),
            );
            return Ok(());
        }
        let now = self.clock.now_utc();
        self.sc_prune(now);
        let mut limits = self.sc_limits();
        limits.bidirectional = self.v2x_bidirectional(evse);
        let ctx = Admit {
            origin: Origin::RemoteStart,
            limits: &limits,
            active_tx: None,
        };
        let entry = self
            .charging
            .admit(
                i32::try_from(evse).unwrap_or(i32::MAX),
                raw,
                &ctx,
                now,
                CSMS_SOURCE,
            )
            .map_err(|rejection| rejection.status_info())?;
        if self.charging.pending.contains_key(&evse) {
            return Err(status_info(
                "Occupied",
                "the EVSE has a pending remote start",
            ));
        }
        self.charging.pending.insert(
            evse,
            PendingStart {
                remote_start_id,
                entry,
            },
        );
        Ok(())
    }

    // ---- persistence ------------------------------------------------------------------

    /// The profiles for the state file.
    pub(super) fn sc_persist(&self) -> SmartChargingPersist {
        SmartChargingPersist {
            protocol: Some(self.protocol().token().to_owned()),
            profiles: self
                .charging
                .entries
                .iter()
                .filter(|entry| entry.purpose() != ChargingProfilePurpose::TxProfile)
                .map(|entry| entry.stored.clone())
                .collect(),
        }
    }

    /// Restore unexpired profiles for known EVSEs with unique IDs in range, supported purposes and
    /// supported rate units. A `TxProfile` ends with its transaction.
    pub(super) fn sc_restore(&mut self, persisted: SmartChargingPersist) {
        let protocol = self.protocol().token();
        if let Some(stored) = persisted
            .protocol
            .as_deref()
            .filter(|stored| *stored != protocol)
        {
            self.log(
                LogLevel::Warn,
                format!(
                    "charging profiles stored by {} are not restored on {protocol}",
                    sanitize(stored)
                ),
            );
            return;
        }
        let limits = self.sc_limits();
        let now = self.clock.now_utc();
        let mut entries: Vec<Entry> = Vec::new();
        for stored in persisted.profiles {
            // Only the object form is ever written; anything else is a damaged file.
            if stored.evse > limits.evse_count
                || entries.len() >= limits.max_entries
                || !stored.profile.is_object()
            {
                continue;
            }
            let Ok(entry) = Entry::new(stored) else {
                continue;
            };
            if entry.purpose() == ChargingProfilePurpose::TxProfile
                || (self.protocol() != Protocol::V21 && entry.dynamic.is_some())
                || !limits.supports_purpose(entry.purpose())
                || limits
                    .max_external_id
                    .is_some_and(|max| !entry.id_allowed(max))
                || entry
                    .typed
                    .charging_schedule
                    .iter()
                    .any(|schedule| !limits.units.contains(&schedule.charging_rate_unit))
                || entry.expired(now)
                || entries.iter().any(|known| known.id() == entry.id())
            {
                continue;
            }
            entries.push(entry);
        }
        self.charging.entries = entries;
        self.arm_dynamic_profiles();
    }

    // ---- priority charging (K21, K22) ------------------------------------------------

    pub(super) fn set_priority_charging(
        &mut self,
        evse: u32,
        activate: bool,
    ) -> Result<Outcome2, StationError> {
        if self.protocol() != Protocol::V21 {
            return Err(StationError::InvalidArgument(
                "priority charging requires OCPP 2.1".to_owned(),
            ));
        }
        self.change_priority_charging(evse, activate)
            .map_err(|error| StationError::InvalidArgument(error.info))?;
        self.flush_priority_notifications();
        Ok(Outcome2::Done)
    }

    fn change_priority_charging(&mut self, evse: u32, activate: bool) -> Result<(), Rejection> {
        let missing_tx = || reject("TxNotFound", "no ongoing transaction on the EVSE");
        let already_active = self
            .active_tx(evse)
            .ok_or_else(missing_tx)?
            .priority_charging;
        let now = self.clock.now_utc();
        if activate
            && !self.sc_eval().entries.iter().any(|entry| {
                entry.priority_on(evse)
                    && entry.typed.valid_from.is_none_or(|from| from <= now)
                    && entry.valid_until().is_none_or(|until| now <= until)
            })
        {
            return Err(reject(
                "NotFound",
                "no priority charging profile applies to the EVSE",
            ));
        }
        if already_active == activate {
            return Ok(());
        }
        self.settle_meters();
        let tx = self.active_tx_mut(evse).ok_or_else(missing_tx)?;
        tx.priority_charging = activate;
        let request = NotifyPriorityChargingRequest {
            transaction_id: tx.id.0.clone(),
            activated: activate,
            custom_data: None,
        };
        let notices = &mut self.charging.priority_notices;
        if notices.len() == MAX_PRIORITY_NOTICES {
            notices.pop_front();
        }
        notices.push_back(request);
        self.mark_dirty();
        Ok(())
    }

    pub(super) fn flush_priority_notifications(&mut self) {
        if self.charging.priority_notice_in_flight
            || self.link.conn.is_none()
            || self
                .may_send(NotifyPriorityCharging::NAME, Origin2::Station)
                .is_err()
        {
            return;
        }
        let Some(request) = self.charging.priority_notices.pop_front() else {
            return;
        };
        self.charging.priority_notice_in_flight = true;
        let retry = request.clone();
        self.call::<NotifyPriorityCharging>(Origin2::Station, &request, move |actor, result| {
            actor.charging.priority_notice_in_flight = false;
            if matches!(
                result,
                Err(CallError::Closed { .. }
                    | CallError::NotConnected
                    | CallError::NotRegistered { .. })
            ) {
                let notices = &mut actor.charging.priority_notices;
                if notices.len() < MAX_PRIORITY_NOTICES {
                    notices.push_front(retry);
                }
            } else {
                actor.flush_priority_notifications();
            }
        });
    }
}

// ---- CALL handlers -------------------------------------------------------------------

/// Answers a CSMS request with `NotSupported` while smart charging is off (K01.FR.29).
fn refuse_when_disabled<A: crate::ocpp::action::Action>(
    actor: &Station2Actor,
    responder: Responder<A>,
) -> Option<Responder<A>> {
    if actor.smart_charging_enabled() {
        return Some(responder);
    }
    actor.respond_error(
        responder,
        ErrorCode::NotSupported,
        "smart charging is disabled (SmartChargingCtrlr.Enabled)",
    );
    None
}

#[allow(clippy::needless_pass_by_value, reason = "handler signature")]
pub(super) fn use_priority_charging(
    actor: &mut Station2Actor,
    responder: Responder<UsePriorityCharging>,
    request: UsePriorityChargingRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    let outcome = actor
        .evses
        .iter()
        .map(|evse| evse.id)
        .find(|&evse| {
            actor
                .active_tx(evse)
                .is_some_and(|tx| tx.id.0 == request.transaction_id)
        })
        .ok_or_else(|| reject("TxNotFound", "no ongoing transaction with that id"))
        .and_then(|evse| actor.change_priority_charging(evse, request.activate));
    let (status, status_info) = match outcome {
        Ok(()) => (PriorityChargingStatus::Accepted, None),
        Err(error) => (
            if error.reason == "NotFound" {
                PriorityChargingStatus::NoProfile
            } else {
                PriorityChargingStatus::Rejected
            },
            Some(error.status_info()),
        ),
    };
    actor.respond(
        responder,
        UsePriorityChargingResponse {
            status,
            status_info,
            custom_data: None,
        },
    );
    actor.flush_priority_notifications();
}

#[allow(clippy::needless_pass_by_value, reason = "handler signature")]
pub(super) fn update_dynamic_schedule(
    actor: &mut Station2Actor,
    responder: Responder<UpdateDynamicSchedule>,
    request: UpdateDynamicScheduleRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    actor.sc_prune(actor.clock.now_utc());
    let (status, status_info) =
        match actor.dynamic_update(request.charging_profile_id, Some(&request.schedule_update)) {
            Ok(()) => (ChargingProfileStatus::Accepted, None),
            Err(error) => (ChargingProfileStatus::Rejected, Some(error.status_info())),
        };
    actor.respond(
        responder,
        UpdateDynamicScheduleResponse {
            status,
            status_info,
            custom_data: None,
        },
    );
    actor.arm_dynamic_profiles();
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn set_charging_profile(
    actor: &mut Station2Actor,
    responder: Responder<SetChargingProfile>,
    request: SetChargingProfileRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    let now = actor.clock.now_utc();
    actor.sc_prune(now);
    let mut limits = actor.sc_limits();
    let evse = u32::try_from(request.evse_id).ok();
    let active_tx = evse
        .and_then(|evse| actor.active_tx(evse))
        .map(|tx| tx.id.0.clone());
    limits.tx_schedules = evse.map_or(1, |evse| actor.iso_tx_schedules(evse));
    limits.bidirectional = evse.is_some_and(|evse| actor.v2x_bidirectional(evse));
    let ctx = Admit {
        origin: Origin::Csms,
        limits: &limits,
        active_tx: active_tx.as_deref(),
    };
    let outcome = actor.charging.admit(
        request.evse_id,
        &request.charging_profile,
        &ctx,
        now,
        CSMS_SOURCE,
    );
    let mut tx_profile = None;
    let response = match outcome {
        Ok(entry) => {
            actor.log(
                LogLevel::Info,
                format!(
                    "SetChargingProfile {} on EVSE {}: Accepted",
                    entry.id(),
                    request.evse_id
                ),
            );
            if entry.purpose() == ChargingProfilePurpose::TxProfile {
                tx_profile = Some((entry.stored.evse, entry.stored.profile.clone()));
            }
            install(&mut actor.charging.entries, entry);
            actor.arm_dynamic_profiles();
            actor.mark_dirty();
            SetChargingProfileResponse {
                status: ChargingProfileStatus::Accepted,
                status_info: None,
                custom_data: None,
            }
        }
        Err(rejection) => {
            actor.log(
                LogLevel::Info,
                format!(
                    "SetChargingProfile on EVSE {} rejected: {}",
                    request.evse_id, rejection.reason
                ),
            );
            SetChargingProfileResponse {
                status: ChargingProfileStatus::Rejected,
                status_info: Some(rejection.status_info()),
                custom_data: None,
            }
        }
    };
    actor.respond(responder, response);
    // ISO 15118: the EV reports the schedule it follows (K15.FR.10, K18.FR.10, K19.FR.10).
    if let Some((evse, profile)) = tx_profile {
        actor.iso_after_tx_profile(evse, &profile);
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn clear_charging_profile(
    actor: &mut Station2Actor,
    responder: Responder<ClearChargingProfile>,
    request: ClearChargingProfileRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    let now = actor.clock.now_utc();
    actor.sc_prune(now);
    let criteria = request.charging_profile_criteria.as_ref();
    let wanted_evse = criteria.and_then(|criteria| criteria.evse_id);
    let wanted_purpose = criteria.and_then(|criteria| criteria.charging_profile_purpose);
    let wanted_stack = criteria.and_then(|criteria| criteria.stack_level);
    let before = actor.charging.entries.len();
    // External constraints and the local generation of the external system are its own: a
    // clear never touches them (K10.FR.04, FR.08, FR.09). A request without a selection clears
    // every other profile.
    actor.charging.entries.retain(|entry| {
        let matches = !entry.by_external_system()
            && request
                .charging_profile_id
                .is_none_or(|id| entry.id() == id)
            && wanted_evse.is_none_or(|evse| u32::try_from(evse).ok() == Some(entry.stored.evse))
            && wanted_purpose.is_none_or(|purpose| entry.purpose() == purpose)
            && wanted_stack.is_none_or(|stack| entry.typed.stack_level == stack);
        !matches
    });
    let removed = before - actor.charging.entries.len();
    let response = if removed > 0 {
        actor.arm_dynamic_profiles();
        actor.mark_dirty();
        actor.log(
            LogLevel::Info,
            format!("ClearChargingProfile: {removed} profile(s) cleared"),
        );
        ClearChargingProfileResponse {
            status: ClearChargingProfileStatus::Accepted,
            status_info: None,
            custom_data: None,
        }
    } else {
        ClearChargingProfileResponse {
            status: ClearChargingProfileStatus::Unknown,
            status_info: Some(status_info("NotFound", "no profile matches")),
            custom_data: None,
        }
    };
    actor.respond(responder, response);
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn get_charging_profiles(
    actor: &mut Station2Actor,
    responder: Responder<GetChargingProfiles>,
    request: GetChargingProfilesRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    let now = actor.clock.now_utc();
    actor.sc_prune(now);
    // One report at a time keeps the queue as short as the profiles of one request.
    if actor.charging.report_busy() {
        actor.respond(
            responder,
            GetChargingProfilesResponse {
                status: GetChargingProfileStatus::NoProfiles,
                status_info: Some(status_info(
                    "Unspecified",
                    "an earlier report is still being sent",
                )),
                custom_data: None,
            },
        );
        return;
    }
    let reports = report_requests(&actor.charging.entries, &request);
    if reports.is_empty() {
        actor.respond(
            responder,
            GetChargingProfilesResponse {
                status: GetChargingProfileStatus::NoProfiles,
                status_info: Some(status_info("NotFound", "no profile matches")),
                custom_data: None,
            },
        );
        return;
    }
    actor.charging.reports.extend(reports);
    actor.respond(
        responder,
        GetChargingProfilesResponse {
            status: GetChargingProfileStatus::Accepted,
            status_info: None,
            custom_data: None,
        },
    );
    // The reports follow the answer.
    actor.timers.set(TimerKey2::ProfileReport, Duration::ZERO);
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn get_composite_schedule(
    actor: &mut Station2Actor,
    responder: Responder<GetCompositeSchedule>,
    mut request: GetCompositeScheduleRequest,
) {
    let Some(responder) = refuse_when_disabled(actor, responder) else {
        return;
    };
    let reject_with = |actor: &Station2Actor, responder, reason: &str, info: &str| {
        actor.respond(
            responder,
            GetCompositeScheduleResponse {
                status: CompositeScheduleStatus::Rejected,
                status_info: Some(status_info(reason, info)),
                schedule: None,
                custom_data: None,
            },
        );
    };
    let now = actor.clock.now_utc();
    actor.sc_prune(now);
    let evse = u32::try_from(request.evse_id)
        .ok()
        .filter(|evse| *evse as usize <= actor.evses.len());
    let Some(evse) = evse else {
        reject_with(actor, responder, "UnknownEVSE", "the EVSE does not exist");
        return;
    };
    if request.duration <= 0 {
        reject_with(
            actor,
            responder,
            "InvalidValue",
            "the duration must be positive",
        );
        return;
    }
    if request.duration > MAX_COMPOSITE_DURATION_S {
        reject_with(
            actor,
            responder,
            "UnsupportedRequest",
            "the requested duration exceeds the composite schedule limit",
        );
        return;
    }
    let units = actor.smart_rate_units();
    if request
        .charging_rate_unit
        .is_some_and(|unit| !units.contains(&unit))
    {
        reject_with(
            actor,
            responder,
            "UnsupportedRateUnit",
            "the rate unit is not supported",
        );
        return;
    }
    // With only one supported unit, use it even without an installed profile.
    if let [unit] = units.as_slice() {
        request.charging_rate_unit = Some(*unit);
    }
    // OCPP 2.1 V2X: a window with V2X profiles carries their fields (K08.FR.04, K08.FR.08).
    if let Some(response) = actor.sc_v2x_composite_answer(evse, &request) {
        actor.respond(responder, response);
        return;
    }
    let composite = actor.sc_eval().composite(
        evse,
        request.duration,
        request.charging_rate_unit.map(legacy_unit),
        now,
        actor.sc_tx_view(evse),
    );
    let Ok(composite) = composite else {
        reject_with(
            actor,
            responder,
            "InvalidValue",
            "no schedule for the request",
        );
        return;
    };
    if composite.charging_schedule.charging_schedule_period.len() > MAX_COMPOSITE_PERIODS {
        reject_with(
            actor,
            responder,
            "UnsupportedRequest",
            "the composite schedule has too many periods",
        );
        return;
    }
    let response = GetCompositeScheduleResponse {
        status: CompositeScheduleStatus::Accepted,
        status_info: None,
        schedule: Some(wire_composite(composite, &request)),
        custom_data: None,
    };
    actor.respond(responder, response);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use serde_json::json;
    use tokio::sync::{broadcast, mpsc};

    use super::*;
    use crate::clock::ManualClock;
    use crate::config::StationConfig;
    use crate::ocpp::Protocol;
    use crate::ocpp::types::ChargingRateUnitType;
    use crate::ocpp::v2::messages::{
        ChargingProfileCriterion, ChargingRateUnit, PullDynamicScheduleUpdate, TriggerReason,
    };
    use crate::ocpp::v2::types::{Component, Variable};
    use crate::station::smart_charging::CompositeError;
    use crate::station2::transactions::StartSpec;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 1, 12, 0, 0)
            .single()
            .expect("a valid time")
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        t0() + TimeDelta::seconds(seconds)
    }

    fn limits() -> Limits {
        Limits {
            evse_count: 2,
            phases: 3,
            max_stack: 10,
            max_periods: 24,
            max_entries: usize::try_from(MAX_PROFILES).expect("positive"),
            max_external_id: None,
            units: vec![ChargingRateUnit::A, ChargingRateUnit::W],
            purposes: vec!["PriorityCharging".to_owned(), "LocalGeneration".to_owned()],
            tx_schedules: 1,
            bidirectional: false,
        }
    }

    fn model() -> PowerModel {
        PowerModel {
            nominal_w: 11_000.0,
            voltage_v: 230.0,
            phases: 3,
        }
    }

    fn eval(entries: &[Entry]) -> Eval<'_> {
        Eval {
            entries,
            model: model(),
            evse_count: 2,
        }
    }

    /// An absolute profile that starts at `t0` with the given `(startPeriod, limit)` periods.
    fn profile(id: i32, stack: i32, purpose: &str, unit: &str, periods: &[(i32, f64)]) -> Value {
        json!({
            "id": id,
            "stackLevel": stack,
            "chargingProfilePurpose": purpose,
            "chargingProfileKind": "Absolute",
            "chargingSchedule": [{
                "id": 1,
                "startSchedule": stamp(t0()),
                "chargingRateUnit": unit,
                "chargingSchedulePeriod": periods
                    .iter()
                    .map(|(start, limit)| json!({"startPeriod": start, "limit": limit}))
                    .collect::<Vec<_>>(),
            }],
        })
    }

    fn with(mut raw: Value, key: &str, value: Value) -> Value {
        raw[key] = value;
        raw
    }

    fn with_schedule(mut raw: Value, key: &str, value: Value) -> Value {
        raw["chargingSchedule"][0][key] = value;
        raw
    }

    fn with_period(mut raw: Value, key: &str, value: Value) -> Value {
        raw["chargingSchedule"][0]["chargingSchedulePeriod"][0][key] = value;
        raw
    }

    fn tx_profile(id: i32, tx: &str, limit: f64) -> Value {
        with(
            profile(id, 0, "TxProfile", "A", &[(0, limit)]),
            "transactionId",
            json!(tx),
        )
    }

    fn put_with(
        entries: &mut Vec<Entry>,
        evse: i32,
        raw: &Value,
        origin: Origin,
        tx: Option<&str>,
        limits: &Limits,
    ) -> Result<(), Rejection> {
        let ctx = Admit {
            origin,
            limits,
            active_tx: tx,
        };
        let source = if origin == Origin::External {
            EXTERNAL_SOURCE
        } else {
            CSMS_SOURCE
        };
        let entry = admit(entries, evse, raw, &ctx, t0(), source)?;
        install(entries, entry);
        Ok(())
    }

    fn put(entries: &mut Vec<Entry>, evse: i32, raw: &Value) -> Result<(), Rejection> {
        put_with(entries, evse, raw, Origin::Csms, None, &limits())
    }

    fn put_tx(entries: &mut Vec<Entry>, evse: i32, raw: &Value, tx: &str) -> Result<(), Rejection> {
        put_with(entries, evse, raw, Origin::Csms, Some(tx), &limits())
    }

    fn put_external(entries: &mut Vec<Entry>, evse: i32, raw: &Value) -> Result<(), Rejection> {
        put_with(entries, evse, raw, Origin::External, None, &limits())
    }

    fn reason(result: Result<(), Rejection>) -> &'static str {
        result.expect_err("the profile is refused").reason
    }

    fn close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("a limit applies");
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    fn view(id: &str) -> TxView<'_> {
        TxView {
            id,
            started_at: t0(),
            relative_start: Some(t0()),
            priority_charging: false,
            bidirectional: false,
        }
    }

    // ---- evaluation --------------------------------------------------------------------

    #[test]
    fn a_tx_profile_overrides_the_tx_default_profile_of_its_transaction() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("default");
        put_tx(&mut entries, 1, &tx_profile(2, "T1", 10.0), "T1").expect("tx profile");
        let eval = eval(&entries);
        // 10 A on three phases at 230 V.
        close(eval.limit_w(1, Some(view("T1")), 1, t0()), 6900.0);
        // Without the transaction, or in another one, only the default applies.
        close(eval.limit_w(1, None, 1, t0()), 4140.0);
        close(eval.limit_w(1, Some(view("T2")), 1, t0()), 4140.0);
        // Another EVSE has neither.
        assert_eq!(eval.limit_w(2, None, 1, t0()), None);
    }

    #[test]
    fn a_tx_default_profile_on_evse_0_applies_to_every_evse() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            0,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 8.0)]),
        )
        .expect("default");
        let eval = eval(&entries);
        close(eval.limit_w(1, None, 1, t0()), 5520.0);
        close(eval.limit_w(2, None, 1, t0()), 5520.0);
        // A higher stack level of an EVSE wins over the station's profile on that EVSE only.
        put(
            &mut entries,
            1,
            &profile(2, 1, "TxDefaultProfile", "A", &[(0, 16.0)]),
        )
        .expect("evse default");
        let eval = self::eval(&entries);
        close(eval.limit_w(1, None, 1, t0()), 11_040.0);
        close(eval.limit_w(2, None, 1, t0()), 5520.0);
    }

    #[test]
    fn the_max_profile_caps_the_result_and_is_shared_by_the_charging_evses() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "W", &[(0, 9000.0)]),
        )
        .expect("default");
        put(
            &mut entries,
            0,
            &profile(2, 0, "ChargingStationMaxProfile", "W", &[(0, 6000.0)]),
        )
        .expect("max");
        let eval = eval(&entries);
        close(eval.limit_w(1, None, 1, t0()), 6000.0);
        close(eval.limit_w(1, None, 2, t0()), 3000.0);
        // The max profile alone limits an EVSE that has no default.
        close(eval.limit_w(2, None, 1, t0()), 6000.0);
    }

    #[test]
    fn external_constraints_cap_like_a_max_profile() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "W", &[(0, 9000.0)]),
        )
        .expect("default");
        put_external(
            &mut entries,
            0,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 4000.0)],
            ),
        )
        .expect("station constraint");
        {
            let eval = eval(&entries);
            close(eval.limit_w(1, None, 1, t0()), 4000.0);
            close(eval.limit_w(2, None, 1, t0()), 4000.0);
        }
        // A constraint on one EVSE caps that EVSE only, and the lowest of all wins.
        put_external(
            &mut entries,
            1,
            &profile(
                -2,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 2500.0)],
            ),
        )
        .expect("evse constraint");
        let eval = eval(&entries);
        close(eval.limit_w(1, None, 1, t0()), 2500.0);
        close(eval.limit_w(2, None, 1, t0()), 4000.0);
        // The constraint is the only limit where no other profile applies.
        let none: Vec<Entry> = entries
            .iter()
            .filter(|entry| entry.is_external())
            .cloned()
            .collect();
        close(self::eval(&none).limit_w(2, None, 1, t0()), 4000.0);
    }

    #[test]
    fn valid_to_is_exclusive() {
        let mut entries = Vec::new();
        let raw = with(
            profile(1, 0, "TxDefaultProfile", "W", &[(0, 3000.0)]),
            "validTo",
            json!(stamp(at(60))),
        );
        put(&mut entries, 1, &raw).expect("profile");
        let eval = eval(&entries);
        let just_before = at(60) - TimeDelta::nanoseconds(1);
        close(eval.limit_w(1, None, 1, just_before), 3000.0);
        assert_eq!(
            eval.limit_w(1, None, 1, at(60)),
            None,
            "valid while now < validTo"
        );
        let entry = entries.first().expect("installed");
        assert!(!entry.expired(just_before));
        assert!(entry.expired(at(60)));
    }

    #[test]
    fn valid_from_is_inclusive_and_a_future_start_waits() {
        let mut entries = Vec::new();
        let raw = with(
            profile(1, 0, "TxDefaultProfile", "W", &[(0, 3000.0)]),
            "validFrom",
            json!(stamp(at(30))),
        );
        put(&mut entries, 1, &raw).expect("profile");
        let eval = eval(&entries);
        assert_eq!(eval.limit_w(1, None, 1, at(29)), None);
        close(eval.limit_w(1, None, 1, at(30)), 3000.0);
        let mut entries = Vec::new();
        let raw = with_schedule(
            profile(2, 0, "TxDefaultProfile", "W", &[(0, 3000.0)]),
            "startSchedule",
            json!(stamp(at(100))),
        );
        put(&mut entries, 1, &raw).expect("profile");
        assert_eq!(self::eval(&entries).limit_w(1, None, 1, at(99)), None);
        close(self::eval(&entries).limit_w(1, None, 1, at(100)), 3000.0);
    }

    #[test]
    fn the_composite_is_the_lowest_of_the_profiles_and_the_external_constraints() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            0,
            &profile(1, 0, "TxDefaultProfile", "W", &[(0, 5000.0), (120, 4000.0)]),
        )
        .expect("default");
        put_external(
            &mut entries,
            0,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 4500.0)],
            ),
        )
        .expect("constraint");
        let composite = eval(&entries)
            .composite(1, 300, None, t0(), None)
            .expect("a schedule");
        let schedule = composite.charging_schedule;
        assert_eq!(schedule.charging_rate_unit, ChargingRateUnitType::W);
        assert_eq!(schedule.duration, Some(300));
        let periods: Vec<(i32, f64)> = schedule
            .charging_schedule_period
            .iter()
            .map(|period| (period.start_period, period.limit))
            .collect();
        assert_eq!(periods, [(0, 4500.0), (120, 4000.0)]);
    }

    #[test]
    fn composite_uses_the_selected_unit_for_external_limits() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 10.0)]),
        )
        .expect("default");
        put_external(
            &mut entries,
            1,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 2070.0)],
            ),
        )
        .expect("constraint");
        let eval = eval(&entries);
        let schedule = eval
            .composite(1, 60, None, t0(), None)
            .expect("composite")
            .charging_schedule;
        let period = &schedule.charging_schedule_period[0];
        assert_eq!(schedule.charging_rate_unit, ChargingRateUnitType::A);
        assert_eq!(period.start_period, 0);
        assert_eq!(period.limit.to_bits(), 3.0_f64.to_bits());
        assert_eq!(
            Some(eval.model.amps_to_watts(period.limit, period.number_phases)),
            eval.limit_w(1, None, 1, t0())
        );
    }

    #[test]
    fn ampere_composite_keeps_the_limit_and_phases_of_the_lowest_power() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &with_period(
                profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]),
                "numberPhases",
                json!(3),
            ),
        )
        .expect("default");
        put_external(
            &mut entries,
            1,
            &with_period(
                profile(
                    -1,
                    0,
                    "ChargingStationExternalConstraints",
                    "W",
                    &[(0, 2300.0)],
                ),
                "numberPhases",
                json!(1),
            ),
        )
        .expect("constraint");
        let eval = eval(&entries);
        let schedule = eval
            .composite(1, 60, Some(ChargingRateUnitType::A), t0(), None)
            .expect("composite")
            .charging_schedule;
        let period = &schedule.charging_schedule_period[0];
        let watts = eval.model.amps_to_watts(period.limit, period.number_phases);
        assert_eq!(watts.to_bits(), 2300.0_f64.to_bits());
        assert_eq!(Some(watts), eval.limit_w(1, None, 1, t0()));
    }

    #[test]
    fn without_profiles_the_composite_shows_the_nominal_power() {
        let entries = Vec::new();
        let watts = eval(&entries)
            .composite(1, 300, None, t0(), None)
            .expect("a schedule")
            .charging_schedule;
        assert_eq!(watts.charging_rate_unit, ChargingRateUnitType::W);
        assert_eq!(watts.duration, Some(300));
        assert_eq!(watts.charging_schedule_period.len(), 1);
        close(
            watts.charging_schedule_period.first().map(|p| p.limit),
            11_000.0,
        );
        let amps = eval(&entries)
            .composite(1, 60, Some(ChargingRateUnitType::A), t0(), None)
            .expect("a schedule")
            .charging_schedule;
        close(amps.charging_schedule_period.first().map(|p| p.limit), 15.9);
        assert!(matches!(
            eval(&entries).composite(7, 60, None, t0(), None),
            Err(CompositeError::UnknownConnector(_))
        ));
    }

    #[test]
    fn a_constraint_alone_shapes_the_composite() {
        let mut entries = Vec::new();
        put_external(
            &mut entries,
            1,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 2000.0)],
            ),
        )
        .expect("constraint");
        let composite = eval(&entries)
            .composite(1, 60, None, t0(), None)
            .expect("a schedule")
            .charging_schedule;
        close(
            composite.charging_schedule_period.first().map(|p| p.limit),
            2000.0,
        );
        // Another EVSE is not limited.
        let other = eval(&entries)
            .composite(2, 60, None, t0(), None)
            .expect("a schedule")
            .charging_schedule;
        close(
            other.charging_schedule_period.first().map(|p| p.limit),
            11_000.0,
        );
    }

    #[test]
    fn the_energy_follows_the_periods_and_the_nominal_power_caps_it() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(
                1,
                0,
                "TxDefaultProfile",
                "W",
                &[(0, 3600.0), (1800, 0.0), (2700, 50_000.0)],
            ),
        )
        .expect("profile");
        let eval = eval(&entries);
        // 3600 W for half an hour, nothing for fifteen minutes, then the nominal 11 kW for
        // fifteen minutes.
        let wh = eval.energy_wh(1, None, 1, at(0), at(3600));
        assert!((wh - (1800.0 + 0.0 + 2750.0)).abs() < 1e-6, "{wh}");
        assert_eq!(eval.energy_wh(1, None, 1, at(10), at(10)), 0.0);
        // A constraint lowers the same span.
        put_external(
            &mut entries,
            0,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 1000.0)],
            ),
        )
        .expect("constraint");
        // 1000 W for half an hour, nothing for fifteen minutes, 1000 W for fifteen.
        let wh = self::eval(&entries).energy_wh(1, None, 1, at(0), at(3600));
        assert!((wh - (500.0 + 0.0 + 250.0)).abs() < 1e-6, "{wh}");
    }

    #[test]
    fn a_relative_tx_profile_counts_from_the_start_of_the_transaction() {
        let mut entries = Vec::new();
        let mut raw = tx_profile(1, "T1", 10.0);
        raw["chargingProfileKind"] = json!("Relative");
        raw["chargingSchedule"][0]
            .as_object_mut()
            .expect("an object")
            .remove("startSchedule");
        raw["chargingSchedule"][0]["chargingSchedulePeriod"] =
            json!([{"startPeriod": 0, "limit": 10.0}, {"startPeriod": 60, "limit": 6.0}]);
        put_tx(&mut entries, 1, &raw, "T1").expect("a Relative TxProfile");
        let eval = eval(&entries);
        let started = TxView {
            id: "T1",
            started_at: at(1000),
            relative_start: Some(at(1000)),
            priority_charging: false,
            bidirectional: false,
        };
        close(eval.limit_w(1, Some(started), 1, at(1030)), 6900.0);
        close(eval.limit_w(1, Some(started), 1, at(1060)), 4140.0);
        // Before the transaction started, nothing is in force.
        assert_eq!(eval.limit_w(1, Some(started), 1, at(999)), None);
    }

    #[test]
    fn reports_are_grouped_by_evse_and_source_and_carry_tbc_but_the_last() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("evse 1");
        put(
            &mut entries,
            1,
            &profile(2, 1, "TxDefaultProfile", "A", &[(0, 8.0)]),
        )
        .expect("evse 1");
        put(
            &mut entries,
            0,
            &profile(3, 0, "ChargingStationMaxProfile", "A", &[(0, 9.0)]),
        )
        .expect("evse 0");
        put_external(
            &mut entries,
            1,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 3000.0)],
            ),
        )
        .expect("external");
        let request =
            |evse: Option<i32>, criterion: ChargingProfileCriterion| GetChargingProfilesRequest {
                request_id: 4,
                evse_id: evse,
                charging_profile: criterion,
                custom_data: None,
            };
        let any = || ChargingProfileCriterion {
            charging_profile_purpose: None,
            stack_level: None,
            charging_profile_id: None,
            charging_limit_source: None,
            custom_data: None,
        };
        let reports = report_requests(&entries, &request(None, any()));
        let shape: Vec<(i32, &str, usize, Option<bool>)> = reports
            .iter()
            .map(|r| {
                (
                    r.evse_id,
                    r.charging_limit_source.as_str(),
                    r.charging_profile.len(),
                    r.tbc,
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                (0, "CSO", 1, Some(true)),
                (1, "CSO", 2, Some(true)),
                (1, "EMS", 1, None)
            ]
        );
        assert!(reports.iter().all(|r| r.request_id == 4));
        let by_source = ChargingProfileCriterion {
            charging_limit_source: Some(vec!["EMS".to_owned()]),
            ..any()
        };
        assert_eq!(
            report_requests(&entries, &request(None, by_source)).len(),
            1
        );
        let none = ChargingProfileCriterion {
            stack_level: Some(7),
            ..any()
        };
        assert_eq!(report_requests(&entries, &request(None, none)).len(), 0);
    }

    #[test]
    fn one_report_runs_at_a_time() {
        let mut state = SmartCharging::default();
        assert!(!state.report_busy());
        state.report_in_flight = true;
        assert!(state.report_busy());
        state.report_in_flight = false;
        state.reports.push_back(ReportChargingProfilesRequest {
            request_id: 1,
            charging_limit_source: "CSO".to_owned(),
            charging_profile: Vec::new(),
            tbc: None,
            evse_id: 0,
            custom_data: None,
        });
        assert!(state.report_busy());
    }

    // ---- local generation (K27) ----------------------------------------------------------

    fn put_generation(entries: &mut Vec<Entry>, evse: i32, raw: &Value) {
        put_external(
            entries,
            evse,
            &with(
                raw.clone(),
                "chargingProfilePurpose",
                json!("LocalGeneration"),
            ),
        )
        .expect("local generation is admitted");
    }

    #[test]
    fn local_generation_adds_to_the_limit_and_the_nominal_power_caps_it() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "W", &[(0, 5000.0)]),
        )
        .expect("default");
        put_generation(
            &mut entries,
            1,
            &profile(-1, 0, "LocalGeneration", "W", &[(0, 2000.0), (30, 1000.0)]),
        );
        let eval = eval(&entries);
        close(eval.limit_w(1, None, 1, t0()), 7000.0);
        close(eval.limit_w(1, None, 1, at(30)), 6000.0);
        // Another EVSE has no profile of its own: the nominal power, nothing added.
        assert_eq!(eval.limit_w(2, None, 1, t0()), None);
        let wh = eval.energy_wh(1, None, 1, t0(), at(60));
        assert!(
            (wh - (7000.0 * 30.0 + 6000.0 * 30.0) / 3600.0).abs() < 1e-6,
            "{wh}"
        );
        let composite = eval
            .composite(1, 60, Some(ChargingRateUnitType::W), t0(), None)
            .expect("composite");
        let periods: Vec<(i32, f64)> = composite
            .charging_schedule
            .charging_schedule_period
            .iter()
            .map(|period| (period.start_period, period.limit))
            .collect();
        assert_eq!(periods, [(0, 7000.0), (30, 6000.0)]);
        // An external constraint caps the merged limit; local generation still adds.
        put_external(
            &mut entries,
            1,
            &profile(
                -2,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 4000.0)],
            ),
        )
        .expect("constraint");
        close(self::eval(&entries).limit_w(1, None, 1, t0()), 6000.0);
        // What local generation adds stops at the nominal power.
        put_generation(
            &mut entries,
            1,
            &profile(-1, 0, "LocalGeneration", "W", &[(0, 9000.0)]),
        );
        close(
            self::eval(&entries).limit_w(1, None, 1, t0()),
            model().nominal_w,
        );
        // In amperes the composite converts the sum.
        let composite = self::eval(&entries)
            .composite(1, 60, Some(ChargingRateUnitType::A), t0(), None)
            .expect("composite");
        let watts_per_amp = model().amps_to_watts(1.0, None);
        assert_eq!(
            composite.charging_schedule.charging_schedule_period[0].limit,
            ((model().nominal_w / watts_per_amp) * 10.0).round() / 10.0
        );
    }

    #[test]
    fn local_generation_on_evse_0_raises_the_station_cap_only() {
        let default = |limit| profile(1, 0, "TxDefaultProfile", "W", &[(0, limit)]);
        let mut entries = Vec::new();
        put_generation(
            &mut entries,
            0,
            &profile(-1, 0, "LocalGeneration", "W", &[(0, 2000.0)]),
        );
        put(&mut entries, 1, &default(4000.0)).expect("default");
        // No station cap: nothing to raise.
        close(self::eval(&entries).limit_w(1, None, 1, t0()), 4000.0);
        put(
            &mut entries,
            0,
            &profile(2, 0, "ChargingStationMaxProfile", "W", &[(0, 3000.0)]),
        )
        .expect("max");
        // min(4000, 3000 + 2000).
        close(self::eval(&entries).limit_w(1, None, 1, t0()), 4000.0);
        put(&mut entries, 1, &default(6000.0)).expect("default");
        close(self::eval(&entries).limit_w(1, None, 1, t0()), 5000.0);
        // Two charging EVSEs share the cap and the generation alike.
        close(self::eval(&entries).limit_w(1, None, 2, t0()), 2500.0);
        // An external constraint on EVSE 0 is part of the station cap.
        put_external(
            &mut entries,
            0,
            &profile(
                -2,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 2000.0)],
            ),
        )
        .expect("constraint");
        close(self::eval(&entries).limit_w(1, None, 1, t0()), 4000.0);
        let composite = self::eval(&entries)
            .composite(0, 60, Some(ChargingRateUnitType::W), t0(), None)
            .expect("composite of the station");
        assert_eq!(
            composite.charging_schedule.charging_schedule_period[0].limit,
            4000.0
        );
    }

    #[test]
    fn local_generation_alone_leaves_the_nominal_power() {
        let mut entries = Vec::new();
        put_generation(
            &mut entries,
            1,
            &profile(-1, 0, "LocalGeneration", "W", &[(0, 2000.0)]),
        );
        let eval = eval(&entries);
        assert_eq!(eval.limit_w(1, None, 1, t0()), None);
        let composite = eval.composite(1, 60, None, t0(), None).expect("composite");
        assert_eq!(
            composite.charging_schedule.charging_schedule_period[0].limit,
            model().nominal_w
        );
    }

    #[test]
    fn operation_modes_follow_k01_and_k29() {
        let mode = |raw: Value, mode: &str| with_period(raw, "operationMode", json!(mode));
        let dynamic = |purpose: &str| {
            let mut raw = profile(1, 0, purpose, "W", &[(0, 3000.0)]);
            raw["chargingProfileKind"] = json!("Dynamic");
            raw["chargingSchedule"][0]
                .as_object_mut()
                .expect("an object")
                .remove("startSchedule");
            raw
        };
        // K29.FR.03: a Dynamic TxDefaultProfile takes ExternalLimits.
        put(
            &mut Vec::new(),
            1,
            &mode(dynamic("TxDefaultProfile"), "ExternalLimits"),
        )
        .expect("Dynamic with ExternalLimits");
        // K01.FR.112/113: external constraints and local generation take it in any kind.
        put_external(
            &mut Vec::new(),
            1,
            &mode(
                profile(
                    -1,
                    0,
                    "ChargingStationExternalConstraints",
                    "W",
                    &[(0, 1.0)],
                ),
                "ExternalLimits",
            ),
        )
        .expect("constraint with ExternalLimits");
        put_external(
            &mut Vec::new(),
            1,
            &mode(
                profile(-1, 0, "LocalGeneration", "W", &[(0, 1.0)]),
                "ExternalLimits",
            ),
        )
        .expect("local generation with ExternalLimits");
        // Q05: a Dynamic TxDefaultProfile takes ExternalSetpoint too.
        put(
            &mut Vec::new(),
            1,
            &mode(dynamic("TxDefaultProfile"), "ExternalSetpoint"),
        )
        .expect("Dynamic with ExternalSetpoint");
        // Not an Absolute TxDefaultProfile, nor a max profile (K01.FR.111, FR.114).
        for raw in [
            mode(
                profile(1, 0, "TxDefaultProfile", "W", &[(0, 1.0)]),
                "ExternalLimits",
            ),
            mode(
                profile(1, 0, "ChargingStationMaxProfile", "W", &[(0, 1.0)]),
                "ExternalLimits",
            ),
            mode(
                profile(1, 0, "TxDefaultProfile", "W", &[(0, 1.0)]),
                "ExternalSetpoint",
            ),
        ] {
            // A max profile belongs on EVSE 0.
            let evse = i32::from(raw["chargingProfilePurpose"] != "ChargingStationMaxProfile");
            assert_eq!(
                reason(put(&mut Vec::new(), evse, &raw)),
                "InvalidOperationMode",
                "{raw}"
            );
        }
    }

    #[test]
    fn the_external_system_and_the_csms_keep_their_own_local_generation() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(5, 0, "LocalGeneration", "W", &[(0, 1000.0)]),
        )
        .expect("a CSMS local generation");
        put_generation(
            &mut entries,
            1,
            &profile(-1, 0, "LocalGeneration", "W", &[(0, 2000.0)]),
        );
        // Same EVSE, purpose and stack level, but another side: both stay.
        assert_eq!(entries.len(), 2);
        // An external Dynamic profile is admitted (K29).
        let mut raw = profile(
            -3,
            1,
            "ChargingStationExternalConstraints",
            "W",
            &[(0, 500.0)],
        );
        raw["chargingProfileKind"] = json!("Dynamic");
        raw["chargingSchedule"][0]
            .as_object_mut()
            .expect("an object")
            .remove("startSchedule");
        put_external(&mut entries, 1, &raw).expect("an external Dynamic profile");
        assert!(
            entries
                .iter()
                .any(|entry| entry.id() == -3 && entry.dynamic.is_some())
        );
    }

    // ---- admission ---------------------------------------------------------------------

    #[test]
    fn an_unknown_evse_is_refused() {
        let raw = profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        assert_eq!(reason(put(&mut Vec::new(), 3, &raw)), "UnknownEVSE");
        assert_eq!(reason(put(&mut Vec::new(), -1, &raw)), "UnknownEVSE");
    }

    #[test]
    fn purposes_and_places_follow_k01() {
        let mut entries = Vec::new();
        let external = profile(1, 0, "ChargingStationExternalConstraints", "A", &[(0, 6.0)]);
        assert_eq!(reason(put(&mut entries, 0, &external)), "InvalidProfile");
        let max = profile(2, 0, "ChargingStationMaxProfile", "A", &[(0, 6.0)]);
        assert_eq!(reason(put(&mut entries, 1, &max)), "InvalidProfile");
        let relative_max = with_schedule(
            with(max.clone(), "chargingProfileKind", json!("Relative")),
            "startSchedule",
            Value::Null,
        );
        let mut relative_max = relative_max;
        relative_max["chargingSchedule"][0]
            .as_object_mut()
            .expect("an object")
            .remove("startSchedule");
        assert_eq!(
            reason(put(&mut entries, 0, &relative_max)),
            "InvalidProfile"
        );
        put(&mut entries, 0, &max).expect("a max profile on EVSE 0");
        let tx = tx_profile(3, "T1", 6.0);
        assert_eq!(
            reason(put_tx(&mut entries, 0, &tx, "T1")),
            "InvalidProfile",
            "a TxProfile needs an EVSE above 0"
        );
    }

    #[test]
    fn a_tx_profile_needs_the_running_transaction() {
        let mut entries = Vec::new();
        let raw = tx_profile(1, "T1", 6.0);
        assert_eq!(reason(put(&mut entries, 1, &raw)), "TxNotFound");
        assert_eq!(reason(put_tx(&mut entries, 1, &raw, "OTHER")), "TxNotFound");
        let nameless = profile(2, 0, "TxProfile", "A", &[(0, 6.0)]);
        assert_eq!(
            reason(put_tx(&mut entries, 1, &nameless, "T1")),
            "InvalidProfile"
        );
        put_tx(&mut entries, 1, &raw, "T1").expect("the transaction runs");
        assert_eq!(
            entries
                .first()
                .and_then(|e| e.stored.transaction_id.as_deref()),
            Some("T1")
        );
    }

    #[test]
    fn the_schedule_is_checked() {
        let base = || profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0), (60, 8.0)]);
        let refused = |raw: Value| reason(put(&mut Vec::new(), 1, &raw));
        let no_start = {
            let mut raw = base();
            raw["chargingSchedule"][0]
                .as_object_mut()
                .expect("an object")
                .remove("startSchedule");
            raw
        };
        assert_eq!(refused(no_start.clone()), "InvalidSchedule");
        assert_eq!(
            refused(with(no_start, "chargingProfileKind", json!("Recurring"))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with(base(), "chargingProfileKind", json!("Relative"))),
            "InvalidSchedule",
            "a Relative profile has no startSchedule"
        );
        assert_eq!(
            refused(with(base(), "chargingProfileKind", json!("Recurring"))),
            "InvalidProfile",
            "a Recurring profile needs recurrencyKind"
        );
        assert_eq!(
            refused(profile(1, 0, "TxDefaultProfile", "A", &[(5, 6.0)])),
            "InvalidSchedule",
            "the first period starts at 0"
        );
        assert_eq!(
            refused(profile(
                1,
                0,
                "TxDefaultProfile",
                "A",
                &[(0, 6.0), (0, 8.0)]
            )),
            "InvalidSchedule",
            "periods increase strictly"
        );
        assert_eq!(
            refused(profile(
                1,
                0,
                "TxDefaultProfile",
                "A",
                &[(0, 6.0), (60, 8.0), (30, 1.0)]
            )),
            "InvalidSchedule"
        );
        let two = {
            let mut raw = base();
            let schedule = raw["chargingSchedule"][0].clone();
            raw["chargingSchedule"]
                .as_array_mut()
                .expect("an array")
                .push(schedule);
            raw
        };
        assert_eq!(refused(two), "InvalidSchedule", "one schedule only");
        assert_eq!(
            refused(with_schedule(base(), "duration", json!(0))),
            "InvalidSchedule"
        );
    }

    #[test]
    fn limits_of_the_device_model_hold() {
        let mut entries = Vec::new();
        let strict = Limits {
            max_stack: 2,
            max_periods: 2,
            units: vec![ChargingRateUnit::A],
            ..limits()
        };
        let try_put = |entries: &mut Vec<Entry>, raw: &Value| {
            reason(put_with(entries, 1, raw, Origin::Csms, None, &strict))
        };
        assert_eq!(
            try_put(
                &mut entries,
                &profile(1, 3, "TxDefaultProfile", "A", &[(0, 6.0)])
            ),
            "InvalidStackLevel"
        );
        assert_eq!(
            try_put(
                &mut entries,
                &profile(1, -1, "TxDefaultProfile", "A", &[(0, 6.0)])
            ),
            "InvalidStackLevel"
        );
        assert_eq!(
            try_put(
                &mut entries,
                &profile(
                    1,
                    0,
                    "TxDefaultProfile",
                    "A",
                    &[(0, 6.0), (1, 6.0), (2, 6.0)]
                )
            ),
            "TooManyElements"
        );
        assert_eq!(
            try_put(
                &mut entries,
                &profile(1, 0, "TxDefaultProfile", "W", &[(0, 6.0)])
            ),
            "UnsupportedRateUnit"
        );
        put_with(
            &mut entries,
            1,
            &profile(1, 2, "TxDefaultProfile", "A", &[(0, 6.0), (1, 5.0)]),
            Origin::Csms,
            None,
            &strict,
        )
        .expect("inside the limits");
    }

    #[test]
    fn phases_are_checked_and_phase_switching_is_not_offered() {
        let refused = |raw: Value| reason(put(&mut Vec::new(), 1, &raw));
        let base = || profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        assert_eq!(
            refused(with_period(base(), "numberPhases", json!(4))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with_period(base(), "numberPhases", json!(0))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with_period(base(), "phaseToUse", json!(1))),
            "InvalidSchedule"
        );
        put(
            &mut Vec::new(),
            1,
            &with_period(base(), "numberPhases", json!(3)),
        )
        .expect("the station has three phases");
    }

    #[test]
    fn a_profile_replaces_the_same_id_and_the_same_slot() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("first");
        // The same id moves to another EVSE (K01.FR.05).
        put(
            &mut entries,
            2,
            &profile(1, 0, "TxDefaultProfile", "A", &[(0, 8.0)]),
        )
        .expect("moved");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.first().map(|e| e.stored.evse), Some(2));
        // Another id in the same EVSE, purpose and stack level replaces it.
        put(
            &mut entries,
            2,
            &profile(5, 0, "TxDefaultProfile", "A", &[(0, 9.0)]),
        )
        .expect("slot");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.first().map(Entry::id), Some(5));
        // A different stack level coexists.
        put(
            &mut entries,
            2,
            &profile(6, 1, "TxDefaultProfile", "A", &[(0, 9.0)]),
        )
        .expect("stack");
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn a_tx_default_stack_level_is_not_shared_between_evse_0_and_an_evse() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 1, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("evse");
        let station = profile(2, 1, "TxDefaultProfile", "A", &[(0, 8.0)]);
        assert_eq!(reason(put(&mut entries, 0, &station)), "DuplicateProfile");
        // The same id is a replacement, not a clash.
        put(&mut entries, 0, &with(station.clone(), "id", json!(1))).expect("replacement");
        assert_eq!(entries.len(), 1);
        // The station's profile now holds stack level 1 against every EVSE.
        assert_eq!(
            reason(put(
                &mut entries,
                2,
                &profile(9, 1, "TxDefaultProfile", "A", &[(0, 6.0)])
            )),
            "DuplicateProfile"
        );
        // Other stack levels are free on EVSE 0 and on the EVSEs.
        put(&mut entries, 0, &with(station, "stackLevel", json!(2))).expect("other stack");
        put(
            &mut entries,
            2,
            &profile(9, 3, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("evse 2");
        let mut entries = Vec::new();
        put(
            &mut entries,
            0,
            &profile(1, 1, "TxDefaultProfile", "A", &[(0, 6.0)]),
        )
        .expect("station");
        assert_eq!(
            reason(put(
                &mut entries,
                1,
                &profile(2, 1, "TxDefaultProfile", "A", &[(0, 6.0)])
            )),
            "DuplicateProfile"
        );
    }

    #[test]
    fn the_store_has_room_for_ten_and_replacements_need_none() {
        let mut entries = Vec::new();
        for stack in 0..10 {
            put(
                &mut entries,
                1,
                &profile(stack + 1, stack, "TxDefaultProfile", "A", &[(0, 6.0)]),
            )
            .expect("room");
        }
        let eleventh = profile(50, 10, "TxDefaultProfile", "A", &[(0, 6.0)]);
        assert_eq!(reason(put(&mut entries, 1, &eleventh)), "TooManyElements");
        put(
            &mut entries,
            1,
            &profile(60, 3, "TxDefaultProfile", "A", &[(0, 7.0)]),
        )
        .expect("a replacement takes a slot that exists");
        assert_eq!(entries.len(), 10);
    }

    #[test]
    fn the_csms_cannot_take_an_id_of_an_external_constraint() {
        let mut entries = Vec::new();
        put_external(
            &mut entries,
            0,
            &profile(
                -1,
                0,
                "ChargingStationExternalConstraints",
                "W",
                &[(0, 4000.0)],
            ),
        )
        .expect("constraint");
        let raw = profile(-1, 0, "TxDefaultProfile", "W", &[(0, 4000.0)]);
        assert_eq!(reason(put(&mut entries, 1, &raw)), "InvalidProfileId");
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn priority_charging_profiles_are_admitted_at_station_and_evse_scope() {
        let raw = profile(1, 0, "PriorityCharging", "W", &[(0, 1000.0)]);
        for evse in [0, 1] {
            put(&mut Vec::new(), evse, &raw).expect("PriorityCharging admitted");
        }
        let bound = with(raw, "transactionId", json!("T1"));
        assert_eq!(reason(put(&mut Vec::new(), 1, &bound)), "InvalidProfile");
    }

    #[test]
    fn dynamic_admission_requires_one_schedule_and_period_and_sets_update_time() {
        let raw = with(
            profile(1, 0, "TxDefaultProfile", "W", &[(0, 2000.0)]),
            "chargingProfileKind",
            json!("Dynamic"),
        );
        let mut entries = Vec::new();
        put(&mut entries, 1, &raw).expect("Dynamic profile admitted");
        assert_eq!(entries[0].stored.profile["dynUpdateTime"], json!(t0()));
        let supplied = with(raw.clone(), "dynUpdateTime", json!(at(900)));
        put(&mut entries, 1, &supplied).expect("supplied timestamp accepted");
        assert_eq!(entries[0].stored.profile["dynUpdateTime"], json!(at(900)));
        let mut duplicate_schedule = raw.clone();
        duplicate_schedule["chargingSchedule"] =
            json!([raw["chargingSchedule"][0], raw["chargingSchedule"][0],]);
        assert_eq!(
            reason(put(&mut entries, 1, &duplicate_schedule)),
            "InvalidSchedule"
        );
        for periods in [
            json!([]),
            json!([{"startPeriod": 0, "limit": 1000}, {"startPeriod": 1, "limit": 2000}]),
            json!([{"startPeriod": 1, "limit": 1000}]),
            json!([{"startPeriod": 0}]),
        ] {
            let mut bad = raw.clone();
            bad["chargingSchedule"][0]["chargingSchedulePeriod"] = periods;
            assert_eq!(reason(put(&mut entries, 1, &bad)), "InvalidSchedule");
        }
        let bad_interval = with(raw, "dynUpdateInterval", json!(0));
        assert_eq!(
            reason(put(&mut entries, 1, &bad_interval)),
            "InvalidProfile"
        );
    }

    #[test]
    fn dynamic_priority_expiry_changes_meter_and_composite_at_the_same_boundary() {
        let mut entries = Vec::new();
        put(
            &mut entries,
            1,
            &profile(1, 0, "TxDefaultProfile", "W", &[(0, 1000.0)]),
        )
        .expect("default profile");
        let mut priority = profile(2, 0, "PriorityCharging", "W", &[(0, 2000.0)]);
        let now = t0() + TimeDelta::milliseconds(250);
        priority["chargingProfileKind"] = json!("Dynamic");
        priority["dynUpdateTime"] = json!(now);
        // A PriorityCharging schedule has no duration (K01.FR.70): the profile ends at validTo.
        priority["validTo"] = json!(now + TimeDelta::seconds(2));
        put(&mut entries, 0, &priority).expect("dynamic priority profile");
        let eval = eval(&entries);
        let tx = Some(TxView {
            priority_charging: true,
            ..view("T1")
        });
        close(
            eval.limit_w(1, tx, 1, now + TimeDelta::seconds(2) - NS),
            2000.0,
        );
        close(eval.limit_w(1, tx, 1, now + TimeDelta::seconds(2)), 1000.0);
        let energy = eval.energy_wh(1, tx, 1, now, now + TimeDelta::seconds(4));
        assert!((energy - 6000.0 / 3600.0).abs() < 1e-8, "{energy}");
        let composite = eval
            .composite(1, 5, Some(ChargingRateUnitType::W), now, tx)
            .expect("composite");
        assert_eq!(composite.schedule_start, now);
        let periods = composite.charging_schedule.charging_schedule_period;
        assert_eq!(periods.len(), 2);
        assert_eq!(periods[0].limit.to_bits(), 2000.0_f64.to_bits());
        assert_eq!(periods[1].limit.to_bits(), 1000.0_f64.to_bits());
        // validTo ends the profile exactly 2 s after the composite starts.
        assert_eq!(periods[1].start_period, 2);
    }

    #[test]
    fn what_the_station_does_not_implement_is_refused_with_the_code_of_ocpp_21() {
        let base = || profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        let refused = |raw: Value| reason(put(&mut Vec::new(), 1, &raw));
        // K01.FR.120: the 2.1 purposes need SupportedAdditionalPurposes.
        let without = Limits {
            purposes: Vec::new(),
            ..limits()
        };
        for purpose in ["LocalGeneration", "PriorityCharging"] {
            let raw = with(base(), "chargingProfilePurpose", json!(purpose));
            assert_eq!(
                reason(put_with(
                    &mut Vec::new(),
                    1,
                    &raw,
                    Origin::Csms,
                    None,
                    &without
                )),
                "UnsupportedPurpose",
                "{purpose}"
            );
            put(&mut Vec::new(), 1, &raw).expect("listed purposes are accepted");
        }
        assert_eq!(
            refused(with_period(base(), "limit_L2", json!(5.0))),
            "PhaseConflict"
        );
        assert_eq!(
            refused(with_period(base(), "evseSleep", json!(true))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with_schedule(base(), "useLocalTime", json!(true))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with_schedule(base(), "randomizedDelay", json!(30))),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with_schedule(
                base(),
                "limitAtSoC",
                json!({"soc": 80, "limit": 3.0})
            )),
            "InvalidSchedule"
        );
        assert_eq!(
            refused(with(base(), "maxOfflineDuration", json!(60))),
            "UnsupportedParam"
        );
        assert_eq!(
            refused(with(base(), "dynUpdateInterval", json!(60))),
            "InvalidProfile"
        );
        let mut no_limit = base();
        no_limit["chargingSchedule"][0]["chargingSchedulePeriod"][0]
            .as_object_mut()
            .expect("an object")
            .remove("limit");
        assert_eq!(refused(no_limit), "InvalidSchedule");
        // What the station does implement is accepted, unknown 2.1 fields included.
        let mut entries = Vec::new();
        let accepted = with_schedule(
            with_period(base(), "operationMode", json!("ChargingOnly")),
            "powerTolerance",
            json!(1.5),
        );
        put(&mut entries, 1, &accepted).expect("ChargingOnly is the supported mode");
        assert_eq!(
            entries.first().map(|e| e.stored.profile.clone()),
            Some(accepted),
            "the stored profile is the one that arrived"
        );
    }

    #[test]
    fn v2x_modes_and_fields_are_refused_with_the_code_of_ocpp_21() {
        let base = || profile(1, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        let refused = |raw: Value| reason(put(&mut Vec::new(), 1, &raw));
        // K01.FR.116: a bidirectional mode needs a bidirectional transaction.
        assert_eq!(
            refused(with_period(
                with_period(base(), "operationMode", json!("CentralSetpoint")),
                "setpoint",
                json!(3.0)
            )),
            "InvalidOperationMode"
        );
        let bidirectional = Limits {
            bidirectional: true,
            ..limits()
        };
        let refused_v2x = |raw: Value| {
            reason(put_with(
                &mut Vec::new(),
                1,
                &raw,
                Origin::Csms,
                None,
                &bidirectional,
            ))
        };
        // K01.FR.115: not in SupportedOperationModes; Q09.FR.01.
        assert_eq!(
            refused_v2x(with_period(
                base(),
                "operationMode",
                json!("LocalFrequency")
            )),
            "InvalidOperationMode"
        );
        assert_eq!(
            refused_v2x(with_period(
                base(),
                "operationMode",
                json!("LocalLoadBalancing")
            )),
            "UnsupportedParam"
        );
        assert_eq!(
            refused_v2x(with_period(base(), "v2xSignalWattCurve", json!([]))),
            "UnsupportedParam"
        );
        assert_eq!(
            refused(with_period(base(), "setpoint_L2", json!(5.0))),
            "PhaseConflict"
        );
        // A discharge limit caps discharging in any mode.
        put(
            &mut Vec::new(),
            1,
            &with_period(base(), "dischargeLimit", json!(-5.0)),
        )
        .expect("a discharge limit is accepted");
    }

    /// A V2X `TxDefaultProfile` on EVSE 1 with one period at 0.
    fn v2x_profile(id: i32, stack: i32, period: Value) -> Value {
        let mut raw = profile(id, stack, "TxDefaultProfile", "W", &[(0, 1.0)]);
        raw["chargingSchedule"][0]["chargingSchedulePeriod"] = Value::Array(vec![period]);
        raw
    }

    #[test]
    fn a_setpoint_profile_without_limit_leaves_the_nominal_power() {
        let bidirectional = Limits {
            bidirectional: true,
            ..limits()
        };
        let mut entries = Vec::new();
        let raw = v2x_profile(
            1,
            0,
            json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -3000.0}),
        );
        put_with(&mut entries, 1, &raw, Origin::Csms, None, &bidirectional)
            .expect("a setpoint profile needs no limit");
        let eval = eval(&entries);
        assert_eq!(
            eval.model.effective_w(eval.limit_w(1, None, 1, at(10))),
            11_000.0
        );
        let lead = eval.v2x_lead(1, None, at(10));
        assert_eq!(
            lead.mode,
            crate::station2::v2x::OperationMode::CentralSetpoint
        );
        assert_eq!(lead.setpoint_w, Some(-3000.0));
        let composite = eval.v2x_composite(1, 60, None, at(0), None);
        let period = &composite.charging_schedule_period[0];
        assert_eq!(period.limit, Some(11_000.0));
        assert_eq!(period.setpoint, Some(-3000.0));
        assert_eq!(period.operation_mode.as_deref(), Some("CentralSetpoint"));
        assert_eq!(period.discharge_limit, None);
        // An Idle profile allows nothing.
        let mut idle = Vec::new();
        let raw = v2x_profile(2, 0, json!({"startPeriod": 0, "operationMode": "Idle"}));
        put_with(&mut idle, 1, &raw, Origin::Csms, None, &bidirectional).expect("Idle");
        let eval_idle = super::Eval {
            entries: &idle,
            model: model(),
            evse_count: 2,
        };
        assert_eq!(eval_idle.limit_w(1, None, 1, at(10)), Some(0.0));
    }

    #[test]
    fn the_leading_period_supplies_the_setpoint_and_the_caps_merge_the_discharge_limit() {
        let bidirectional = Limits {
            bidirectional: true,
            ..limits()
        };
        let mut entries = Vec::new();
        let low = v2x_profile(
            1,
            0,
            json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -1000.0}),
        );
        let high = v2x_profile(
            2,
            5,
            json!({"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -6000.0,
                   "dischargeLimit": -8000.0, "limit": 4000.0}),
        );
        let mut cap = profile(3, 0, "ChargingStationMaxProfile", "W", &[(0, 9000.0)]);
        cap["chargingSchedule"][0]["chargingSchedulePeriod"][0]["dischargeLimit"] = json!(-4000.0);
        for (evse, raw) in [(1, &low), (1, &high), (0, &cap)] {
            put_with(&mut entries, evse, raw, Origin::Csms, None, &bidirectional).expect("valid");
        }
        let eval = eval(&entries);
        let lead = eval.v2x_lead(1, None, at(10));
        assert_eq!(
            lead.setpoint_w,
            Some(-6000.0),
            "the higher stack level leads"
        );
        assert_eq!(
            lead.discharge_limit_w,
            Some(-4000.0),
            "the cap is closer to 0"
        );
        let discharge = crate::station2::v2x::discharge_cap_w(lead, 11_000.0, Some(10_000.0));
        assert_eq!(
            crate::station2::v2x::command_w(lead, 4000.0, discharge),
            Some(-4000.0)
        );
        let composite = eval.v2x_composite(1, 60, None, at(0), None);
        let period = &composite.charging_schedule_period[0];
        assert_eq!(period.limit, Some(4000.0));
        assert_eq!(period.setpoint, Some(-4000.0));
        assert_eq!(period.discharge_limit, Some(-4000.0));
        // In amperes (230 V, 3 phases: 690 W per A).
        let amps = eval.v2x_composite(
            1,
            60,
            Some(crate::ocpp::v2::messages::ChargingRateUnit::A),
            at(0),
            None,
        );
        assert_eq!(amps.charging_schedule_period[0].setpoint, Some(-5.8));
    }

    #[test]
    fn a_remote_start_takes_a_tx_profile_without_a_transaction_id() {
        let mut entries = Vec::new();
        let raw = profile(1, 0, "TxProfile", "A", &[(0, 6.0)]);
        put_with(&mut entries, 1, &raw, Origin::RemoteStart, None, &limits()).expect("accepted");
        let named = with(raw, "transactionId", json!("T1"));
        assert_eq!(
            reason(put_with(
                &mut Vec::new(),
                1,
                &named,
                Origin::RemoteStart,
                None,
                &limits()
            )),
            "InvalidProfile"
        );
        let default = profile(2, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        assert_eq!(
            reason(put_with(
                &mut Vec::new(),
                1,
                &default,
                Origin::RemoteStart,
                None,
                &limits()
            )),
            "InvalidProfile"
        );
    }

    // ---- the actor ---------------------------------------------------------------------

    fn actor() -> Station2Actor {
        actor_with_profile(Protocol::V201, false)
    }

    fn actor_with_profile(protocol: Protocol, basic: bool) -> Station2Actor {
        let mut config = StationConfig::new("ws://127.0.0.1:1")
            .with_connectors(2)
            .without_persistence();
        config.protocol = protocol;
        config.hardware.basic_profile = basic;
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

    fn set_var(actor: &mut Station2Actor, variable: &str, value: &str) {
        let component = Component {
            evse: None,
            name: "SmartChargingCtrlr".to_owned(),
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

    fn install_in(actor: &mut Station2Actor, evse: i32, raw: &Value) {
        let limits = actor.sc_limits();
        let ctx = Admit {
            origin: Origin::Csms,
            limits: &limits,
            active_tx: None,
        };
        let now = actor.clock.now_utc();
        let entry = admit(&actor.charging.entries, evse, raw, &ctx, now, CSMS_SOURCE)
            .expect("the profile is accepted");
        install(&mut actor.charging.entries, entry);
    }

    fn start_spec(remote_start_id: Option<i32>) -> StartSpec {
        StartSpec {
            token: None,
            remote_start_id,
            trigger: TriggerReason::RemoteStart,
            authorized: true,
        }
    }

    #[tokio::test]
    async fn basic_profile_restores_only_supported_schedules() {
        let mut full = actor_with_profile(Protocol::V21, false);
        for (id, purpose, unit) in [
            (1, "TxDefaultProfile", "A"),
            (2, "ChargingStationMaxProfile", "W"),
            (3, "LocalGeneration", "A"),
            (4, "PriorityCharging", "A"),
        ] {
            install_in(&mut full, 0, &profile(id, 0, purpose, unit, &[(0, 6.0)]));
        }
        let stored = full.sc_persist();
        assert_eq!(stored.profiles.len(), 4);
        let mut basic = actor_with_profile(Protocol::V21, true);
        basic.sc_restore(stored);
        let ids: Vec<_> = basic.charging.entries.iter().map(Entry::id).collect();
        assert_eq!(ids, [1]);
    }

    #[tokio::test]
    async fn external_id_limit_and_only_consistent_profiles_survive_a_restart() {
        let mut a = actor_with_profile(Protocol::V21, false);
        set_var(&mut a, "MaxExternalConstraintsId", "10");
        let mut stored = SmartChargingPersist::default();
        for (id, purpose, source) in [
            (10, "ChargingStationExternalConstraints", EXTERNAL_SOURCE),
            (11, "TxDefaultProfile", CSMS_SOURCE),
            (12, "ChargingStationExternalConstraints", EXTERNAL_SOURCE),
            (9, "ChargingStationMaxProfile", CSMS_SOURCE),
            (13, "LocalGeneration", EXTERNAL_SOURCE),
        ] {
            stored.profiles.push(StoredProfile2 {
                evse: 0,
                profile: profile(id, 0, purpose, "A", &[(0, 6.0)]),
                transaction_id: None,
                installed_at: a.clock.now_utc(),
                source: source.to_owned(),
            });
        }
        let mut b = actor_with_profile(Protocol::V21, false);
        b.dm.restore(&a.dm.persist());
        b.sc_restore(stored);
        let ids: Vec<_> = b.charging.entries.iter().map(Entry::id).collect();
        assert_eq!(ids, [10, 11, 13]);
    }

    #[tokio::test]
    async fn profiles_survive_a_restart_except_tx_profiles() {
        let mut a = actor();
        let now = a.clock.now_utc();
        let start = stamp(now);
        let default = with_schedule(
            profile(1, 0, "TxDefaultProfile", "W", &[(0, 3000.0)]),
            "startSchedule",
            json!(start),
        );
        install_in(&mut a, 1, &default);
        install_in(
            &mut a,
            0,
            &with_schedule(
                profile(2, 0, "ChargingStationMaxProfile", "W", &[(0, 9000.0)]),
                "startSchedule",
                json!(start),
            ),
        );
        a.charging.entries.push(
            Entry::new(StoredProfile2 {
                evse: 1,
                profile: with_schedule(tx_profile(3, "T1", 6.0), "startSchedule", json!(start)),
                transaction_id: Some("T1".to_owned()),
                installed_at: now,
                source: CSMS_SOURCE.to_owned(),
            })
            .expect("a TxProfile"),
        );
        let persisted = a.sc_persist();
        assert_eq!(persisted.profiles.len(), 2, "the TxProfile stays out");
        let json = serde_json::to_value(&persisted).expect("serializes");
        let mut stored: SmartChargingPersist = serde_json::from_value(json).expect("loads");
        // Entries a restore must not trust: an EVSE that does not exist, a repeated id, a
        // profile that does not parse and a TxProfile.
        let extra = |evse: u32, id: i32, raw: Value| StoredProfile2 {
            evse,
            profile: with(raw, "id", json!(id)),
            transaction_id: None,
            installed_at: now,
            source: CSMS_SOURCE.to_owned(),
        };
        stored.profiles.push(extra(9, 20, default.clone()));
        stored.profiles.push(extra(1, 1, default.clone()));
        stored.profiles.push(StoredProfile2 {
            evse: 1,
            profile: json!({"id": 30}),
            transaction_id: None,
            installed_at: now,
            source: CSMS_SOURCE.to_owned(),
        });
        stored
            .profiles
            .push(extra(1, 31, tx_profile(31, "T9", 6.0)));
        let mut b = actor();
        b.sc_restore(stored);
        let ids: Vec<i32> = b.charging.entries.iter().map(Entry::id).collect();
        assert_eq!(ids, [1, 2]);
        // A file from before the profiles were stored has none.
        let old: SmartChargingPersist = serde_json::from_value(json!({})).expect("old file loads");
        assert_eq!(old.profiles.len(), 0);
    }

    #[tokio::test]
    async fn pending_remote_start_profile_is_released_on_connect_timeout() {
        let mut a = actor();
        let raw = profile(7, 0, "TxProfile", "A", &[(0, 6.0)]);
        a.sc_remote_start_profile(1, &raw, 5).expect("accepted");
        a.on_authorized(
            1,
            super::super::types::IdTokenRef::new(
                "REMOTE",
                crate::ocpp::v2::types::IdTokenType::Central,
            ),
            Some(5),
            TriggerReason::RemoteStart,
        )
        .expect("authorization waits for the EV");
        assert_eq!(a.charging.pending.len(), 1);
        a.on_ev_connect_timeout(1);
        assert!(a.charging.pending.is_empty());
    }

    #[tokio::test]
    async fn a_remote_start_profile_binds_to_the_transaction_that_starts() {
        let mut a = actor();
        let raw = profile(7, 0, "TxProfile", "A", &[(0, 6.0)]);
        a.sc_remote_start_profile(1, &raw, 5).expect("accepted");
        assert!(a.charging.entries.is_empty(), "nothing is installed yet");
        let tx = a
            .begin_transaction(1, start_spec(Some(5)))
            .expect("transaction starts");
        let entry = a.charging.entries.first().expect("installed");
        assert_eq!(entry.stored.transaction_id.as_deref(), Some(tx.0.as_str()));
        assert_eq!(
            entry.stored.profile["transactionId"],
            json!(tx.0),
            "the reported profile names the transaction"
        );
        a.sc_tx_ended(&tx.0);
        assert!(
            a.charging.entries.is_empty(),
            "it ends with the transaction"
        );
    }

    #[tokio::test]
    async fn a_remote_start_profile_is_kept_for_its_own_start() {
        let mut a = actor();
        let raw = profile(7, 0, "TxProfile", "A", &[(0, 6.0)]);
        a.sc_remote_start_profile(1, &raw, 5).expect("accepted");
        a.begin_transaction(1, start_spec(None))
            .expect("a local start");
        assert!(a.charging.entries.is_empty());
        assert_eq!(a.charging.pending.len(), 1);
        a.sc_forget_pending(1, 6);
        assert_eq!(a.charging.pending.len(), 1);
        a.sc_forget_pending(1, 5);
        assert!(a.charging.pending.is_empty());
    }

    #[tokio::test]
    async fn a_remote_start_profile_is_checked_before_the_start() {
        let mut a = actor();
        let default = profile(7, 0, "TxDefaultProfile", "A", &[(0, 6.0)]);
        let refused = a
            .sc_remote_start_profile(1, &default, 5)
            .expect_err("only a TxProfile");
        assert_eq!(refused.reason_code, "InvalidProfile");
        // With smart charging off the profile is ignored (K05.FR.04).
        set_var(&mut a, "Enabled", "false");
        a.sc_remote_start_profile(1, &default, 5)
            .expect("ignored, not refused");
        assert!(a.charging.pending.is_empty());
    }

    #[tokio::test]
    async fn the_meter_energy_follows_the_limit() {
        let mut a = actor();
        let hour = Duration::from_secs(3600);
        let nominal = PowerModel::from_config(&a.config).nominal_w;
        let now = a.clock.now_utc();
        let free = a.sc_energy_wh(1, now, hour);
        assert!((free - nominal).abs() < 1e-6, "no profile: nominal power");
        let low = with_schedule(
            profile(1, 0, "TxDefaultProfile", "W", &[(0, 1000.0)]),
            "startSchedule",
            json!(stamp(now)),
        );
        install_in(&mut a, 1, &low);
        let limited = a.sc_energy_wh(1, now, hour);
        assert!((limited - 1000.0).abs() < 1e-6, "{limited}");
        assert!((a.sc_offered_w(1) - 1000.0).abs() < 1e-6);
        // Another EVSE is not limited.
        assert!((a.sc_energy_wh(2, now, hour) - nominal).abs() < 1e-6);
        let zero = with_schedule(
            profile(2, 1, "TxDefaultProfile", "A", &[(0, 0.0)]),
            "startSchedule",
            json!(stamp(now)),
        );
        install_in(&mut a, 1, &zero);
        assert_eq!(a.sc_energy_wh(1, now, hour), 0.0);
        // Smart charging off: the profiles are inert.
        set_var(&mut a, "Enabled", "false");
        assert!((a.sc_energy_wh(1, now, hour) - nominal).abs() < 1e-6);
        assert!((a.sc_offered_w(1) - nominal).abs() < 1e-6);
    }

    #[tokio::test]
    #[cfg(not(target_arch = "wasm32"))]
    async fn expired_dynamic_profile_does_not_send_its_queued_pull() {
        use crate::ocpp::v2::messages::RegistrationStatus;
        use crate::ws::{ConnectOptions, Connection, SchemaSet};
        use kirby_ocpp_testkit::{CsmsOptions, Fault, MockCsms, Reply, SubprotocolPolicy};
        use tokio::time::timeout;

        const STEP: Duration = Duration::from_secs(5);
        let csms = timeout(
            STEP,
            MockCsms::start(CsmsOptions {
                subprotocol: SubprotocolPolicy::Require(Protocol::V21.token().to_owned()),
                ..CsmsOptions::default()
            }),
        )
        .await
        .expect("mock CSMS start deadline")
        .expect("mock CSMS starts");
        let mut config = StationConfig::new(csms.url()).without_persistence();
        config.protocol = Protocol::V21;
        let (conn, _events) = Connection::connect(
            csms.url(),
            "CP",
            &config.tls,
            Protocol::V21.token(),
            ConnectOptions {
                call_timeout: STEP,
                ..ConnectOptions::default()
            }
            .with_schemas(SchemaSet::for_protocol(Protocol::V21).expect("2.1 schemas")),
        )
        .await
        .expect("connect to the mock CSMS");
        let (_commands, receiver) = mpsc::channel(4);
        let (events, _) = broadcast::channel(64);
        let clock = ManualClock::new(t0());
        let (mut actor, _) =
            Station2Actor::new(config, Arc::new(clock.clone()), receiver, events, None);
        actor.state.registration = Some(RegistrationStatus::Accepted);
        actor.link.conn = Some(conn.clone());

        csms.inject(Fault::silence("Heartbeat"));
        csms.respond("Heartbeat", |_| Reply::Result(json!({"currentTime": t0()})));
        csms.respond(PullDynamicScheduleUpdate::NAME, |_| {
            Reply::Result(json!({"status": "Accepted"}))
        });
        let mark = csms.mark();
        let blocked = conn
            .enqueue("Heartbeat", json!({}), None, true)
            .expect("queue a heartbeat");
        csms.wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
            .await
            .expect("blocking heartbeat reaches the CSMS");
        let heartbeat = csms
            .calls_since(mark)
            .into_iter()
            .find(|call| call.action == "Heartbeat")
            .expect("blocking heartbeat");

        let mut raw = profile(99, 0, "TxDefaultProfile", "W", &[(0, 2000.0)]);
        raw["chargingProfileKind"] = json!("Dynamic");
        raw["dynUpdateTime"] = json!(at(-1));
        raw["dynUpdateInterval"] = json!(1);
        raw["validTo"] = json!(at(1));
        install_in(&mut actor, 1, &raw);
        actor.on_dynamic_profiles_timer();
        assert!(actor.charging.dynamic_pulls.contains(&99));
        let barrier = conn
            .enqueue("Heartbeat", json!({}), None, true)
            .expect("queue a heartbeat after the pull");

        clock.set(at(1));
        actor.on_dynamic_profiles_timer();
        csms.send_raw(json!([3, heartbeat.message_id, {"currentTime": at(1)}]).to_string())
            .expect("release the blocking heartbeat");
        timeout(STEP, blocked.wait())
            .await
            .expect("blocking heartbeat deadline")
            .expect("blocking heartbeat answered");
        timeout(STEP, barrier.wait())
            .await
            .expect("FIFO barrier deadline")
            .expect("FIFO barrier answered");
        assert!(
            csms.calls_since(mark)
                .iter()
                .all(|call| call.action != PullDynamicScheduleUpdate::NAME),
            "a pull was sent after validTo"
        );
    }

    #[tokio::test]
    async fn expired_profiles_are_pruned_and_not_counted() {
        let mut a = actor();
        let now = a.clock.now_utc();
        let raw = with_schedule(
            with(
                profile(1, 0, "TxDefaultProfile", "W", &[(0, 3000.0)]),
                "validTo",
                json!(stamp(now + TimeDelta::seconds(10))),
            ),
            "startSchedule",
            json!(stamp(now)),
        );
        install_in(&mut a, 1, &raw);
        assert_eq!(a.charging_profile_count(), 1);
        a.clock.now_utc();
        let clock = ManualClock::new(now + TimeDelta::seconds(10));
        a.clock = Arc::new(clock);
        assert_eq!(a.charging_profile_count(), 0);
        a.sc_prune(a.clock.now_utc());
        assert!(a.charging.entries.is_empty());
    }
}
