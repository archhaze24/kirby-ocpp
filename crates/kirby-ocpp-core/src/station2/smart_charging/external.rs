//! Limits of the simulated external system (K11 to K13): `ChargingStationExternalConstraints`
//! profiles, `NotifyChargingLimit` and `ClearedChargingLimit`.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::admission::{Admit, Origin, install};
use super::{EXTERNAL_SOURCE, Entry, stamp};
use crate::error::StationError;
use crate::ocpp::SchemaRegistry;
use crate::ocpp::v2::messages::{
    ChargingLimit, ChargingProfileKind, ChargingProfilePurpose, ClearedChargingLimit,
    ClearedChargingLimitRequest, NotifyChargingLimit, NotifyChargingLimitRequest,
    TransactionEventKind, TriggerReason,
};
use crate::ocpp::v2::types::WireEnum;
use crate::station::LogLevel;
use crate::station::smart_charging::truncate_to_second;
use crate::station2::actor::Station2Actor;
use crate::station2::calls::call_failure;
use crate::station2::command::Outcome2;
use crate::station2::transactions::EventExtra;
use crate::station2::types::{Origin2, Reply2};

impl Station2Actor {
    /// `Command2::SetExternalLimit`: a limit of the external system for `evse` (0 is the
    /// whole station). `value` is a `ChargingScheduleType`, or a whole `ChargingProfileType`
    /// whose purpose is set to `ChargingStationExternalConstraints`. The limit is in force at
    /// once and the CSMS is told with `NotifyChargingLimit`; the command completes with the
    /// answer.
    pub(in crate::station2) fn cmd_set_external_limit(
        &mut self,
        evse: u32,
        value: &Value,
        reply: Reply2,
    ) {
        let now = self.clock.now_utc();
        let before = self.active_charging_limits(now);
        match self.install_external_limit(evse, value, now) {
            Ok(schedules) => {
                let request = NotifyChargingLimitRequest {
                    charging_schedule: self.smart_notify_with_schedules().then_some(schedules),
                    evse_id: (evse > 0).then(|| i32::try_from(evse).unwrap_or(i32::MAX)),
                    charging_limit: ChargingLimit {
                        charging_limit_source: EXTERNAL_SOURCE.to_owned(),
                        is_grid_critical: None,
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
                self.report_charging_rate_changes(before, now);
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// Builds, checks and installs the external profile; returns its schedules.
    fn install_external_limit(
        &mut self,
        evse: u32,
        value: &Value,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, StationError> {
        if !self.smart_charging_enabled() || !self.smart_external_signals() {
            return Err(StationError::InvalidState {
                connector: None,
                reason: "external limits are off (SmartChargingCtrlr.Enabled or \
                         ExternalControlSignalsEnabled is false)"
                    .to_owned(),
            });
        }
        self.sc_prune(now);
        let raw = self.external_profile(value, now)?;
        // What is stored is reported and notified as it is: it must be a valid profile.
        let schemas = SchemaRegistry::for_protocol(self.protocol()).map_err(|error| {
            StationError::InvalidState {
                connector: None,
                reason: error.to_string(),
            }
        })?;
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
        let schedules = raw
            .get("chargingSchedule")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.log(
            LogLevel::Info,
            format!("external limit {} set on EVSE {evse}", entry.id()),
        );
        self.settle_meters();
        install(&mut self.charging.entries, entry);
        self.mark_dirty();
        Ok(schedules)
    }

    /// The `ChargingProfileType` of an external limit given as a schedule or as a profile.
    fn external_profile(&self, value: &Value, now: DateTime<Utc>) -> Result<Value, StationError> {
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
        object.insert(
            "chargingProfilePurpose".to_owned(),
            json!(ChargingProfilePurpose::ChargingStationExternalConstraints.as_str()),
        );
        if let serde_json::map::Entry::Vacant(id) = object.entry("id") {
            let entries = &self.charging.entries;
            let pending = &self.charging.pending;
            let used = |id| {
                entries.iter().any(|entry| entry.id() == id)
                    || pending.values().any(|start| start.entry.id() == id)
            };
            let lowest = entries
                .iter()
                .filter(|entry| entry.is_external())
                .map(Entry::id)
                .min()
                .unwrap_or(0)
                .min(0);
            let next = (i32::MIN..lowest)
                .rev()
                .chain((lowest..0).rev())
                .find(|id| !used(*id))
                .ok_or_else(|| {
                    StationError::InvalidArgument("no external profile id is available".to_owned())
                })?;
            id.insert(json!(next));
        }
        object.entry("stackLevel").or_insert_with(|| json!(0));
        object
            .entry("chargingProfileKind")
            .or_insert_with(|| json!(ChargingProfileKind::Absolute.as_str()));
        let relative = object.get("chargingProfileKind").and_then(Value::as_str)
            == Some(ChargingProfileKind::Relative.as_str());
        if let Some(schedules) = object
            .get_mut("chargingSchedule")
            .and_then(Value::as_array_mut)
        {
            for schedule in schedules {
                if let Some(schedule) = schedule.as_object_mut() {
                    schedule.entry("id").or_insert_with(|| json!(1));
                    if !relative {
                        schedule
                            .entry("startSchedule")
                            .or_insert_with(|| json!(stamp(truncate_to_second(now))));
                    }
                }
            }
        }
        Ok(profile)
    }

    /// `Command2::ClearExternalLimit`: the external limits of `evse` end; the CSMS is told
    /// with `ClearedChargingLimit`.
    pub(in crate::station2) fn cmd_clear_external_limit(&mut self, evse: u32, reply: Reply2) {
        let now = self.clock.now_utc();
        let before = self.active_charging_limits(now);
        self.settle_meters();
        let profiles = self.charging.entries.len();
        self.charging
            .entries
            .retain(|entry| !(entry.is_external() && entry.stored.evse == evse));
        if self.charging.entries.len() == profiles {
            let _ = reply.send(Err(StationError::InvalidState {
                connector: None,
                reason: format!("no external limit on EVSE {evse}"),
            }));
            return;
        }
        self.mark_dirty();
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
