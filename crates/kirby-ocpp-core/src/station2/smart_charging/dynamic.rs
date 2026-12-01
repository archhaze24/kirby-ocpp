//! Dynamic charging profiles (K28): schedule updates from the CSMS and the pulls of the
//! station.

use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::admission::{Rejection, reject};
use super::{Entry, MAX_PROFILES, NS};
use crate::ocpp::Protocol;
use crate::ocpp::action::Action;
use crate::ocpp::v2::messages::{
    ChargingProfilePurpose, ChargingProfileStatus, PullDynamicScheduleUpdate,
    PullDynamicScheduleUpdateRequest, PullDynamicScheduleUpdateResponse,
};
use crate::platform::time;
use crate::station::LogLevel;
use crate::station2::actor::{Station2Actor, TimerKey2};
use crate::station2::types::Origin2;
use crate::station2::v2x;

/// The fields of a `ChargingScheduleUpdateType` the station applies (K28.FR.06; Q04, Q07).
const UPDATABLE: [&str; 4] = ["limit", "dischargeLimit", "setpoint", "setpointReactive"];

/// The values of an update: finite numbers, `limit` not negative, `dischargeLimit` not
/// positive.
fn check_update_values(fields: &serde_json::Map<String, Value>) -> Result<(), Rejection> {
    for key in UPDATABLE {
        let Some(value) = fields.get(key) else {
            continue;
        };
        let Some(value) = value.as_f64().filter(|value| value.is_finite()) else {
            return Err(reject(
                "InvalidValue",
                format!("{key} must be a finite number"),
            ));
        };
        if (key == "limit" && value < 0.0) || (key == "dischargeLimit" && value > 0.0) {
            return Err(reject(
                "InvalidValue",
                if key == "limit" {
                    "limit must be finite and non-negative"
                } else {
                    "dischargeLimit must be at most 0"
                },
            ));
        }
    }
    Ok(())
}

impl Station2Actor {
    pub(super) fn dynamic_update(
        &mut self,
        id: i32,
        update: Option<&Value>,
    ) -> Result<(), Rejection> {
        let index = self
            .charging
            .entries
            .iter()
            .position(|entry| entry.id() == id && !entry.by_external_system())
            .ok_or_else(|| reject("NotFound", "no CSMS profile with that id"))?;
        self.apply_dynamic_update(index, update)
    }

