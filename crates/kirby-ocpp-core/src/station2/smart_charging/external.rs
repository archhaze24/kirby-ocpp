//! Limits of the simulated external system: `ChargingStationExternalConstraints` profiles
//! (K11 to K13), its `LocalGeneration` profiles (K27), Dynamic profiles whose limit it updates
//! (K29), `NotifyChargingLimit` and `ClearedChargingLimit`.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::admission::{Admit, Origin, install};
use super::{EXTERNAL_SOURCE, Entry, stamp};
use crate::error::StationError;
use crate::ocpp::v2::messages::{
    ChargingLimit, ChargingProfileKind, ChargingProfilePurpose, ChargingRateUnit,
    ClearedChargingLimit, ClearedChargingLimitRequest, NotifyChargingLimit,
    NotifyChargingLimitRequest, TransactionEventKind, TriggerReason,
};
use crate::ocpp::v2::types::WireEnum;
use crate::ocpp::{Protocol, SchemaRegistry};
use crate::station::LogLevel;
use crate::station::smart_charging::truncate_to_second;
use crate::station2::actor::Station2Actor;
use crate::station2::calls::call_failure;
use crate::station2::command::Outcome2;
use crate::station2::transactions::EventExtra;
use crate::station2::types::{Origin2, Reply2};

/// `operationMode` of a period whose limit the external system sets.
const EXTERNAL_LIMITS: &str = "ExternalLimits";
/// `operationMode` of a period whose setpoint the external system sets (OCPP 2.1 V2X, Q05).
const EXTERNAL_SETPOINT: &str = "ExternalSetpoint";

/// What `Command2::UpdateExternalLimit` asks for.
#[derive(Debug, Clone, Copy)]
pub(in crate::station2) struct ExternalUpdate {
    pub evse: u32,
    pub profile_id: Option<i32>,
    pub limit: Option<f64>,
    pub unit: Option<ChargingRateUnit>,
    pub local_generation: bool,
    /// OCPP 2.1 V2X (Q05): the setpoint of a profile with `operationMode` `ExternalSetpoint`.
    pub setpoint: Option<f64>,
}

/// The `NotifyChargingLimit` an update calls for.
struct Notice {
    /// The EVSE of the updated profile.
    evse: u32,
    local_generation: bool,
    schedules: Vec<Value>,
}

/// A Dynamic `TxProfile` or `TxDefaultProfile` of the CSMS whose limit the external system
/// sets (`operationMode` `ExternalLimits`, K29.FR.03, or, on OCPP 2.1 V2X, its setpoint,
/// `ExternalSetpoint`, Q05).
fn takes_external_limits(entry: &Entry) -> bool {
    !entry.by_external_system()
        && entry.dynamic.is_some()
        && matches!(
            entry.purpose(),
            ChargingProfilePurpose::TxProfile | ChargingProfilePurpose::TxDefaultProfile
        )
        && matches!(
            dynamic_mode(entry),
            Some(EXTERNAL_LIMITS | EXTERNAL_SETPOINT)
        )
}

/// The `operationMode` of the single period of a Dynamic profile.
fn dynamic_mode(entry: &Entry) -> Option<&str> {
    entry
        .typed
        .charging_schedule
        .first()
        .and_then(|schedule| schedule.charging_schedule_period.first())
        .and_then(|period| period.operation_mode.as_deref())
}

/// The `chargingSchedule` values of a profile as stored.
fn schedules_of(entry: &Entry) -> impl Iterator<Item = Value> + '_ {
    entry
        .stored
        .profile
        .get("chargingSchedule")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
}

/// The `chargingRateUnit` of the schedule of a profile.
fn unit_of(entry: &Entry) -> Option<ChargingRateUnit> {
    entry
        .typed
        .charging_schedule
        .first()
        .map(|schedule| schedule.charging_rate_unit)
}

