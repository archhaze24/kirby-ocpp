//! `ReportChargingProfiles`: the reports that answer `GetChargingProfiles`, grouped and
//! sent one after the other.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use super::Entry;
use crate::ocpp::v2::messages::{
    GetChargingProfilesRequest, ReportChargingProfiles, ReportChargingProfilesRequest,
};
use crate::station::LogLevel;
use crate::station2::actor::{Station2Actor, TimerKey2};
use crate::station2::types::Origin2;

impl Station2Actor {
    /// Sends the next queued `ReportChargingProfiles`.
    pub(in crate::station2) fn on_profile_report_timer(&mut self) {
        if self.charging.report_in_flight {
            return;
        }
        let Some(request) = self.charging.reports.pop_front() else {
            return;
        };
        // The report is done once its last part is queued: the CSMS may ask for the next
        // report as soon as it answers, before this actor sees that answer.
        let last = self.charging.reports.is_empty();
        self.charging.report_in_flight = !last;
        self.call::<ReportChargingProfiles>(Origin2::Triggered, &request, move |actor, result| {
            if last {
                if let Err(error) = result {
                    actor.log(
                        LogLevel::Warn,
                        format!("ReportChargingProfiles failed, the report is incomplete: {error}"),
                    );
                }
                return;
            }
            actor.charging.report_in_flight = false;
            match result {
                Ok(_) => {
                    if !actor.charging.reports.is_empty() {
                        actor.timers.set(TimerKey2::ProfileReport, Duration::ZERO);
                    }
                }
                Err(error) => {
                    actor.charging.reports.clear();
                    actor.log(
                        LogLevel::Warn,
                        format!("ReportChargingProfiles failed, the report is abandoned: {error}"),
                    );
                }
            }
        });
    }
}

/// The `ReportChargingProfiles` messages that answer `request`: the profiles that match all
/// of its criteria, grouped by EVSE and limit source in that order, `tbc` on all but the last.
pub(super) fn report_requests(
    entries: &[Entry],
    request: &GetChargingProfilesRequest,
) -> Vec<ReportChargingProfilesRequest> {
    let criterion = &request.charging_profile;
    let mut groups: BTreeMap<(u32, String), Vec<Value>> = BTreeMap::new();
    for entry in entries {
        let matches = request
            .evse_id
            .is_none_or(|evse| u32::try_from(evse).ok() == Some(entry.stored.evse))
            && criterion
                .charging_profile_purpose
                .is_none_or(|purpose| entry.purpose() == purpose)
            && criterion
                .stack_level
                .is_none_or(|stack| entry.typed.stack_level == stack)
            && criterion
                .charging_profile_id
                .as_ref()
                .is_none_or(|ids| ids.contains(&entry.id()))
            && criterion
                .charging_limit_source
                .as_ref()
                .is_none_or(|sources| sources.contains(&entry.stored.source));
        if matches {
            groups
                .entry((entry.stored.evse, entry.stored.source.clone()))
                .or_default()
                .push(entry.stored.profile.clone());
        }
    }
    let total = groups.len();
    groups
        .into_iter()
        .enumerate()
        .map(
            |(index, ((evse, source), profiles))| ReportChargingProfilesRequest {
                request_id: request.request_id,
                charging_limit_source: source,
                charging_profile: profiles,
                tbc: (index + 1 < total).then_some(true),
                evse_id: i32::try_from(evse).unwrap_or(i32::MAX),
                custom_data: None,
            },
        )
        .collect()
}
