//! OCPP 2.1 V2X on top of the profile evaluation (the rules are in `station2::v2x`).
//!
//! The 1.6 adapter keeps computing the charging limit; this module reads the leading period
//! next to it, as the adapter ranks profiles (a `TxProfile` of the transaction before the
//! default profiles, then the stack level, then a profile of the EVSE before one of EVSE 0),
//! and derives the signed power command, the energy imported and exported, the instants where
//! the operation mode may change and the composite schedule with its V2X fields (K08.FR.04,
//! K08.FR.08).
//!
//! A period without `limit` (a setpoint mode) enters the adapter with [`NO_LIMIT`], so only
//! the other profiles cap its charging; an `Idle` period enters with 0 W. Neither value
//! reaches the wire or the meter: the meter caps every limit at the nominal power and the
//! composite of a window with V2X profiles is built here.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use super::Entry;
use super::eval::{Class, Eval, TxView};
use crate::ocpp::Protocol;
use crate::ocpp::types::ChargingProfilePurposeType;
use crate::ocpp::v2::messages::{
    ChargingProfile, ChargingRateUnit, ChargingSchedulePeriod, CompositeSchedule,
    CompositeScheduleStatus, GetCompositeScheduleRequest, GetCompositeScheduleResponse,
};
use crate::station::charging_profiles::StoredProfile as LegacyStored;
use crate::station::metering::EvCharge;
use crate::station::smart_charging::{
    MAX_COMPOSITE_DURATION_S, MAX_COMPOSITE_PERIODS, change_instants, period_at, schedule_base,
    truncate_to_second,
};
use crate::station2::actor::Station2Actor;
use crate::station2::v2x::{self, Lead, OperationMode};

/// The limit in the adapter of a period whose mode sets none.
pub(super) const NO_LIMIT: f64 = 1.0e12;
/// Limits at or above this come from [`NO_LIMIT`] (in watts or amperes).
const NO_LIMIT_SEEN: f64 = 1.0e11;
/// How far ahead the next change of the operation mode is looked for.
const HORIZON: TimeDelta = TimeDelta::days(1);

/// The adapter limit of a period without `limit`: 0 W in `Idle`, [`NO_LIMIT`] in a mode that
/// sets none, `None` (not evaluable) in a mode that needs one.
pub(super) fn limit_without(period: &ChargingSchedulePeriod) -> Option<f64> {
    match OperationMode::of(period.operation_mode.as_deref())? {
        OperationMode::Idle => Some(0.0),
        mode if !mode.needs_limit() => Some(NO_LIMIT),
        _ => None,
    }
}

/// For a transaction without bidirectional power transfer (K01.FR.116): its `Idle` periods
/// limit nothing in the adapter, as the transaction charges as `ChargingOnly` there
/// ([`Eval::v2x_lead`]). The legacy periods are those of the first schedule, in order.
pub(super) fn without_idle(legacy: &mut LegacyStored, typed: &ChargingProfile) {
    let Some(schedule) = typed.charging_schedule.first() else {
        return;
    };
    for (legacy, period) in legacy
        .profile
        .charging_schedule
        .charging_schedule_period
        .iter_mut()
        .zip(&schedule.charging_schedule_period)
    {
        if period.limit.is_none()
            && OperationMode::of(period.operation_mode.as_deref()) == Some(OperationMode::Idle)
        {
            legacy.limit = NO_LIMIT;
        }
    }
}

/// Energy of a span in Wh.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(in crate::station2) struct Flow {
    pub import_wh: f64,
    pub export_wh: f64,
}

/// A period in force, ranked as `resolve_at` of the 1.6 math ranks it.
struct Pick<'a> {
    legacy: &'a LegacyStored,
    start: i32,
    rank: (i32, bool),
}

fn keep<'a>(best: Option<Pick<'a>>, candidate: Pick<'a>) -> Pick<'a> {
    match best {
        Some(best) if best.rank >= candidate.rank => best,
        _ => candidate,
    }
}