/// The limit of the single period of a Dynamic profile.
fn dynamic_limit(entry: &Entry) -> Option<f64> {
    entry
        .typed
        .charging_schedule
        .first()?
        .charging_schedule_period
        .first()?
        .limit
}

/// The schedule update of an external update: its `limit` and `setpoint`, `None` for a renewal.
fn update_body(update: ExternalUpdate) -> Option<Value> {
    let mut fields = serde_json::Map::new();
    if let Some(limit) = update.limit {
        fields.insert("limit".to_owned(), json!(limit));
    }
    if let Some(setpoint) = update.setpoint {
        fields.insert("setpoint".to_owned(), json!(setpoint));
    }
    (!fields.is_empty()).then_some(Value::Object(fields))
}

fn invalid_state(reason: impl Into<String>) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: reason.into(),
    }
}

impl Station2Actor {
    /// `Command2::SetExternalLimit`: a limit of the external system for `evse` (0 is the
    /// whole station). `value` is a `ChargingScheduleType`, or a whole `ChargingProfileType`
    /// whose purpose is set to `ChargingStationExternalConstraints` (or `LocalGeneration`).
    /// The limit is in force at once and the CSMS is told with `NotifyChargingLimit`; the
    /// command completes with the answer.
    pub(in crate::station2) fn cmd_set_external_limit(
        &mut self,
        evse: u32,
        value: &Value,
        local_generation: bool,
        reply: Reply2,
    ) {
        let now = self.clock.now_utc();
        let before = self.active_charging_limits(now);
        match self.install_external_limit(evse, value, local_generation, now) {
            Ok(schedules) => {
                self.notify_external_limit(evse, local_generation, schedules, reply);
                self.report_charging_rate_changes(before, now);
                self.arm_dynamic_profiles();
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// Sends `NotifyChargingLimit` for a limit of the external system and completes `reply`
    /// with the answer. Local generation and constraints are never notified together
    /// (K27.FR.05); `isLocalGeneration` exists in OCPP 2.1 only.
    fn notify_external_limit(
        &mut self,
        evse: u32,
        local_generation: bool,
        schedules: Vec<Value>,
        reply: Reply2,
    ) {
        let request = NotifyChargingLimitRequest {
            charging_schedule: self.smart_notify_with_schedules().then_some(schedules),
            evse_id: (evse > 0).then(|| i32::try_from(evse).unwrap_or(i32::MAX)),
            charging_limit: ChargingLimit {
                charging_limit_source: EXTERNAL_SOURCE.to_owned(),
                is_grid_critical: None,
                is_local_generation: (local_generation && self.protocol() == Protocol::V21)
                    .then_some(true),
                custom_data: None,
            },
            custom_data: None,
        };
        self.call::<NotifyChargingLimit>(Origin2::Station, &request, move |_, result| {
            let answer = result
                .map(|response| Outcome2::Response {
                    payload: serde_json::to_value(&response).unwrap_or(Value::Null),
                })
                .map_err(call_failure);
            let _ = reply.send(answer);
        });
    }

    /// Checks that the external system may set limits now.
    fn check_external_signals(&self, local_generation: bool) -> Result<(), StationError> {
        if !self.smart_charging_enabled() || !self.smart_external_signals() {
            return Err(invalid_state(
                "external limits are off (SmartChargingCtrlr.Enabled or \
                 ExternalControlSignalsEnabled is false)",
            ));
        }
        if local_generation && self.protocol() != Protocol::V21 {
            return Err(StationError::InvalidArgument(
                "local generation requires OCPP 2.1".to_owned(),
            ));
        }
        Ok(())
    }

    /// Builds, checks and installs the external profile; returns its schedules.
    fn install_external_limit(
        &mut self,
        evse: u32,
        value: &Value,
        local_generation: bool,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, StationError> {
        self.check_external_signals(local_generation)?;
        if !local_generation && self.smart_external_profile_disallowed() {
            return Err(invalid_state(
                "SmartChargingCtrlr.ExternalConstraintsProfileDisallowed is true: the external \
                 system may not create a ChargingStationExternalConstraints profile",
            ));
        }
        self.sc_prune(now);
        let purpose = if local_generation {
            ChargingProfilePurpose::LocalGeneration
        } else {
            ChargingProfilePurpose::ChargingStationExternalConstraints
        };
        let raw = self.external_profile(value, purpose, now)?;
        // What is stored is reported and notified as it is: it must be a valid profile.
        let schemas = SchemaRegistry::for_protocol(self.protocol())
            .map_err(|error| invalid_state(error.to_string()))?;
        schemas
            .validate_request(
                "SetChargingProfile",
                &json!({"evseId": evse, "chargingProfile": raw}),
            )
            .map_err(|error| {
                StationError::InvalidArgument(format!(
                    "the external limit is not a valid charging profile: {error}"
                ))
            })?;
        let limits = self.sc_limits();
        let ctx = Admit {
            origin: Origin::External,
            limits: &limits,
            active_tx: None,
        };
        let entry = self
            .charging
            .admit(
                i32::try_from(evse).unwrap_or(i32::MAX),
                &raw,
                &ctx,
                now,
                EXTERNAL_SOURCE,
            )
            .map_err(|rejection| {
                StationError::InvalidArgument(format!(
                    "the external limit is refused: {} ({})",
                    rejection.reason, rejection.info
                ))
            })?;
        let id = entry.id();
        let what = if local_generation {
            "local generation"
        } else {
            "external limit"
        };
        self.log(
            LogLevel::Info,
            format!("{what} {} set on EVSE {evse}", entry.id()),
        );
        self.settle_meters();
        install(&mut self.charging.entries, entry);
        self.mark_dirty();
        Ok(self.notified_schedules(id, evse, local_generation))
    }

    /// The schedules a `NotifyChargingLimit` for the external system's profile `id` on
    /// `evse` carries: those of every profile of the external system of the same kind on the
    /// EVSE, `id` first. Local generation and constraints each go together (K27.FR.05).
    fn notified_schedules(&self, id: i32, evse: u32, local_generation: bool) -> Vec<Value> {
        let same_kind = |entry: &&Entry| {
            entry.by_external_system()
                && entry.stored.evse == evse
                && entry.is_local_generation() == local_generation
        };
        let entries = &self.charging.entries;
        let changed = entries.iter().filter(same_kind).filter(|e| e.id() == id);
        let others = entries.iter().filter(same_kind).filter(|e| e.id() != id);
        changed.chain(others).flat_map(schedules_of).collect()
    }

    /// The `ChargingProfileType` of an external limit given as a schedule or as a profile.
    fn external_profile(
        &self,
        value: &Value,
        purpose: ChargingProfilePurpose,
        now: DateTime<Utc>,
    ) -> Result<Value, StationError> {
        let mut profile = if value.get("chargingSchedule").is_some() {
            value.clone()
        } else if value.get("chargingSchedulePeriod").is_some() {
            json!({"chargingSchedule": [value]})
        } else {
            return Err(StationError::InvalidArgument(
                "an external limit is a chargingSchedule or a charging profile".to_owned(),
            ));
        };
        let Some(object) = profile.as_object_mut() else {
            return Err(StationError::InvalidArgument(
                "the profile must be a JSON object".to_owned(),
            ));
        };
        object.insert("chargingProfilePurpose".to_owned(), json!(purpose.as_str()));
        if let serde_json::map::Entry::Vacant(id) = object.entry("id") {
            id.insert(json!(self.next_external_id(purpose)?));
        }
        object.entry("stackLevel").or_insert_with(|| json!(0));
        object
            .entry("chargingProfileKind")
            .or_insert_with(|| json!(ChargingProfileKind::Absolute.as_str()));
        // Relative and Dynamic schedules have no start of their own.
        let anchored = !matches!(
            object.get("chargingProfileKind").and_then(Value::as_str),
            Some(kind) if kind == ChargingProfileKind::Relative.as_str()
                || kind == ChargingProfileKind::Dynamic.as_str()
        );
        if let Some(schedules) = object
            .get_mut("chargingSchedule")
            .and_then(Value::as_array_mut)
        {
            for schedule in schedules {
                if let Some(schedule) = schedule.as_object_mut() {
                    schedule.entry("id").or_insert_with(|| json!(1));
                    if anchored {
                        schedule
                            .entry("startSchedule")
                            .or_insert_with(|| json!(stamp(truncate_to_second(now))));
                    }
                }
            }
        }
        Ok(profile)
    }

    /// A negative ID in range that no installed or pending profile uses (K11.FR.06).
    fn next_external_id(&self, purpose: ChargingProfilePurpose) -> Result<i32, StationError> {
        let end = if purpose == ChargingProfilePurpose::ChargingStationExternalConstraints {
            self.smart_max_external_id().unwrap_or(-1).min(-1) + 1
        } else {
            0
        };
        let entries = &self.charging.entries;
        let pending = &self.charging.pending;
        let used = |id| {
            entries.iter().any(|entry| entry.id() == id)
                || pending.values().any(|start| start.entry.id() == id)
        };
        let lowest = entries
            .iter()
            .filter(|entry| entry.by_external_system())
            .map(Entry::id)
            .min()
            .unwrap_or(end)
            .min(end);
        (i32::MIN..lowest)
            .rev()
            .chain((lowest..end).rev())
            .find(|id| !used(*id))
            .ok_or_else(|| {
                StationError::InvalidArgument("no external profile id is available".to_owned())
            })
    }

    /// `Command2::UpdateExternalLimit` (OCPP 2.1, K29): the external system sends a new limit
    /// (or renews the old one when `limit` is absent). The target is the Dynamic profile
    /// `profile_id`, else a Dynamic CSMS profile of the EVSE with `operationMode`
    /// `ExternalLimits` (K29.FR.03), else the Dynamic profile of the external system on the
    /// EVSE. Without one, a limit becomes a new Dynamic profile of the external system
    /// (K29.FR.04) unless `ExternalConstraintsProfileDisallowed` forbids it. The update sets
    /// `dynUpdateTime` (K29.FR.05/06) and makes a lapsed profile count again (K29.FR.08).
    pub(in crate::station2) fn cmd_update_external_limit(
        &mut self,
        update: ExternalUpdate,
        reply: Reply2,
    ) {
        let now = self.clock.now_utc();
        let before = self.active_charging_limits(now);
        match self.update_external_limit(update, now) {
            Ok(Some(Notice {
                evse,
                local_generation,
                schedules,
            })) => {
                self.notify_external_limit(evse, local_generation, schedules, reply);
            }
            Ok(None) => {
                let _ = reply.send(Ok(Outcome2::Done));
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
        self.report_charging_rate_changes(before, now);
        self.arm_dynamic_profiles();
    }

    /// OCPP 2.1 V2X (Q05): a setpoint of the external system is a finite number (negative
    /// discharges) for a Dynamic profile with `operationMode` `ExternalSetpoint`.
    fn check_external_setpoint(
        &self,
        update: ExternalUpdate,
        target: Option<usize>,
    ) -> Result<(), StationError> {
        let Some(setpoint) = update.setpoint else {
            return Ok(());
        };
        if !setpoint.is_finite() {
            return Err(StationError::InvalidArgument(
                "the setpoint must be a finite number".to_owned(),
            ));
        }
        let mode = target
            .and_then(|index| self.charging.entries.get(index))
            .and_then(dynamic_mode);
        if mode != Some(EXTERNAL_SETPOINT) {
            return Err(invalid_state(format!(
                "no Dynamic profile on EVSE {} takes a setpoint (operationMode ExternalSetpoint)",
                update.evse
            )));
        }
        Ok(())
    }

    /// Applies an update; returns what to notify when the limit changed by more than
    /// `LimitChangeSignificance` or came back into force.
    fn update_external_limit(
        &mut self,
        update: ExternalUpdate,
        now: DateTime<Utc>,
    ) -> Result<Option<Notice>, StationError> {
        if self.protocol() != Protocol::V21 {
            return Err(StationError::InvalidArgument(
                "dynamic external limits require OCPP 2.1".to_owned(),
            ));
        }
        self.check_external_signals(update.local_generation)?;
        if let Some(limit) = update.limit
            && !(limit.is_finite() && limit >= 0.0)
        {
            return Err(StationError::InvalidArgument(
                "the limit must be finite and not negative".to_owned(),
            ));
        }
        self.sc_prune(now);
        let target = self.external_update_target(update)?;
        self.check_external_setpoint(update, target)?;
        let Some(index) = target else {
            let Some(limit) = update.limit else {
                return Err(invalid_state(format!(
                    "no Dynamic profile on EVSE {} takes limits of the external system",
                    update.evse
                )));
            };
            let unit = update.unit.unwrap_or(ChargingRateUnit::W);
            let profile = json!({
                "stackLevel": 0,
                "chargingProfileKind": ChargingProfileKind::Dynamic.as_str(),
                "chargingSchedule": [{
                    "id": 1,
                    "chargingRateUnit": unit.as_str(),
                    "chargingSchedulePeriod": [{
                        "startPeriod": 0,
                        "limit": limit,
                        "operationMode": EXTERNAL_LIMITS,
                    }],
                }],
            });
            let schedules =
                self.install_external_limit(update.evse, &profile, update.local_generation, now)?;
            return Ok(Some(Notice {
                evse: update.evse,
                local_generation: update.local_generation,
                schedules,
            }));
        };
        let entry = &self.charging.entries[index];
        // A bare number is in the unit of the profile; another unit is not converted.
        if let (Some(wanted), Some(unit)) = (update.unit, unit_of(entry))
            && wanted != unit
        {
            return Err(StationError::InvalidArgument(format!(
                "profile {} is in {}, not {}",
                entry.id(),
                unit.as_str(),
                wanted.as_str()
            )));
        }
        let previous = dynamic_limit(entry);
        let lapsed = entry.dynamic_end().is_some_and(|end| end < now);
        let body = update_body(update);
        self.apply_dynamic_update(index, body.as_ref())
            .map_err(|rejection| {
                StationError::InvalidArgument(format!(
                    "the update is refused: {} ({})",
                    rejection.reason, rejection.info
                ))
            })?;
        let id = self.charging.entries[index].id();
        let evse = self.charging.entries[index].stored.evse;
        self.log(
            LogLevel::Info,
            format!("external system updated Dynamic profile {id} on EVSE {evse}"),
        );
        let entry = &self.charging.entries[index];
        let significance = self.smart_limit_change_significance();
        let changed = match (previous, update.limit) {
            (Some(previous), Some(limit)) => {
                (limit - previous).abs() * 100.0 > previous * significance
            }
            _ => false,
        };
        if !(lapsed || changed) {
            return Ok(None);
        }
        let local_generation = entry.is_local_generation();
        // A profile of the CSMS goes alone: it is not one of the external system's.
        let schedules = if entry.by_external_system() {
            self.notified_schedules(id, evse, local_generation)
        } else {
            schedules_of(entry).collect()
        };
        Ok(Some(Notice {
            evse,
            local_generation,
            schedules,
        }))
    }

    /// The index of the profile an update is for, `None` when there is none to update.
    fn external_update_target(
        &self,
        update: ExternalUpdate,
    ) -> Result<Option<usize>, StationError> {
        let entries = &self.charging.entries;
        let on_evse = |entry: &Entry| entry.stored.evse == update.evse;
        // A profile of the CSMS on EVSE 0 applies to every EVSE.
        let station_wide = |entry: &Entry| entry.stored.evse == 0 && takes_external_limits(entry);
        if let Some(id) = update.profile_id {
            let index = entries
                .iter()
                .position(|entry| {
                    entry.id() == id
                        && entry.dynamic.is_some()
                        && ((on_evse(entry)
                            && (entry.by_external_system() || takes_external_limits(entry)))
                            || (!update.local_generation && station_wide(entry)))
                })
                .ok_or_else(|| {
                    invalid_state(format!(
                        "profile {id} on EVSE {} is not a Dynamic profile the external system \
                         updates",
                        update.evse
                    ))
                })?;
            return Ok(Some(index));
        }
        let highest = |wanted: &dyn Fn(&Entry) -> bool| {
            entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| wanted(entry))
                .max_by_key(|(_, entry)| {
                    (
                        entry.purpose() == ChargingProfilePurpose::TxProfile,
                        entry.typed.stack_level,
                    )
                })
                .map(|(index, _)| index)
        };
        let own = |entry: &Entry| on_evse(entry) && entry.by_external_system();
        if update.local_generation {
            return Ok(highest(&|entry| {
                own(entry) && entry.dynamic.is_some() && entry.is_local_generation()
            }));
        }
        // The EVSE's own profiles of the CSMS, then those of EVSE 0, then its own.
        let target = highest(&|entry| on_evse(entry) && takes_external_limits(entry))
            .or_else(|| highest(&station_wide))
            .or_else(|| {
                highest(&|entry| own(entry) && entry.dynamic.is_some() && entry.is_external())
            });
        Ok(target)
    }

    /// `Command2::ClearExternalLimit`: the limits of the external system on `evse` end, its
    /// local generation included; the CSMS is told with `ClearedChargingLimit`.
    pub(in crate::station2) fn cmd_clear_external_limit(&mut self, evse: u32, reply: Reply2) {
        let now = self.clock.now_utc();
        let before = self.active_charging_limits(now);
        self.settle_meters();
        let profiles = self.charging.entries.len();
        self.charging
            .entries
            .retain(|entry| !(entry.by_external_system() && entry.stored.evse == evse));
        if self.charging.entries.len() == profiles {
            let _ = reply.send(Err(invalid_state(format!(
                "no external limit on EVSE {evse}"
            ))));
            return;
        }
        self.mark_dirty();
        self.arm_dynamic_profiles();
        self.log(
            LogLevel::Info,
            format!("external limit on EVSE {evse} cleared"),
        );
        let request = ClearedChargingLimitRequest {
            charging_limit_source: EXTERNAL_SOURCE.to_owned(),
            evse_id: (evse > 0).then(|| i32::try_from(evse).unwrap_or(i32::MAX)),
            custom_data: None,
        };
        self.call::<ClearedChargingLimit>(Origin2::Station, &request, move |_, result| {
            let answer = result
                .map(|response| Outcome2::Response {
                    payload: serde_json::to_value(&response).unwrap_or(Value::Null),
                })
                .map_err(call_failure);
            let _ = reply.send(answer);
        });
        self.report_charging_rate_changes(before, now);
    }

    fn active_charging_limits(&self, at: DateTime<Utc>) -> Vec<(u32, f64)> {
        self.active_tx_evses()
            .into_iter()
            .map(|evse| (evse, self.sc_effective_limit_w(evse, at)))
            .collect()
    }

    fn report_charging_rate_changes(&mut self, before: Vec<(u32, f64)>, at: DateTime<Utc>) {
        let significance = self.smart_limit_change_significance();
        for (evse, previous) in before {
            let change = (self.sc_effective_limit_w(evse, at) - previous).abs();
            if change * 100.0 > previous * significance {
                self.tx_event(
                    evse,
                    TransactionEventKind::Updated,
                    TriggerReason::ChargingRateChanged,
                    EventExtra::default(),
                );
            }
        }
    }
}
