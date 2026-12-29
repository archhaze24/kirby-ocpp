//! Admission of a charging profile: the rules of [`admit`] and the replacement of installed
//! profiles.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::{Entry, MAX_PROFILE_BYTES, StoredProfile2};
use crate::ocpp::v2::messages::{
    ChargingProfile, ChargingProfileKind, ChargingProfilePurpose, ChargingRateUnit,
    ChargingSchedule,
};
use crate::ocpp::v2::types::{StatusInfo, WireEnum};
use crate::station::smart_charging::shape_error;
use crate::station2::v2x;

/// Why a profile is refused: the `reasonCode` and a short explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rejection {
    pub reason: &'static str,
    pub info: String,
}

pub(super) fn reject(reason: &'static str, info: impl Into<String>) -> Rejection {
    Rejection {
        reason,
        info: info.into(),
    }
}

impl Rejection {
    pub(super) fn status_info(&self) -> StatusInfo {
        StatusInfo {
            reason_code: self.reason.to_owned(),
            additional_info: Some(self.info.clone()),
            custom_data: None,
        }
    }
}

/// Where a profile comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// `SetChargingProfile`.
    Csms,
    /// `RequestStartTransaction`: a `TxProfile` of a transaction that does not exist yet.
    RemoteStart,
    /// The simulated external system: a `ChargingStationExternalConstraints` profile.
    External,
}

/// The limits the device model sets.
#[derive(Debug, Clone)]
pub(super) struct Limits {
    pub evse_count: u32,
    pub phases: u8,
    pub max_stack: i32,
    pub max_periods: usize,
    pub max_entries: usize,
    /// OCPP 2.1 `SmartChargingCtrlr.MaxExternalConstraintsId`, when set.
    pub max_external_id: Option<i32>,
    /// `SmartChargingCtrlr.RateUnit`.
    pub units: Vec<ChargingRateUnit>,
    /// `SmartChargingCtrlr.SupportedAdditionalPurposes` (empty on 2.0.1).
    pub purposes: Vec<String>,
    /// Most charging schedules of a `TxProfile`: 3 for an ISO 15118 transaction (K15.FR.07,
    /// K18.FR.07), else 1.
    pub tx_schedules: usize,
    /// OCPP 2.1 V2X: the transaction on the EVSE negotiated bidirectional power transfer, or,
    /// without one, `V2XChargingCtrlr.Enabled` (K01.FR.116).
    pub bidirectional: bool,
}

/// K01.FR.80 to K01.FR.82 reserve the lower IDs for external constraints.
/// The ceiling does not apply to local generation supplied by an EMS.
pub(super) fn id_allowed(profile: &ChargingProfile, external: bool, maximum: i32) -> bool {
    if external {
        profile.charging_profile_purpose
            != ChargingProfilePurpose::ChargingStationExternalConstraints
            || profile.id <= maximum
    } else {
        profile.id > maximum
    }
}

impl Limits {
    /// Check the additional purposes in K01.FR.120 on admission and after a restart.
    pub(super) fn supports_purpose(&self, purpose: ChargingProfilePurpose) -> bool {
        match purpose {
            ChargingProfilePurpose::LocalGeneration | ChargingProfilePurpose::PriorityCharging => {
                self.purposes.iter().any(|item| item == purpose.as_str())
            }
            _ => true,
        }
    }
}

/// What the admission of one profile depends on.
pub(super) struct Admit<'a> {
    pub origin: Origin,
    pub limits: &'a Limits,
    /// The transaction running on the EVSE.
    pub active_tx: Option<&'a str>,
}

/// Whether the installed profile `existing` makes way for `new` (it has the same id, or the
/// same EVSE, purpose and stack level and comes from the same side: the CSMS or the external
/// system, which may both set `LocalGeneration`).
fn replaces(existing: &Entry, new: &Entry) -> bool {
    existing.id() == new.id()
        || (existing.stored.evse == new.stored.evse
            && existing.purpose() == new.purpose()
            && existing.typed.stack_level == new.typed.stack_level
            && existing.by_external_system() == new.by_external_system())
}

pub(super) fn has_room(entries: &[Entry], new: &Entry, max: usize) -> bool {
    entries
        .iter()
        .filter(|existing| !replaces(existing, new))
        .count()
        < max
}

