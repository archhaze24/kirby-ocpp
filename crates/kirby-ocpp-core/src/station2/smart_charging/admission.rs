//! Admission of a charging profile: the rules of [`admit`] and the replacement of installed
//! profiles.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::{Entry, MAX_PROFILE_BYTES, StoredProfile2};
use crate::ocpp::v2::messages::{
    ChargingProfile, ChargingProfileKind, ChargingProfilePurpose, ChargingSchedule,
};
use crate::ocpp::v2::types::{StatusInfo, WireEnum};
use crate::station::smart_charging::shape_error;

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
    /// `SmartChargingCtrlr.RateUnit`.
    pub units: Vec<String>,
    /// `SmartChargingCtrlr.SupportedAdditionalPurposes` (empty on 2.0.1).
    pub purposes: Vec<String>,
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

/// Profile fields of OCPP 2.1 the station does not implement. The 2.0.1 schema rejects them
/// before a payload gets here.
fn unsupported_fields(raw: &Value) -> Option<Rejection> {
    let has = |value: &Value, key: &str| value.get(key).is_some();
    if has(raw, "maxOfflineDuration") || has(raw, "invalidAfterOfflineDuration") {
        return Some(reject(
            "UnsupportedParam",
            "maxOfflineDuration is not supported",
        ));
    }
    let schedule = raw.get("chargingSchedule")?.as_array()?.first()?;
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
    for period in schedule.get("chargingSchedulePeriod")?.as_array()? {
        if has(period, "limit_L2") || has(period, "limit_L3") {
            return Some(reject(
                "PhaseConflict",
                "limits per phase are not supported",
            ));
        }
        if period.get("evseSleep").and_then(Value::as_bool) == Some(true) {
            return Some(reject("InvalidSchedule", "evseSleep is not supported"));
        }
        for key in [
            "dischargeLimit",
            "dischargeLimit_L2",
            "dischargeLimit_L3",
            "setpoint",
            "setpoint_L2",
            "setpoint_L3",
            "setpointReactive",
            "setpointReactive_L2",
            "setpointReactive_L3",
            "v2xBaseline",
            "v2xFreqWattCurve",
            "v2xSignalWattCurve",
            "preconditioningRequest",
        ] {
            if has(period, key) {
                return Some(reject(
                    "UnsupportedParam",
                    format!("{key} is not supported"),
                ));
            }
        }
    }
    None
}

/// Rule 4 of [`admit`]: the operation modes of the periods (K01.FR.111 to FR.114, K29.FR.03).
/// `ChargingOnly` is accepted everywhere; `ExternalLimits` in external constraints and local
/// generation, and in a `Dynamic` `TxProfile` or `TxDefaultProfile` whose limit the external
/// system sets. Every other mode is `InvalidOperationMode`.
fn check_operation_mode(typed: &ChargingProfile) -> Result<(), Rejection> {
    let purpose = typed.charging_profile_purpose;
    let external_limits = match purpose {
        ChargingProfilePurpose::ChargingStationExternalConstraints
        | ChargingProfilePurpose::LocalGeneration => true,
        ChargingProfilePurpose::TxProfile | ChargingProfilePurpose::TxDefaultProfile => {
            typed.charging_profile_kind == ChargingProfileKind::Dynamic
        }
        _ => false,
    };
    let modes = typed
        .charging_schedule
        .iter()
        .flat_map(|schedule| &schedule.charging_schedule_period)
        .filter_map(|period| period.operation_mode.as_deref());
    for mode in modes {
        match mode {
            "ChargingOnly" => {}
            "ExternalLimits" if external_limits => {}
            "ExternalLimits" => {
                return Err(reject(
                    "InvalidOperationMode",
                    format!(
                        "ExternalLimits needs external constraints, local generation or a \
                         Dynamic TxProfile or TxDefaultProfile, not a {} {}",
                        typed.charging_profile_kind.as_str(),
                        purpose.as_str()
                    ),
                ));
            }
            _ => {
                return Err(reject(
                    "InvalidOperationMode",
                    "only the operation modes ChargingOnly and ExternalLimits are supported",
                ));
            }
        }
    }
    Ok(())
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
    if matches!(
        purpose,
        ChargingProfilePurpose::LocalGeneration | ChargingProfilePurpose::PriorityCharging
    ) && !limits.purposes.iter().any(|item| item == purpose.as_str())
    {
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
        .any(|period| period.limit.is_none())
    {
        return Err(reject("InvalidSchedule", "every period needs a limit"));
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
    if !limits
        .units
        .iter()
        .any(|unit| unit == schedule.charging_rate_unit.as_str())
    {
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
                [period] if period.start_period == 0 && period.limit.is_some()
            )
        )
    {
        return Err(reject(
            "InvalidSchedule",
            "a Dynamic profile needs one schedule and one period at 0 with a limit",
        ));
    }
    Ok(profile)
}

/// Checks a profile for `evse` against the rules of K01 and builds the entry to install.
///
/// The rules, in the order they are checked (the first failure decides):
///
/// 1. The profile parses; the EVSE exists (`UnknownEVSE`).
/// 2. The purpose: `LocalGeneration` and `PriorityCharging` need
///    `SupportedAdditionalPurposes` (`UnsupportedPurpose`, K01.FR.120); the CSMS may not set
///    `ChargingStationExternalConstraints` (K01.FR.22); a remote start carries a `TxProfile`
///    only (K05.FR.02); the external system sets external constraints and local generation
///    only, of any kind (K27, K29).
/// 3. A max profile belongs on EVSE 0 and is not `Relative` (K01.FR.38); a `TxProfile` on an
///    EVSE above 0 (K01.FR.16).
/// 4. The operation modes ([`check_operation_mode`]) and the 2.1 fields the station does not
///    implement ([`unsupported_fields`]).
/// 5. One schedule only (K01.FR.34); a `Dynamic` schedule has one period (K28.FR.01);
///    stack level within `ProfileStackLevel`; at most
///    `PeriodsPerSchedule` periods (`TooManyElements`); every period has a limit; the first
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
    check_operation_mode(&typed)?;
    if let Some(rejection) = unsupported_fields(raw) {
        return Err(rejection);
    }
    let [schedule] = typed.charging_schedule.as_slice() else {
        return Err(reject(
            "InvalidSchedule",
            "the profile needs exactly one charging schedule",
        ));
    };
    check_schedule(&typed, schedule, limits)?;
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