/// The leading period of a set (the `TxProfile` of the transaction, else the best default
/// profile) and its cap (the best max profile of EVSE 0) at `at`.
fn picks(
    set: &[LegacyStored],
    evse: u32,
    tx_started_at: Option<DateTime<Utc>>,
    at: DateTime<Utc>,
) -> (Option<Pick<'_>>, Option<Pick<'_>>) {
    let (mut tx_best, mut default_best, mut cap_best) = (None, None, None);
    for legacy in set {
        let connector = legacy.connector_id;
        let own = connector.get() == evse;
        if !own && !connector.is_station() {
            continue;
        }
        let profile = &legacy.profile;
        let base = schedule_base(profile, tx_started_at, legacy.installed_at, at);
        let Some(period) = period_at(profile, at, base) else {
            continue;
        };
        let pick = Pick {
            legacy,
            start: period.start_period,
            rank: (profile.stack_level, own),
        };
        match profile.charging_profile_purpose {
            ChargingProfilePurposeType::TxProfile => {
                if own && tx_started_at.is_some() && legacy.bound_tx.is_some() {
                    tx_best = Some(keep(tx_best, pick));
                }
            }
            ChargingProfilePurposeType::TxDefaultProfile => {
                default_best = Some(keep(default_best, pick));
            }
            ChargingProfilePurposeType::ChargePointMaxProfile => {
                if connector.is_station() {
                    cap_best = Some(keep(cap_best, pick));
                }
            }
        }
    }
    (tx_best.or(default_best), cap_best)
}

fn round_tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn same_values(a: &ChargingSchedulePeriod, b: &ChargingSchedulePeriod) -> bool {
    let bits = |value: Option<f64>| value.map(f64::to_bits);
    bits(a.limit) == bits(b.limit)
        && bits(a.setpoint) == bits(b.setpoint)
        && bits(a.discharge_limit) == bits(b.discharge_limit)
        && a.operation_mode == b.operation_mode
}

