//! Evaluation of the installed profiles: the adapter to the 1.6 math, the limit and energy
//! of an EVSE, the composite schedule and the merge of two composites (see the parent module
//! docs).

use chrono::{DateTime, TimeDelta, Utc};

use super::{BOUND, Entry, NS, StoredProfile2};
use crate::ids::ConnectorId;
use crate::ocpp::messages::{
    ChargingProfile as LegacyProfile, ChargingSchedule as LegacySchedule,
    ChargingSchedulePeriod as LegacyPeriod,
};
use crate::ocpp::types::{
    ChargingProfileKindType, ChargingProfilePurposeType, ChargingRateUnitType, RecurrencyKindType,
};
use crate::ocpp::v2::messages::{
    ChargingProfile, ChargingProfileKind, ChargingProfilePurpose, ChargingRateUnit,
    ChargingSchedulePeriod, CompositeSchedule, GetCompositeScheduleRequest, RecurrencyKind,
};
use crate::station::charging_profiles::StoredProfile as LegacyStored;
use crate::station::metering::PowerModel;
use crate::station::smart_charging::{
    CompositeError, CompositeRequest, CompositeSchedule as LegacyComposite,
    MAX_COMPOSITE_DURATION_S, PowerRequest, change_instants, composite_schedule_full, limit_w_at,
    recurrence_period_ms, schedule_base, truncate_to_second,
};

pub(super) fn legacy_unit(unit: ChargingRateUnit) -> ChargingRateUnitType {
    match unit {
        ChargingRateUnit::W => ChargingRateUnitType::W,
        ChargingRateUnit::A => ChargingRateUnitType::A,
    }
}

fn wire_unit(unit: ChargingRateUnitType) -> ChargingRateUnit {
    match unit {
        ChargingRateUnitType::W => ChargingRateUnit::W,
        ChargingRateUnitType::A => ChargingRateUnit::A,
    }
}