/// Installs `entry`, replacing what it replaces.
pub(super) fn install(entries: &mut Vec<Entry>, entry: Entry) {
    entries.retain(|existing| !replaces(existing, &entry));
    entries.push(entry);
}

/// Profile fields of OCPP 2.1 the station does not implement, and the V2X fields of each
/// period ([`v2x::check_period`]). The 2.0.1 schema rejects them before a payload gets here.
fn unsupported_fields(raw: &Value) -> Option<Rejection> {
    let has = |value: &Value, key: &str| value.get(key).is_some();
    if has(raw, "maxOfflineDuration") || has(raw, "invalidAfterOfflineDuration") {
        return Some(reject(
            "UnsupportedParam",
            "maxOfflineDuration is not supported",
        ));
    }
    for schedule in raw.get("chargingSchedule")?.as_array()? {
        if has(schedule, "limitAtSoC") {
            return Some(reject("InvalidSchedule", "limitAtSoC is not supported"));
        }
        if schedule.get("useLocalTime").and_then(Value::as_bool) == Some(true) {
            return Some(reject("InvalidSchedule", "useLocalTime is not supported"));
        }
        if schedule
            .get("randomizedDelay")
            .and_then(Value::as_i64)
            .is_some_and(|delay| delay > 0)
        {
            return Some(reject(
                "InvalidSchedule",
                "randomizedDelay is not supported",
            ));
        }
        let periods = schedule
            .get("chargingSchedulePeriod")
            .and_then(Value::as_array);
        for period in periods.into_iter().flatten() {
            if let Err((reason, info)) = v2x::check_period(period) {
                return Some(reject(reason, info));
            }
        }
    }
    None
}

/// Rule 4 of [`admit`]: the operation modes of the periods ([`v2x::check_modes`], K01.FR.111
/// to FR.116, K29.FR.03, Q09.FR.01).
fn check_operation_mode(
    typed: &ChargingProfile,
    raw: &Value,
    limits: &Limits,
) -> Result<(), Rejection> {
    let ctx = v2x::ModeContext {
        purpose: typed.charging_profile_purpose,
        dynamic: typed.charging_profile_kind == ChargingProfileKind::Dynamic,
        bidirectional: limits.bidirectional,
    };
    v2x::check_modes(ctx, raw).map_err(|(reason, info)| reject(reason, info))
}

/// Rules 2 and 3 of [`admit`]: what purpose and kind the origin and the EVSE allow.
fn check_placement(
    purpose: ChargingProfilePurpose,
    kind: ChargingProfileKind,
    evse: u32,
    origin: Origin,
    limits: &Limits,
) -> Result<(), Rejection> {
    // K01.FR.120: the purposes new in OCPP 2.1 need `SupportedAdditionalPurposes`.
    if !limits.supports_purpose(purpose) {
        return Err(reject(
            "UnsupportedPurpose",
            format!("{} is not supported", purpose.as_str()),
        ));
    }
    match (purpose, origin) {
        (ChargingProfilePurpose::ChargingStationExternalConstraints, Origin::Csms) => {
            return Err(reject(
                "InvalidProfile",
                "ChargingStationExternalConstraints cannot be set by the CSMS",
            ));
        }
        (ChargingProfilePurpose::TxProfile, Origin::RemoteStart)
        | (
            ChargingProfilePurpose::ChargingStationExternalConstraints
            | ChargingProfilePurpose::LocalGeneration,
            Origin::External,
        )
        | (_, Origin::Csms) => {}
        (_, Origin::RemoteStart) => {
            return Err(reject(
                "InvalidProfile",
                "a remote start takes a TxProfile only",
            ));
        }
        (_, Origin::External) => {
            return Err(reject("InvalidProfile", "not an external constraint"));
        }
    }
    match purpose {
        ChargingProfilePurpose::ChargingStationMaxProfile => {
            if evse != 0 {
                return Err(reject(
                    "InvalidProfile",
                    "ChargingStationMaxProfile belongs on EVSE 0",
                ));
            }
            if kind == ChargingProfileKind::Relative {
                return Err(reject(
                    "InvalidProfile",
                    "ChargingStationMaxProfile cannot be Relative",
                ));
            }
        }
        ChargingProfilePurpose::TxProfile if evse == 0 => {
            return Err(reject("InvalidProfile", "TxProfile needs an EVSE above 0"));
        }
        _ => {}
    }
    Ok(())
}