    /// Applies a schedule update to the Dynamic profile at `index` of the entries and sets its
    /// `dynUpdateTime` (K28.FR.06, K29.FR.05/06). `update` holds `limit` and, on OCPP 2.1,
    /// `dischargeLimit`, `setpoint` and `setpointReactive` (Q04, Q05, Q07), or nothing for an
    /// update that only renews the profile.
    pub(super) fn apply_dynamic_update(
        &mut self,
        index: usize,
        update: Option<&Value>,
    ) -> Result<(), Rejection> {
        let entry = self
            .charging
            .entries
            .get(index)
            .ok_or_else(|| reject("NotFound", "no profile with that id"))?;
        if entry.dynamic.is_none() {
            return Err(reject("InvalidProfile", "the profile is not Dynamic"));
        }
        let mut stored = entry.stored.clone();
        if let Some(update) = update {
            let fields = update
                .as_object()
                .ok_or_else(|| reject("UnsupportedParam", "scheduleUpdate must be an object"))?;
            if fields.keys().any(|key| {
                !matches!(key.as_str(), "customData") && !UPDATABLE.contains(&key.as_str())
            }) {
                return Err(reject(
                    "UnsupportedParam",
                    "only limit, dischargeLimit, setpoint and setpointReactive can be updated",
                ));
            }
            check_update_values(fields)?;
            let period = stored
                .profile
                .pointer_mut("/chargingSchedule/0/chargingSchedulePeriod/0")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| reject("InvalidProfile", "the Dynamic profile has no period"))?;
            for key in UPDATABLE {
                if let Some(value) = fields.get(key) {
                    period.insert(key.to_owned(), value.clone());
                }
            }
            // OCPP 2.1 V2X (Q04, Q07): the updated period obeys the rules of its mode (V2X.05).
            v2x::check_period(&Value::Object(period.clone()))
                .map_err(|(reason, info)| reject(reason, info))?;
        }
        let now = json!(self.clock.now_utc());
        stored
            .profile
            .as_object_mut()
            .ok_or_else(|| reject("InvalidProfile", "the Dynamic profile is not an object"))?
            .insert("dynUpdateTime".to_owned(), now);
        self.settle_meters();
        let entry = Entry::new(stored).map_err(|reason| reject("InvalidProfile", reason))?;
        self.charging.entries[index] = entry;
        self.mark_dirty();
        Ok(())
    }

    fn can_pull_dynamic(&self) -> bool {
        self.link.conn.is_some()
            && self
                .may_send(PullDynamicScheduleUpdate::NAME, Origin2::Station)
                .is_ok()
            && self.charging.dynamic_pulls.len() < usize::try_from(MAX_PROFILES).unwrap_or_default()
    }

    fn pull_delay(&self, entry: &Entry, now: DateTime<Utc>) -> Option<Duration> {
        let dynamic = entry.dynamic.as_ref()?;
        // The external system pushes its updates (K29); only CSMS profiles are pulled.
        if entry.by_external_system()
            || entry.expired(now)
            || self.charging.dynamic_pulls.contains(&entry.id())
        {
            return None;
        }
        if let Some(retry_at) = dynamic.retry_at {
            return Some(retry_at.saturating_duration_since(time::now()));
        }
        let due = entry
            .typed
            .dyn_update_time?
            .checked_add_signed(entry.pull_interval()?)?;
        Some((due - now).to_std().unwrap_or_default())
    }

    pub(in crate::station2) fn arm_dynamic_profiles(&mut self) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        let now = self.clock.now_utc();
        for entry in &mut self.charging.entries {
            if entry.expired(now)
                && let Some(dynamic) = &mut entry.dynamic
                && Arc::weak_count(&dynamic.revision) > 0
            {
                dynamic.revision = Arc::default();
            }
        }
        let pull = self.can_pull_dynamic();
        let next = self
            .sc_eval()
            .entries
            .iter()
            .flat_map(|entry| {
                let timed = entry.dynamic.is_some()
                    || entry.purpose() == ChargingProfilePurpose::PriorityCharging;
                let boundaries = [
                    entry.typed.valid_from,
                    entry.typed.valid_to,
                    entry.typed.dyn_update_time,
                    entry
                        .dynamic_end()
                        .and_then(|end| end.checked_add_signed(NS)),
                ];
                boundaries
                    .into_iter()
                    .flatten()
                    .filter(move |at| timed && *at > now)
                    .filter_map(move |at| (at - now).to_std().ok())
                    .chain(pull.then(|| self.pull_delay(entry, now)).flatten())
            })
            .min();
        if let Some(delay) = next {
            self.timers.set(TimerKey2::DynamicProfiles, delay);
        } else {
            self.timers.cancel(&TimerKey2::DynamicProfiles);
        }
    }

    pub(in crate::station2) fn on_dynamic_profiles_timer(&mut self) {
        if self.smart_charging_enabled() && self.can_pull_dynamic() {
            let now = self.clock.now_utc();
            let available = usize::try_from(MAX_PROFILES).unwrap_or_default()
                - self.charging.dynamic_pulls.len();
            let due: Vec<_> = self
                .charging
                .entries
                .iter()
                .filter_map(|entry| {
                    self.pull_delay(entry, now).filter(Duration::is_zero)?;
                    Some((
                        entry.id(),
                        Arc::downgrade(&entry.dynamic.as_ref()?.revision),
                    ))
                })
                .take(available)
                .collect();
            for (id, revision) in due {
                self.charging.dynamic_pulls.insert(id);
                let request = PullDynamicScheduleUpdateRequest {
                    charging_profile_id: id,
                    custom_data: None,
                };
                self.call_guarded::<PullDynamicScheduleUpdate>(
                    Origin2::Station,
                    &request,
                    Some(revision.clone()),
                    move |actor, result| {
                        actor.charging.dynamic_pulls.remove(&id);
                        let response = result
                            .ok()
                            .filter(|reply| reply.status == ChargingProfileStatus::Accepted);
                        actor.complete_dynamic_pull(id, &revision, response.as_ref());
                        actor.arm_dynamic_profiles();
                    },
                );
            }
        }
        self.arm_dynamic_profiles();
    }

    fn complete_dynamic_pull(
        &mut self,
        id: i32,
        revision: &Weak<()>,
        accepted: Option<&PullDynamicScheduleUpdateResponse>,
    ) {
        let now = self.clock.now_utc();
        let Some(index) = self.charging.entries.iter().position(|entry| {
            entry.id() == id
                && !entry.expired(now)
                && entry.dynamic.as_ref().is_some_and(|dynamic| {
                    std::ptr::eq(Arc::as_ptr(&dynamic.revision), revision.as_ptr())
                })
        }) else {
            return;
        };
        let retry_at = self.charging.entries[index]
            .pull_interval()
            .and_then(|interval| time::now().checked_add(interval.to_std().ok()?));
        if let Some(response) = accepted {
            match self.dynamic_update(id, response.schedule_update.as_ref()) {
                Ok(()) => return,
                Err(error) => self.log(
                    LogLevel::Warn,
                    format!("PullDynamicScheduleUpdate {id}: {}", error.info),
                ),
            }
        }
        if let Some(dynamic) = self.charging.entries[index].dynamic.as_mut() {
            dynamic.retry_at = retry_at;
        }
    }
}