/// The 1.6 form of a profile (see the module docs), or `None` for one the station cannot
/// evaluate.
pub(super) fn legacy_of(stored: &StoredProfile2, typed: &ChargingProfile) -> Option<LegacyStored> {
    let schedule = typed.charging_schedule.first()?;
    let (connector, purpose) = match (typed.charging_profile_purpose, stored.evse) {
        (ChargingProfilePurpose::ChargingStationMaxProfile, _)
        | (
            ChargingProfilePurpose::ChargingStationExternalConstraints
            | ChargingProfilePurpose::LocalGeneration,
            0,
        ) => (0, ChargingProfilePurposeType::ChargePointMaxProfile),
        (
            ChargingProfilePurpose::ChargingStationExternalConstraints
            | ChargingProfilePurpose::LocalGeneration
            | ChargingProfilePurpose::TxDefaultProfile
            | ChargingProfilePurpose::PriorityCharging,
            evse,
        ) => (evse, ChargingProfilePurposeType::TxDefaultProfile),
        (ChargingProfilePurpose::TxProfile, evse) => (evse, ChargingProfilePurposeType::TxProfile),
    };
    let mut start = schedule.start_schedule;
    let kind = match typed.charging_profile_kind {
        ChargingProfileKind::Absolute => ChargingProfileKindType::Absolute,
        ChargingProfileKind::Recurring => ChargingProfileKindType::Recurring,
        ChargingProfileKind::Relative => ChargingProfileKindType::Relative,
        ChargingProfileKind::Dynamic => {
            start = Some(typed.dyn_update_time?);
            ChargingProfileKindType::Absolute
        }
    };
    let periods = schedule
        .charging_schedule_period
        .iter()
        .map(|period| {
            Some(LegacyPeriod {
                start_period: period.start_period,
                limit: match period.limit {
                    Some(limit) => limit,
                    None => super::bidirectional::limit_without(period)?,
                },
                number_phases: period.number_phases,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(LegacyStored {
        connector_id: ConnectorId::new(connector),
        profile: LegacyProfile {
            charging_profile_id: typed.id,
            transaction_id: None,
            stack_level: typed.stack_level,
            charging_profile_purpose: purpose,
            charging_profile_kind: kind,
            recurrency_kind: typed.recurrency_kind.map(|kind| match kind {
                RecurrencyKind::Daily => RecurrencyKindType::Daily,
                RecurrencyKind::Weekly => RecurrencyKindType::Weekly,
            }),
            valid_from: typed.valid_from,
            valid_to: typed.valid_to.and_then(|to| to.checked_sub_signed(NS)),
            charging_schedule: LegacySchedule {
                duration: schedule.duration,
                start_schedule: start,
                charging_rate_unit: legacy_unit(schedule.charging_rate_unit),
                charging_schedule_period: periods,
                min_charging_rate: schedule.min_charging_rate,
            },
        },
        bound_tx: (purpose == ChargingProfilePurposeType::TxProfile).then_some(BOUND),
        installed_at: Some(stored.installed_at),
    })
}

// ---- evaluation ----------------------------------------------------------------------

/// The transaction on the EVSE an evaluation is for.
#[derive(Debug, Clone, Copy)]
pub(super) struct TxView<'a> {
    pub id: &'a str,
    pub started_at: DateTime<Utc>,
    pub relative_start: Option<DateTime<Utc>>,
    pub priority_charging: bool,
    /// The transaction negotiated bidirectional power transfer (OCPP 2.1, K01.FR.116).
    pub bidirectional: bool,
}

/// Evaluates installed profiles with the 1.6 math (see the module docs).
pub(super) struct Eval<'a> {
    pub entries: &'a [Entry],
    pub model: PowerModel,
    pub evse_count: u32,
}

/// The classes of profiles evaluated apart: the regular ones are capped by the external
/// constraints, and local generation is added on top (SC.01, K08.FR.04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Regular,
    External,
    LocalGeneration,
}

impl Class {
    pub(super) fn of(entry: &Entry) -> Self {
        if entry.is_external() {
            Self::External
        } else if entry.is_local_generation() {
            Self::LocalGeneration
        } else {
            Self::Regular
        }
    }
}

/// The 1.6 form of the profiles of each class for one EVSE and window.
struct Sets {
    regular: Vec<LegacyStored>,
    external: Vec<LegacyStored>,
    /// Local generation of the EVSE itself (a default profile of that EVSE in the 1.6 form)
    /// and of EVSE 0 (a max profile).
    local: Vec<LegacyStored>,
}

impl Sets {
    fn all(&self) -> impl Iterator<Item = &LegacyStored> {
        self.regular.iter().chain(&self.external).chain(&self.local)
    }
}

/// Whether a 1.6 max profile: the station cap.
fn is_cap(entry: &LegacyStored) -> bool {
    entry.profile.charging_profile_purpose == ChargingProfilePurposeType::ChargePointMaxProfile
}

/// The grid points of a composite at and right after a change at `instant`, in seconds
/// after `start` (as the 1.6 composite rounds them).
fn change_offsets(start: DateTime<Utc>, instant: DateTime<Utc>) -> [i64; 2] {
    let ms = (instant - start).num_milliseconds();
    [(ms + 999).div_euclid(1000), ms.div_euclid(1000) + 1]
}

fn min_f64(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

fn round_tenth(value: f64) -> f64 {
    if value < f64::MAX / 10.0 {
        (value * 10.0).round() / 10.0
    } else {
        // Keep limits that have no fractional precision representable on the wire.
        value.min(f64::MAX)
    }
}

impl Eval<'_> {
    /// Gaps in priority schedule coverage over the requested evaluation range (inclusive).
    fn non_priority_windows(
        priority: &[LegacyStored],
        (from, to): (DateTime<Utc>, DateTime<Utc>),
    ) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
        let mut windows = Vec::new();
        for entry in priority {
            let profile = &entry.profile;
            let base = schedule_base(profile, None, entry.installed_at, from);
            let from = from.max(base).max(profile.valid_from.unwrap_or(from));
            let to = to.min(profile.valid_to.unwrap_or(to));
            if from > to {
                continue;
            }
            // Validated schedules have a period starting at zero in every cycle.
            let recurrence = recurrence_period_ms(profile);
            let Some(duration) = profile
                .charging_schedule
                .duration
                .map(|seconds| i64::from(seconds) * 1000)
                .filter(|duration| recurrence.is_none_or(|cycle| *duration < cycle))
            else {
                windows.push((from, to));
                continue;
            };
            let mut start = recurrence.map_or(base, |cycle| {
                let elapsed = (from - base).num_milliseconds();
                base + TimeDelta::milliseconds(elapsed / cycle * cycle)
            });
            while start <= to {
                let end = start
                    .checked_add_signed(TimeDelta::milliseconds(duration) - NS)
                    .unwrap_or(to)
                    .min(to);
                if from <= end {
                    windows.push((from.max(start), end));
                }
                let Some(next) = recurrence
                    .and_then(|cycle| start.checked_add_signed(TimeDelta::milliseconds(cycle)))
                else {
                    break;
                };
                start = next;
            }
        }
        windows.sort_unstable();
        let mut gaps = Vec::new();
        let mut next = from;
        for (start, end) in windows {
            if next < start {
                gaps.push((next, start - NS));
            }
            let Some(after) = end.checked_add_signed(NS) else {
                return gaps;
            };
            next = next.max(after);
        }
        if next <= to {
            gaps.push((next, to));
        }
        gaps
    }

    /// The 1.6 form of the profiles of one class that can apply: the regular ones, the
    /// external constraints or the local generation. A `TxProfile` stays only when it belongs
    /// to the running transaction.
    pub(super) fn legacy(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        class: Class,
        window: (DateTime<Utc>, DateTime<Utc>),
    ) -> Vec<LegacyStored> {
        let external = class == Class::External;
        let priority = class == Class::Regular && tx.is_some_and(|tx| tx.priority_charging);
        let mut profiles = Vec::new();
        let mut priority_profiles = Vec::new();
        let mut transaction_profiles = Vec::new();
        for entry in self
            .entries
            .iter()
            .filter(|entry| Class::of(entry) == class)
        {
            let purpose = entry.purpose();
            if (purpose == ChargingProfilePurpose::PriorityCharging
                && !(priority && entry.priority_on(evse)))
                || (purpose == ChargingProfilePurpose::TxProfile
                    && tx.is_none_or(|tx| entry.stored.transaction_id.as_deref() != Some(tx.id)))
            {
                continue;
            }
            let mut legacy = entry.legacy.clone();
            if tx.is_some_and(|tx| !tx.bidirectional) {
                super::bidirectional::without_idle(&mut legacy, &entry.typed);
            }
            if entry.dynamic.is_some() {
                // Dynamic duration expires strictly after its endpoint. Use the inclusive
                // validity bound to express this in the legacy evaluator.
                legacy.profile.valid_to = entry.valid_until();
                legacy.profile.charging_schedule.duration = None;
            }
            if !external
                && legacy.profile.charging_profile_kind == ChargingProfileKindType::Relative
                && let Some(tx) = tx
            {
                // A bound relative schedule has no periods until its anchor is known.
                let Some(start) = tx.relative_start else {
                    continue;
                };
                legacy.profile.charging_schedule.start_schedule = Some(start);
                legacy.profile.charging_profile_kind = ChargingProfileKindType::Absolute;
            }
            if purpose == ChargingProfilePurpose::PriorityCharging {
                priority_profiles.push(legacy);
            } else if priority
                && matches!(
                    purpose,
                    ChargingProfilePurpose::TxDefaultProfile | ChargingProfilePurpose::TxProfile
                )
            {
                transaction_profiles.push(legacy);
            } else {
                profiles.push(legacy);
            }
        }
        let gaps = if transaction_profiles.is_empty() {
            Vec::new()
        } else {
            Self::non_priority_windows(&priority_profiles, window)
        };
        profiles.extend(priority_profiles);
        for mut legacy in transaction_profiles {
            // Preserve the original anchor when a gap overrides validFrom.
            legacy.profile.charging_schedule.start_schedule = Some(schedule_base(
                &legacy.profile,
                tx.map(|tx| tx.started_at),
                legacy.installed_at,
                window.0,
            ));
            for &(from, to) in &gaps {
                let from = from.max(legacy.profile.valid_from.unwrap_or(from));
                let to = to.min(legacy.profile.valid_to.unwrap_or(to));
                if from <= to {
                    let mut slice = legacy.clone();
                    slice.profile.valid_from = Some(from);
                    slice.profile.valid_to = Some(to);
                    profiles.push(slice);
                }
            }
        }
        profiles
    }

    fn power_request(&self, evse: u32, tx: Option<TxView<'_>>, charging: u32) -> PowerRequest {
        PowerRequest {
            connector: ConnectorId::new(evse),
            active_tx: tx.map(|_| BOUND),
            tx_started_at: tx.map(|tx| tx.started_at),
            model: self.model,
            charging_connectors: charging.max(1),
        }
    }

    /// The limit in watts at `at`; `None` when no profile applies. `charging` is the number
    /// of EVSEs that draw power: they share the limit of a max profile.
    pub(super) fn limit_w(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        charging: u32,
        at: DateTime<Utc>,
    ) -> Option<f64> {
        let request = self.power_request(evse, tx, charging);
        self.limit_in(&self.sets(evse, tx, (at, at)), &request, at)
    }

    fn sets(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        window: (DateTime<Utc>, DateTime<Utc>),
    ) -> Sets {
        let mut local = self.legacy(evse, tx, Class::LocalGeneration, window);
        local.retain(|entry| entry.connector_id.get() == evse || entry.connector_id.is_station());
        Sets {
            regular: self.legacy(evse, tx, Class::Regular, window),
            external: self.legacy(evse, tx, Class::External, window),
            local,
        }
    }

    /// The limit in watts at `at` from the profile sets: the lower of the regular profiles
    /// and the external constraints, plus the local generation in force (SC.01). Local
    /// generation of the EVSE adds to its limit; that of EVSE 0 raises the station cap (the
    /// max profile and the external constraints of EVSE 0, K04.FR.05) and so does nothing
    /// without one. What local generation adds never lifts the limit above the nominal power.
    fn limit_in(&self, sets: &Sets, request: &PowerRequest, at: DateTime<Utc>) -> Option<f64> {
        let base = min_f64(
            limit_w_at(&sets.regular, request, at),
            limit_w_at(&sets.external, request, at),
        );
        if sets.local.is_empty() {
            return base;
        }
        // Without a profile the nominal power applies, and local generation cannot exceed it.
        let base = base?;
        let (station, own): (Vec<LegacyStored>, Vec<LegacyStored>) = sets
            .local
            .iter()
            .cloned()
            .partition(|entry| entry.connector_id.is_station());
        let mut raised = base;
        if let Some(generation) = limit_w_at(&station, request, at) {
            let (caps, others): (Vec<LegacyStored>, Vec<LegacyStored>) =
                sets.regular.iter().cloned().partition(is_cap);
            let (external_caps, external_others): (Vec<LegacyStored>, Vec<LegacyStored>) =
                sets.external.iter().cloned().partition(is_cap);
            let cap = min_f64(
                limit_w_at(&caps, request, at),
                limit_w_at(&external_caps, request, at),
            );
            if let Some(cap) = cap {
                let rest = min_f64(
                    limit_w_at(&others, request, at),
                    limit_w_at(&external_others, request, at),
                );
                raised = min_f64(rest, Some(cap + generation.max(0.0))).unwrap_or(raised);
            }
        }
        if request.connector.get() != 0
            && let Some(generation) = limit_w_at(&own, request, at)
        {
            raised += generation.max(0.0);
        }
        Some(if raised > base {
            raised.min(self.model.nominal_w.max(base))
        } else {
            base
        })
    }

    /// The energy in Wh an EVSE draws in `[from, to]`: the integral of the power under the
    /// limit, over the stretches where the limit is constant.
    pub(super) fn energy_wh(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        charging: u32,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> f64 {
        self.energy_wh_with(evse, tx, charging, (from, to), |power, seconds| {
            power * seconds / 3600.0
        })
    }

    pub(super) fn energy_wh_with(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        charging: u32,
        (from, to): (DateTime<Utc>, DateTime<Utc>),
        mut integrate: impl FnMut(f64, f64) -> f64,
    ) -> f64 {
        if to <= from {
            return 0.0;
        }
        let request = self.power_request(evse, tx, charging);
        let sets = self.sets(evse, tx, (from, to));
        let mut cuts = vec![from, to];
        for entry in sets.all() {
            let base = schedule_base(
                &entry.profile,
                request.tx_started_at,
                entry.installed_at,
                from,
            );
            cuts.extend(change_instants(&entry.profile, base, from, to));
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts.windows(2)
            .map(|pair| {
                let span = pair[1] - pair[0];
                let middle = pair[0] + span / 2;
                let limit = self.limit_in(&sets, &request, middle);
                integrate(self.model.effective_w(limit), span.as_seconds_f64())
            })
            .sum()
    }

    /// The composite schedule of an EVSE. With no profile that applies, it is the station's
    /// nominal power (K08, TC_K_39).
    pub(super) fn composite(
        &self,
        evse: u32,
        duration_s: i32,
        unit: Option<ChargingRateUnitType>,
        now: DateTime<Utc>,
        tx: Option<TxView<'_>>,
    ) -> Result<LegacyComposite, CompositeError> {
        // A freshly applied 2.1 limit must appear in the first period, even when
        // its update or validity boundary falls within the current second.
        let start = if tx.is_some_and(|tx| tx.priority_charging)
            || self.entries.iter().any(|entry| {
                entry.dynamic.is_some() && (entry.stored.evse == evse || entry.stored.evse == 0)
            }) {
            now
        } else {
            truncate_to_second(now)
        };
        let request = |unit| CompositeRequest {
            connector: ConnectorId::new(evse),
            duration_s,
            unit,
            now,
            connector_count: self.evse_count,
            active_tx: tx.map(|_| BOUND),
            tx_started_at: tx.map(|tx| tx.started_at),
            model: self.model,
        };
        let end =
            start + TimeDelta::seconds(i64::from(duration_s.clamp(0, MAX_COMPOSITE_DURATION_S)));
        let Sets {
            mut regular,
            mut external,
            local,
        } = self.sets(evse, tx, (start, end));
        let selected_unit = unit.unwrap_or_else(|| {
            composite_schedule_full(&regular, &request(None), start)
                .or_else(|_| composite_schedule_full(&external, &request(None), start))
                .map_or(ChargingRateUnitType::W, |schedule| {
                    schedule.charging_schedule.charging_rate_unit
                })
        });
        // Compare power before converting or rounding the result for the wire.
        for entry in regular.iter_mut().chain(&mut external) {
            let schedule = &mut entry.profile.charging_schedule;
            if schedule.charging_rate_unit == ChargingRateUnitType::A {
                for period in &mut schedule.charging_schedule_period {
                    period.limit = self.model.amps_to_watts(period.limit, period.number_phases);
                }
                schedule.charging_rate_unit = ChargingRateUnitType::W;
            }
        }
        let watts = request(Some(ChargingRateUnitType::W));
        // Local generation of the EVSE adds to a limit, that of EVSE 0 only to a cap: without
        // them it changes nothing and the composite keeps its phases and minimum rate.
        let has_cap = regular.iter().chain(&external).any(is_cap);
        let local_ignored = (regular.is_empty() && external.is_empty())
            || local
                .iter()
                .all(|entry| entry.connector_id.is_station() && !has_cap);
        let mut composite = if local_ignored {
            match (
                composite_schedule_full(&regular, &watts, start),
                composite_schedule_full(&external, &watts, start),
            ) {
                (
                    Err(
                        error @ (CompositeError::UnknownConnector(_)
                        | CompositeError::NonPositiveDuration),
                    ),
                    _,
                ) => return Err(error),
                (Ok(first), Ok(second)) => merge_min(&first, &second),
                (Ok(only), Err(_)) | (Err(_), Ok(only)) => only,
                (Err(_), Err(_)) => {
                    return Ok(self.station_schedule(evse, duration_s, unit, start));
                }
            }
        } else {
            let sets = Sets {
                regular,
                external,
                local,
            };
            self.sampled_composite(evse, duration_s, start, &sets, tx)?
        };
        if selected_unit == ChargingRateUnitType::A {
            let schedule = &mut composite.charging_schedule;
            schedule.charging_rate_unit = selected_unit;
            for period in &mut schedule.charging_schedule_period {
                let watts_per_amp = self.model.amps_to_watts(1.0, period.number_phases);
                period.limit = round_tenth(period.limit / watts_per_amp);
            }
            schedule.charging_schedule_period.dedup_by(|a, b| {
                a.limit.to_bits() == b.limit.to_bits() && a.number_phases == b.number_phases
            });
        }
        Ok(composite)
    }

    /// The composite schedule in watts when local generation applies: the limit the meter
    /// uses ([`Self::limit_in`]), read at every whole second where a profile may change, and
    /// the nominal power where no profile applies. Its periods carry no `numberPhases` and the
    /// schedule no `minChargingRate`.
    fn sampled_composite(
        &self,
        evse: u32,
        duration_s: i32,
        start: DateTime<Utc>,
        sets: &Sets,
        tx: Option<TxView<'_>>,
    ) -> Result<LegacyComposite, CompositeError> {
        if evse > self.evse_count {
            return Err(CompositeError::UnknownConnector(ConnectorId::new(evse)));
        }
        if duration_s <= 0 {
            return Err(CompositeError::NonPositiveDuration);
        }
        let duration_s = duration_s.min(MAX_COMPOSITE_DURATION_S);
        let end = start + TimeDelta::seconds(i64::from(duration_s));
        // The composite shows a max profile unshared, as the 1.6 composite does.
        let request = self.power_request(evse, tx, 1);
        let mut offsets = vec![0_i64];
        for entry in sets.all() {
            let base = schedule_base(
                &entry.profile,
                request.tx_started_at,
                entry.installed_at,
                start,
            );
            for instant in change_instants(&entry.profile, base, start, end) {
                offsets.extend(change_offsets(start, instant));
            }
        }
        offsets.retain(|offset| (0..i64::from(duration_s)).contains(offset));
        offsets.sort_unstable();
        offsets.dedup();
        let mut periods: Vec<LegacyPeriod> = Vec::new();
        for offset in offsets {
            let at = start + TimeDelta::seconds(offset);
            let limit = self
                .limit_in(sets, &request, at)
                .unwrap_or(self.model.nominal_w);
            if periods
                .last()
                .is_some_and(|last| last.limit.to_bits() == limit.to_bits())
            {
                continue;
            }
            periods.push(LegacyPeriod {
                start_period: i32::try_from(offset).unwrap_or(i32::MAX),
                limit,
                number_phases: None,
            });
        }
        Ok(LegacyComposite {
            connector_id: ConnectorId::new(evse),
            schedule_start: start,
            charging_schedule: LegacySchedule {
                duration: Some(duration_s),
                start_schedule: Some(start),
                charging_rate_unit: ChargingRateUnitType::W,
                charging_schedule_period: periods,
                min_charging_rate: None,
            },
        })
    }

    /// A schedule of the station's nominal power for the whole window.
    fn station_schedule(
        &self,
        evse: u32,
        duration_s: i32,
        unit: Option<ChargingRateUnitType>,
        start: DateTime<Utc>,
    ) -> LegacyComposite {
        let unit = unit.unwrap_or(ChargingRateUnitType::W);
        let limit = match unit {
            ChargingRateUnitType::W => self.model.nominal_w,
            ChargingRateUnitType::A => round_tenth(self.model.watts_to_amps(self.model.nominal_w)),
        };
        LegacyComposite {
            connector_id: ConnectorId::new(evse),
            schedule_start: start,
            charging_schedule: LegacySchedule {
                duration: Some(duration_s.min(MAX_COMPOSITE_DURATION_S)),
                start_schedule: Some(start),
                charging_rate_unit: unit,
                charging_schedule_period: vec![LegacyPeriod {
                    start_period: 0,
                    limit,
                    number_phases: None,
                }],
                min_charging_rate: None,
            },
        }
    }
}

/// The period of `schedule` in force `offset` seconds after its start.
fn period_at(schedule: &LegacySchedule, offset: i32) -> Option<&LegacyPeriod> {
    let periods = &schedule.charging_schedule_period;
    let next = periods.partition_point(|period| period.start_period <= offset);
    next.checked_sub(1).and_then(|index| periods.get(index))
}

/// The lower of two composite schedules in watts over the same window.
fn merge_min(first: &LegacyComposite, second: &LegacyComposite) -> LegacyComposite {
    let (a, b) = (&first.charging_schedule, &second.charging_schedule);
    let duration = match (a.duration, b.duration) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (only, None) | (None, only) => only,
    };
    let mut starts: Vec<i32> = a
        .charging_schedule_period
        .iter()
        .chain(&b.charging_schedule_period)
        .map(|period| period.start_period)
        .filter(|start| duration.is_none_or(|duration| *start < duration))
        .collect();
    starts.sort_unstable();
    starts.dedup();
    let mut periods: Vec<LegacyPeriod> = Vec::new();
    for start in starts {
        let period = match (period_at(a, start), period_at(b, start)) {
            (Some(x), Some(y)) => {
                if x.limit <= y.limit {
                    x
                } else {
                    y
                }
            }
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => continue,
        };
        let (limit, number_phases) = (period.limit, period.number_phases);
        if periods.last().is_some_and(|last| {
            last.limit.to_bits() == limit.to_bits() && last.number_phases == number_phases
        }) {
            continue;
        }
        periods.push(LegacyPeriod {
            start_period: start,
            limit,
            number_phases,
        });
    }
    let min_charging_rate = match (a.min_charging_rate, b.min_charging_rate) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (only, None) | (None, only) => only,
    };
    LegacyComposite {
        connector_id: first.connector_id,
        schedule_start: first.schedule_start,
        charging_schedule: LegacySchedule {
            duration,
            start_schedule: first.charging_schedule.start_schedule,
            charging_rate_unit: first.charging_schedule.charging_rate_unit,
            charging_schedule_period: periods,
            min_charging_rate,
        },
    }
}

pub(super) fn wire_composite(
    composite: LegacyComposite,
    request: &GetCompositeScheduleRequest,
) -> CompositeSchedule {
    let schedule = composite.charging_schedule;
    CompositeSchedule {
        charging_schedule_period: schedule
            .charging_schedule_period
            .into_iter()
            .map(|period| ChargingSchedulePeriod {
                start_period: period.start_period,
                limit: Some(period.limit),
                number_phases: period.number_phases,
                phase_to_use: None,
                operation_mode: None,
                setpoint: None,
                discharge_limit: None,
                setpoint_reactive: None,
                custom_data: None,
            })
            .collect(),
        evse_id: request.evse_id,
        duration: schedule.duration.unwrap_or(request.duration),
        schedule_start: composite.schedule_start,
        charging_rate_unit: wire_unit(schedule.charging_rate_unit),
        custom_data: None,
    }
}