/// Rules 5 and 6 of [`admit`] (without the number of schedules): the schedule itself.
fn check_schedule(
    typed: &ChargingProfile,
    schedule: &ChargingSchedule,
    limits: &Limits,
) -> Result<(), Rejection> {
    let kind = typed.charging_profile_kind;
    if typed.stack_level < 0 || typed.stack_level > limits.max_stack {
        return Err(reject(
            "InvalidStackLevel",
            format!("stackLevel must be from 0 to {}", limits.max_stack),
        ));
    }
    if schedule.charging_schedule_period.len() > limits.max_periods {
        return Err(reject(
            "TooManyElements",
            format!("at most {} periods per schedule", limits.max_periods),
        ));
    }
    if schedule
        .charging_schedule_period
        .iter()
        .any(|period| period.limit.is_none() && v2x::needs_limit(period.operation_mode.as_deref()))
    {
        return Err(reject(
            "InvalidSchedule",
            "every period needs a limit, unless its operation mode sets none",
        ));
    }
    match (kind, schedule.start_schedule.is_some()) {
        (ChargingProfileKind::Absolute | ChargingProfileKind::Recurring, false) => {
            return Err(reject(
                "InvalidSchedule",
                "Absolute and Recurring profiles need startSchedule",
            ));
        }
        (ChargingProfileKind::Relative, true) => {
            return Err(reject(
                "InvalidSchedule",
                "a Relative profile has no startSchedule",
            ));
        }
        _ => {}
    }
    if kind == ChargingProfileKind::Recurring && typed.recurrency_kind.is_none() {
        return Err(reject(
            "InvalidProfile",
            "a Recurring profile needs recurrencyKind",
        ));
    }
    if !limits.units.contains(&schedule.charging_rate_unit) {
        return Err(reject(
            "UnsupportedRateUnit",
            format!("{} is not supported", schedule.charging_rate_unit.as_str()),
        ));
    }
    for period in &schedule.charging_schedule_period {
        if period
            .number_phases
            .is_some_and(|phases| phases < 1 || phases > i32::from(limits.phases))
        {
            return Err(reject(
                "InvalidSchedule",
                format!("the station has {} phase(s)", limits.phases),
            ));
        }
        if period.phase_to_use.is_some() {
            return Err(reject(
                "InvalidSchedule",
                "phaseToUse is not supported (no phase switching)",
            ));
        }
    }
    Ok(())
}

/// Rule 5 of [`admit`]: one charging schedule (K01.FR.34), up to `tx_schedules` with distinct
/// ids in a `TxProfile` of an ISO 15118 transaction (K15.FR.07, K18.FR.07), each checked by
/// [`check_schedule`].
fn check_schedules(typed: &ChargingProfile, limits: &Limits) -> Result<(), Rejection> {
    let schedules = typed.charging_schedule.as_slice();
    let most = if typed.charging_profile_purpose == ChargingProfilePurpose::TxProfile {
        limits.tx_schedules.max(1)
    } else {
        1
    };
    if schedules.is_empty() || schedules.len() > most {
        return Err(reject(
            "InvalidSchedule",
            if most == 1 {
                "the profile needs exactly one charging schedule".to_owned()
            } else {
                format!("the profile needs one to {most} charging schedules")
            },
        ));
    }
    if typed.charging_profile_purpose == ChargingProfilePurpose::PriorityCharging
        && schedules.iter().any(|schedule| schedule.duration.is_some())
    {
        // K01.FR.70: it lasts until the transaction ends.
        return Err(reject(
            "InvalidSchedule",
            "a PriorityCharging schedule has no duration",
        ));
    }
    for (index, schedule) in schedules.iter().enumerate() {
        if schedules
            .iter()
            .take(index)
            .any(|other| other.id == schedule.id)
        {
            return Err(reject(
                "InvalidSchedule",
                "the charging schedules need distinct ids",
            ));
        }
        check_schedule(typed, schedule, limits)?;
    }
    Ok(())
}