impl Eval<'_> {
    /// Whether a profile with V2X content may apply to `evse`: with `signed`, one that can make
    /// the power differ from charging under a limit ([`v2x::takes_signed_power`]); otherwise
    /// any mode but `ChargingOnly` too ([`v2x::is_v2x_profile`]).
    pub(super) fn v2x_touches(&self, evse: u32, signed: bool) -> bool {
        self.entries.iter().any(|entry| {
            let raw = &entry.stored.profile;
            (entry.stored.evse == evse || entry.stored.evse == 0)
                && Class::of(entry) != Class::LocalGeneration
                && if signed {
                    v2x::takes_signed_power(raw)
                } else {
                    v2x::is_v2x_profile(raw)
                }
        })
    }

    /// The typed period of a pick.
    fn typed_period(
        &self,
        class: Class,
        pick: &Pick<'_>,
    ) -> Option<(&Entry, &ChargingSchedulePeriod)> {
        let id = pick.legacy.profile.charging_profile_id;
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id() == id && Class::of(entry) == class)?;
        let period = entry
            .typed
            .charging_schedule
            .first()?
            .charging_schedule_period
            .iter()
            .find(|period| period.start_period == pick.start)?;
        Some((entry, period))
    }

    fn watts(&self, entry: &Entry, period: &ChargingSchedulePeriod, value: f64) -> f64 {
        let unit = entry
            .typed
            .charging_schedule
            .first()
            .map(|schedule| schedule.charging_rate_unit);
        if unit == Some(ChargingRateUnit::A) {
            self.model.amps_to_watts(value, period.number_phases)
        } else {
            value
        }
    }

    /// The leading period at `at`: its mode and setpoint, with the discharge limits of the
    /// leading and max profiles and of the external constraints merged.
    pub(super) fn v2x_lead(&self, evse: u32, tx: Option<TxView<'_>>, at: DateTime<Utc>) -> Lead {
        let started = tx.map(|tx| tx.started_at);
        let mut lead = Lead::CHARGING_ONLY;
        for class in [Class::Regular, Class::External] {
            let set = self.legacy(evse, tx, class, (at, at));
            let (leading, cap) = picks(&set, evse, started, at);
            for (index, pick) in [leading, cap].into_iter().enumerate() {
                let Some((entry, period)) = pick.and_then(|pick| self.typed_period(class, &pick))
                else {
                    continue;
                };
                if let Some(limit) = period.discharge_limit {
                    let watts = self.watts(entry, period, limit);
                    lead.discharge_limit_w = Some(
                        lead.discharge_limit_w
                            .map_or(watts, |merged: f64| merged.max(watts)),
                    );
                }
                if class == Class::Regular && index == 0 {
                    lead.mode = OperationMode::of(period.operation_mode.as_deref())
                        .unwrap_or(OperationMode::ChargingOnly);
                    lead.setpoint_w = period
                        .setpoint
                        .map(|setpoint| self.watts(entry, period, setpoint));
                }
            }
        }
        // K01.FR.116: a bidirectional mode (of a default profile admitted before the
        // transaction) is not for a transaction without bidirectional power transfer: it
        // charges as ChargingOnly.
        if lead.mode.bidirectional() && tx.is_some_and(|tx| !tx.bidirectional) {
            lead.mode = OperationMode::ChargingOnly;
            lead.setpoint_w = None;
        }
        lead
    }

    /// The instants in `[from, to]` where a profile for `evse` may change, with both ends.
    fn cuts(
        &self,
        evse: u32,
        tx: Option<TxView<'_>>,
        (from, to): (DateTime<Utc>, DateTime<Utc>),
    ) -> Vec<DateTime<Utc>> {
        let started = tx.map(|tx| tx.started_at);
        let mut cuts = vec![from, to];
        for class in [Class::Regular, Class::External, Class::LocalGeneration] {
            for legacy in self.legacy(evse, tx, class, (from, to)) {
                let base = schedule_base(&legacy.profile, started, legacy.installed_at, from);
                cuts.extend(change_instants(&legacy.profile, base, from, to));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    /// The charging limit for the composite: the nominal power where no profile limits.
    fn composite_limit_w(&self, evse: u32, tx: Option<TxView<'_>>, at: DateTime<Utc>) -> f64 {
        let nominal = self.model.nominal_w;
        self.limit_w(evse, tx, 1, at).map_or(nominal, |limit| {
            if limit >= NO_LIMIT_SEEN {
                nominal
            } else {
                limit
            }
        })
    }

    /// The composite schedule of a window with V2X profiles, sampled at every whole second
    /// where a profile may change: the limit, the operation mode, the setpoint capped by the
    /// limits (K08.FR.08) and the merged discharge limit, which the nominal power caps.
    pub(super) fn v2x_composite(
        &self,
        evse: u32,
        duration_s: i32,
        unit: Option<ChargingRateUnit>,
        start: DateTime<Utc>,
        tx: Option<TxView<'_>>,
    ) -> CompositeSchedule {
        let duration = duration_s.clamp(1, MAX_COMPOSITE_DURATION_S);
        let end = start + TimeDelta::seconds(i64::from(duration));
        let mut offsets = vec![0_i64];
        for instant in self.cuts(evse, tx, (start, end)) {
            let ms = (instant - start).num_milliseconds();
            offsets.extend([(ms + 999).div_euclid(1000), ms.div_euclid(1000) + 1]);
        }
        offsets.retain(|offset| (0..i64::from(duration)).contains(offset));
        offsets.sort_unstable();
        offsets.dedup();
        let unit = unit.unwrap_or(ChargingRateUnit::W);
        let per_amp = self.model.amps_to_watts(1.0, None);
        let scale = |watts: f64| match unit {
            ChargingRateUnit::W => watts,
            ChargingRateUnit::A => round_tenth(watts / per_amp),
        };
        let nominal = self.model.nominal_w;
        let mut periods: Vec<ChargingSchedulePeriod> = Vec::new();
        for offset in offsets {
            let at = start + TimeDelta::seconds(offset);
            let limit = self.composite_limit_w(evse, tx, at);
            let lead = self.v2x_lead(evse, tx, at);
            let discharge = lead
                .discharge_limit_w
                .map_or(nominal, f64::abs)
                .min(nominal);
            let setpoint =
                v2x::command_w(lead, limit, discharge).filter(|_| lead.mode.takes_setpoint());
            let period = ChargingSchedulePeriod {
                start_period: i32::try_from(offset).unwrap_or(i32::MAX),
                limit: Some(scale(limit)),
                number_phases: None,
                phase_to_use: None,
                operation_mode: Some(lead.mode.as_str().to_owned()),
                setpoint: setpoint.map(scale).map(|value| value + 0.0),
                discharge_limit: lead.discharge_limit_w.map(|_| {
                    if discharge > 0.0 {
                        -scale(discharge)
                    } else {
                        0.0
                    }
                }),
                setpoint_reactive: None,
                custom_data: None,
            };
            if periods
                .last()
                .is_some_and(|last| same_values(last, &period))
            {
                continue;
            }
            periods.push(period);
        }
        CompositeSchedule {
            charging_schedule_period: periods,
            evse_id: i32::try_from(evse).unwrap_or(i32::MAX),
            duration,
            schedule_start: start,
            charging_rate_unit: unit,
            custom_data: None,
        }
    }
}

impl Station2Actor {
    /// The evaluation, when a profile that can make the power differ from charging under a
    /// limit may apply to `evse` (OCPP 2.1; see [`Eval::v2x_touches`]).
    fn sc_v2x_eval(&self, evse: u32) -> Option<Eval<'_>> {
        let eval = self.sc_eval();
        (self.protocol() == Protocol::V21 && eval.v2x_touches(evse, true)).then_some(eval)
    }

    /// The evaluation, when a profile with any V2X mode may apply to `evse` (OCPP 2.1).
    fn sc_mode_eval(&self, evse: u32) -> Option<Eval<'_>> {
        let eval = self.sc_eval();
        (self.protocol() == Protocol::V21 && eval.v2x_touches(evse, false)).then_some(eval)
    }

    /// The leading period of `evse` at `at` (`ChargingOnly` without V2X profiles).
    pub(in crate::station2) fn sc_v2x_lead(&self, evse: u32, at: DateTime<Utc>) -> Lead {
        self.sc_mode_eval(evse).map_or(Lead::CHARGING_ONLY, |eval| {
            eval.v2x_lead(evse, self.sc_tx_view(evse), at)
        })
    }

    /// The power command of `evse` at `at` in watts (negative discharges), `None` when the EV
    /// charges as without V2X. The discharge cap is 0 unless the transaction may discharge.
    pub(in crate::station2) fn sc_command_w(&self, evse: u32, at: DateTime<Utc>) -> Option<f64> {
        let eval = self.sc_v2x_eval(evse)?;
        let tx = self.sc_tx_view(evse);
        let lead = eval.v2x_lead(evse, tx, at);
        let cap = eval
            .model
            .effective_w(eval.limit_w(evse, tx, self.charging_evse_count(), at));
        let discharge =
            v2x::discharge_cap_w(lead, eval.model.nominal_w, self.v2x_discharge_max_w(evse));
        v2x::command_w(lead, cap, discharge)
    }

    /// The energy `evse` imports and exports in `elapsed` from `from`. Without V2X it is the
    /// import of [`Self::sc_energy_wh`]; with V2X each stretch between profile changes follows
    /// its command, the EV accepting what it can below its target SoC and giving back what it
    /// has above its minimum SoC.
    pub(in crate::station2) fn sc_energy_flow(
        &self,
        evse: u32,
        from: DateTime<Utc>,
        elapsed: Duration,
    ) -> Flow {
        let Some(eval) = self.sc_v2x_eval(evse) else {
            return Flow {
                import_wh: self.sc_energy_wh(evse, from, elapsed),
                export_wh: 0.0,
            };
        };
        let to = chrono::Duration::from_std(elapsed)
            .ok()
            .and_then(|elapsed| from.checked_add_signed(elapsed))
            .unwrap_or(from);
        if to <= from {
            return Flow::default();
        }
        let tx = self.sc_tx_view(evse);
        let charging = self.charging_evse_count();
        let nominal = eval.model.nominal_w;
        let discharge_max = self.v2x_discharge_max_w(evse);
        let mut ev = self.v2x_ev_state(evse);
        let mut flow = Flow::default();
        for pair in eval.cuts(evse, tx, (from, to)).windows(2) {
            let span = pair[1] - pair[0];
            let seconds = span.as_seconds_f64();
            let middle = pair[0] + span / 2;
            let cap = eval
                .model
                .effective_w(eval.limit_w(evse, tx, charging, middle));
            let lead = eval.v2x_lead(evse, tx, middle);
            let discharge = v2x::discharge_cap_w(lead, nominal, discharge_max);
            let power = v2x::command_w(lead, cap, discharge).unwrap_or(cap);
            if power > 0.0 {
                let wh = match ev.as_mut() {
                    Some(ev) => {
                        let wh =
                            EvCharge::new(ev.config, nominal, ev.net_wh).energy_wh(power, seconds);
                        ev.net_wh += wh;
                        wh
                    }
                    None => power * seconds / 3600.0,
                };
                flow.import_wh += wh;
            } else if power < 0.0
                && let Some(ev) = ev.as_mut()
            {
                let wh = v2x::discharge_wh(-power, seconds, ev.net_wh - ev.min_net_wh);
                ev.net_wh -= wh;
                flow.export_wh += wh;
            }
        }
        flow
    }

    /// The next instant after `now` where a profile of `evse` may change (within a day).
    pub(in crate::station2) fn sc_next_change(
        &self,
        evse: u32,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let eval = self.sc_mode_eval(evse)?;
        let horizon = now.checked_add_signed(HORIZON)?;
        eval.cuts(evse, self.sc_tx_view(evse), (now, horizon))
            .into_iter()
            .find(|at| *at > now && *at < horizon)
    }

    /// The composite schedule of `evse` when V2X profiles apply to it; `None` otherwise.
    pub(super) fn sc_v2x_composite(
        &self,
        evse: u32,
        duration_s: i32,
        unit: Option<ChargingRateUnit>,
        start: Option<DateTime<Utc>>,
    ) -> Option<CompositeSchedule> {
        let eval = self.sc_v2x_eval(evse)?;
        let tx = self.sc_tx_view(evse);
        let start = start.unwrap_or_else(|| {
            let now = self.clock.now_utc();
            // As the composite of the limits does.
            if eval.entries.iter().any(|entry| {
                entry.dynamic.is_some() && (entry.stored.evse == evse || entry.stored.evse == 0)
            }) || tx.is_some_and(|tx| tx.priority_charging)
            {
                now
            } else {
                truncate_to_second(now)
            }
        });
        Some(eval.v2x_composite(evse, duration_s, unit, start, tx))
    }

    /// The `GetCompositeSchedule` answer when V2X profiles apply to `evse`: the schedule, or
    /// `UnsupportedRequest` when it has more periods than an answer may carry.
    pub(super) fn sc_v2x_composite_answer(
        &self,
        evse: u32,
        request: &GetCompositeScheduleRequest,
    ) -> Option<GetCompositeScheduleResponse> {
        let schedule =
            self.sc_v2x_composite(evse, request.duration, request.charging_rate_unit, None)?;
        Some(
            if schedule.charging_schedule_period.len() > MAX_COMPOSITE_PERIODS {
                GetCompositeScheduleResponse {
                    status: CompositeScheduleStatus::Rejected,
                    status_info: Some(super::status_info(
                        "UnsupportedRequest",
                        "the composite schedule has too many periods",
                    )),
                    schedule: None,
                    custom_data: None,
                }
            } else {
                GetCompositeScheduleResponse {
                    status: CompositeScheduleStatus::Accepted,
                    status_info: None,
                    schedule: Some(schedule),
                    custom_data: None,
                }
            },
        )
    }
}