/// Rule 7 of [`admit`]: the transaction a `TxProfile` names.
fn check_transaction(typed: &ChargingProfile, ctx: &Admit<'_>) -> Result<(), Rejection> {
    if typed.charging_profile_purpose != ChargingProfilePurpose::TxProfile {
        if typed.charging_profile_purpose == ChargingProfilePurpose::PriorityCharging
            && typed.transaction_id.is_some()
        {
            return Err(reject(
                "InvalidProfile",
                "a PriorityCharging profile has no transactionId",
            ));
        }
        return Ok(());
    }
    match (ctx.origin, typed.transaction_id.as_deref()) {
        (Origin::Csms, None) => Err(reject(
            "InvalidProfile",
            "a TxProfile needs a transactionId",
        )),
        (Origin::Csms, Some(named)) if ctx.active_tx != Some(named) => {
            Err(reject("TxNotFound", "no such transaction on the EVSE"))
        }
        (Origin::RemoteStart, Some(_)) => Err(reject(
            "InvalidProfile",
            "the profile of a remote start has no transactionId",
        )),
        _ => Ok(()),
    }
}

/// Validates the Dynamic format and initializes its update time (K28.FR.01–05).
fn prepare_profile(
    raw: &Value,
    typed: &mut ChargingProfile,
    now: DateTime<Utc>,
) -> Result<Value, Rejection> {
    let mut profile = raw.clone();
    if typed.charging_profile_kind == ChargingProfileKind::Dynamic {
        if typed
            .dyn_update_interval
            .is_some_and(|interval| interval < 1)
        {
            return Err(reject(
                "InvalidProfile",
                "dynUpdateInterval must be at least 1",
            ));
        }
        if typed.dyn_update_time.is_none() {
            typed.dyn_update_time = Some(now);
            profile["dynUpdateTime"] = json!(now);
        }
    } else if raw.get("dynUpdateInterval").is_some() || raw.get("dynUpdateTime").is_some() {
        return Err(reject(
            "InvalidProfile",
            "dynUpdateInterval and dynUpdateTime need a Dynamic profile",
        ));
    }
    let dynamic = typed.charging_profile_kind == ChargingProfileKind::Dynamic;
    if dynamic
        && !matches!(
            typed.charging_schedule.as_slice(),
            [schedule] if matches!(
                schedule.charging_schedule_period.as_slice(),
                [period] if period.start_period == 0
                    && (period.limit.is_some()
                        || !v2x::needs_limit(period.operation_mode.as_deref()))
            )
        )
    {
        return Err(reject(
            "InvalidSchedule",
            "a Dynamic profile needs one schedule and one period at 0 with a limit (or a \
             setpoint mode)",
        ));
    }
    Ok(profile)
}

/// Checks a profile for `evse` against the rules of K01 and builds the entry to install.
///
/// The rules, in the order they are checked (the first failure decides):
///
/// 1. The profile parses, its ID respects `MaxExternalConstraintsId` when set
///    (`InvalidProfileId`, K01.FR.81/82) and the EVSE exists (`UnknownEVSE`).
/// 2. The purpose: `LocalGeneration` and `PriorityCharging` need
///    `SupportedAdditionalPurposes` (`UnsupportedPurpose`, K01.FR.120); the CSMS may not set
///    `ChargingStationExternalConstraints` (K01.FR.22); a remote start carries a `TxProfile`
///    only (K05.FR.02); the external system sets external constraints and local generation
///    only, of any kind (K27, K29).
/// 3. A max profile belongs on EVSE 0 and is not `Relative` (K01.FR.38); a `TxProfile` on an
///    EVSE above 0 (K01.FR.16).
/// 4. The operation modes ([`check_operation_mode`]), the V2X fields of each period and the
///    2.1 fields the station does not implement ([`unsupported_fields`]).
/// 5. One schedule only (K01.FR.34; up to three with distinct ids in a `TxProfile` of an ISO
///    15118 transaction, K15.FR.07, K18.FR.07); a `Dynamic` schedule has one period (K28.FR.01);
///    stack level within `ProfileStackLevel`; at most
///    `PeriodsPerSchedule` periods (`TooManyElements`); every period has a limit unless its
///    operation mode sets none (the setpoint modes and `Idle`); the first
///    starts at 0 and starts increase (K01.FR.31/35); `Absolute` and `Recurring` need
///    `startSchedule` (K01.FR.40), `Relative` has none (K01.FR.41); `Recurring` needs
///    `recurrencyKind` (K01.FR.60). `InvalidSchedule` unless named otherwise.
/// 6. The rate unit is listed in `SmartChargingCtrlr.RateUnit` (`UnsupportedRateUnit`,
///    K01.FR.26); `numberPhases` is within the station's phases and `phaseToUse` is absent
///    (K01.FR.43/48).
/// 7. A `TxProfile` of the CSMS names the transaction running on the EVSE (`TxNotFound`,
///    K01.FR.09/33); from a remote start it names none.
/// 8. The id is not one of a profile of the external system (`InvalidProfileId`, K01.FR.05); a
///    `TxDefaultProfile` does not share its stack level with another id on EVSE 0 or on a
///    specific EVSE (`DuplicateProfile`, K01.FR.52/53).
/// 9. Room: at most `Entries` maximum profiles after what the new one replaces.
pub(super) fn admit(
    entries: &[Entry],
    evse: i32,
    raw: &Value,
    ctx: &Admit<'_>,
    now: DateTime<Utc>,
    source: &str,
) -> Result<Entry, Rejection> {
    if raw.to_string().len() > MAX_PROFILE_BYTES {
        return Err(reject("TooLarge", "the charging profile exceeds 64 KiB"));
    }
    let limits = ctx.limits;
    let mut typed: ChargingProfile = serde_json::from_value(raw.clone())
        .map_err(|error| reject("InvalidProfile", format!("the profile is invalid: {error}")))?;
    if let Some(maximum) = limits.max_external_id
        && !id_allowed(&typed, ctx.origin == Origin::External, maximum)
    {
        return Err(reject(
            "InvalidProfileId",
            format!(
                "profile {} conflicts with MaxExternalConstraintsId {maximum}",
                typed.id
            ),
        ));
    }
    let evse = u32::try_from(evse)
        .ok()
        .filter(|evse| *evse <= limits.evse_count)
        .ok_or_else(|| reject("UnknownEVSE", "the EVSE does not exist"))?;
    let purpose = typed.charging_profile_purpose;
    check_placement(
        purpose,
        typed.charging_profile_kind,
        evse,
        ctx.origin,
        limits,
    )?;
    let profile = prepare_profile(raw, &mut typed, now)?;
    check_operation_mode(&typed, raw, limits)?;
    if let Some(rejection) = unsupported_fields(raw) {
        return Err(rejection);
    }
    check_schedules(&typed, limits)?;
    check_transaction(&typed, ctx)?;
    let stored = StoredProfile2 {
        evse,
        profile,
        transaction_id: (purpose == ChargingProfilePurpose::TxProfile)
            .then(|| typed.transaction_id.clone())
            .flatten(),
        installed_at: now,
        source: source.to_owned(),
    };
    let entry = Entry::from_typed(stored, typed)
        .ok_or_else(|| reject("InvalidProfile", "the profile cannot be evaluated"))?;
    if let Some(error) = shape_error(&entry.legacy.profile) {
        return Err(reject("InvalidSchedule", error.to_string()));
    }
    if entries.iter().any(|existing| {
        existing.id() == entry.id() && existing.by_external_system() != entry.by_external_system()
    }) {
        return Err(reject(
            "InvalidProfileId",
            if entry.by_external_system() {
                "the id belongs to a CSMS profile"
            } else {
                "the id belongs to an external constraint"
            },
        ));
    }
    if matches!(
        purpose,
        ChargingProfilePurpose::TxDefaultProfile | ChargingProfilePurpose::PriorityCharging
    ) && entries.iter().any(|existing| {
        existing.purpose() == purpose
            && existing.typed.stack_level == entry.typed.stack_level
            && existing.id() != entry.id()
            && (existing.stored.evse == 0) != (entry.stored.evse == 0)
    }) {
        return Err(reject(
            "DuplicateProfile",
            format!(
                "another {} has this stack level on EVSE 0 or on a specific EVSE",
                purpose.as_str()
            ),
        ));
    }
    if !has_room(entries, &entry, limits.max_entries) {
        return Err(reject(
            "TooManyElements",
            format!("at most {} profiles", limits.max_entries),
        ));
    }
    Ok(entry)
}
