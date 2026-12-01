//! OCPP 2.1 limits of the external system: Dynamic profiles it updates (K29), local
//! generation (K27) and the scenario steps `external_limit`, `update_external_limit` and
//! `clear_external_limit`.
//!
//! Each test owns its mock CSMS, station and clock; waits are bounded by `STEP` and nothing
//! sleeps for a fixed time. Time moves with the station's manual clock.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::ChargingRateUnit;
use kirby_ocpp_core::scenario::{CancelToken, RunStatus, Scenario, run_scenario};
use kirby_ocpp_core::{
    Clock, Command2, ManualClock, Outcome2, Station2, Station2Handle, StationConfig, StationError,
};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_priority::{expect_offered, start_tx};
use super::station2_support::{STEP, wait_booted};
use super::station2_transactions::call;

struct Rig {
    csms: MockCsms,
    station: Station2Handle,
    join: JoinHandle<()>,
    clock: ManualClock,
}

async fn csms_for(protocol: Protocol) -> MockCsms {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require(protocol.token().to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .expect("mock CSMS starts");
    csms.respond("BootNotification", |_| {
        Reply::Result(json!({
            "status": "Accepted",
            "currentTime": Utc::now().to_rfc3339(),
            "interval": 3600,
        }))
    });
    csms.respond("Authorize", |_| {
        Reply::Result(json!({"idTokenInfo": {"status": "Accepted"}}))
    });
    for action in [
        "StatusNotification",
        "ReportChargingProfiles",
        "NotifyChargingLimit",
        "ClearedChargingLimit",
        "TransactionEvent",
        "MeterValues",
        "NotifyEvent",
    ] {
        csms.respond(action, |_| Reply::Result(json!({})));
    }
    csms
}

fn station_config(csms: &MockCsms, protocol: Protocol, dir: Option<&Path>) -> StationConfig {
    let config = StationConfig::new(csms.url())
        .with_connectors(2)
        .with_call_timeout_ms(2_000)
        .with_heartbeat_interval_secs(3600);
    let mut config = match dir {
        Some(dir) => config.with_state_dir(dir),
        None => config.without_persistence(),
    };
    config.ws_ping_interval_secs = 0;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = protocol;
    config
}

async fn boot_on(
    csms: &MockCsms,
    protocol: Protocol,
    dir: Option<&Path>,
    clock: &ManualClock,
) -> (Station2Handle, JoinHandle<()>) {
    let (station, join) =
        Station2::spawn(station_config(csms, protocol, dir), Arc::new(clock.clone()));
    station.connect().await.expect("connect");
    wait_booted(&station).await;
    (station, join)
}

impl Rig {
    async fn new(protocol: Protocol) -> Self {
        let csms = csms_for(protocol).await;
        let clock = ManualClock::new(Utc::now());
        let (station, join) = boot_on(&csms, protocol, None, &clock).await;
        Self {
            csms,
            station,
            join,
            clock,
        }
    }

    async fn call(&self, action: &str, payload: Value) -> Value {
        call(&self.csms, action, payload).await
    }

    /// The first limit of the composite schedule of `evse` in watts.
    async fn limit(&self, evse: i64) -> f64 {
        let reply = self
            .call(
                "GetCompositeSchedule",
                json!({"duration": 60, "evseId": evse, "chargingRateUnit": "W"}),
            )
            .await;
        reply["schedule"]["chargingSchedulePeriod"][0]["limit"]
            .as_f64()
            .unwrap_or_else(|| panic!("no limit in {reply}"))
    }

    async fn set_profile(&self, evse: i64, profile: &Value) -> Value {
        self.call(
            "SetChargingProfile",
            json!({"evseId": evse, "chargingProfile": profile}),
        )
        .await
    }

    async fn accepted(&self, evse: i64, profile: &Value) {
        let reply = self.set_profile(evse, profile).await;
        assert_eq!(reply["status"], "Accepted", "{reply}");
    }

    /// The `NotifyChargingLimit` CALLs received after `mark`, at least `count` of them.
    async fn notices(&self, mark: usize, count: usize) -> Vec<Value> {
        self.csms
            .wait_for_call_count_after(mark, "NotifyChargingLimit", count, |_| true, STEP)
            .await
            .expect("NotifyChargingLimit")
    }

    /// The `NotifyChargingLimit` CALLs received since `mark`, as they are now.
    fn notices_now(&self, mark: usize) -> usize {
        self.csms
            .calls_since(mark)
            .iter()
            .filter(|call| call.action == "NotifyChargingLimit")
            .count()
    }

    /// The profiles `GetChargingProfiles` reports for `criterion`, from every report part.
    async fn reported(&self, request_id: i64, criterion: Value) -> Vec<(Value, Value)> {
        let mark = self.csms.mark();
        let reply = self
            .call(
                "GetChargingProfiles",
                json!({"requestId": request_id, "chargingProfile": criterion}),
            )
            .await;
        if reply["status"] != "Accepted" {
            return Vec::new();
        }
        let mut profiles = Vec::new();
        let mut parts = 0;
        loop {
            parts += 1;
            let sent = self
                .csms
                .wait_for_call_count_after(
                    mark,
                    "ReportChargingProfiles",
                    parts,
                    |payload| payload["requestId"] == request_id,
                    STEP,
                )
                .await
                .expect("a report");
            let last = sent.last().cloned().unwrap_or_default();
            for profile in last["chargingProfile"].as_array().into_iter().flatten() {
                profiles.push((last["chargingLimitSource"].clone(), profile.clone()));
            }
            if last.get("tbc") != Some(&json!(true)) {
                return profiles;
            }
        }
    }

    async fn variable(&self, name: &str, instance: Option<&str>) -> Value {
        let mut variable = json!({"name": name});
        if let Some(instance) = instance {
            variable["instance"] = json!(instance);
        }
        let reply = self
            .call(
                "GetVariables",
                json!({"getVariableData": [{
                    "component": {"name": "SmartChargingCtrlr"},
                    "variable": variable,
                }]}),
            )
            .await;
        reply["getVariableResult"][0].clone()
    }

    async fn stop(self) {
        self.station.shutdown().await.expect("shutdown");
        timeout(STEP, self.join)
            .await
            .expect("stops")
            .expect("joins");
        self.csms.shutdown().await;
    }
}

fn absolute(clock: &ManualClock, id: i64, stack: i64, purpose: &str, limit: f64) -> Value {
    json!({
        "id": id,
        "stackLevel": stack,
        "chargingProfilePurpose": purpose,
        "chargingProfileKind": "Absolute",
        "chargingSchedule": [{
            "id": 1,
            "startSchedule": clock.now_utc() - Duration::seconds(10),
            "chargingRateUnit": "W",
            "chargingSchedulePeriod": [{"startPeriod": 0, "limit": limit}],
        }],
    })
}

fn schedule(limit: f64) -> Value {
    json!({
        "chargingRateUnit": "W",
        "chargingSchedulePeriod": [{"startPeriod": 0, "limit": limit}],
    })
}

fn dynamic(id: i64, purpose: &str, limit: f64, mode: Option<&str>) -> Value {
    let mut period = json!({"startPeriod": 0, "limit": limit});
    if let Some(mode) = mode {
        period["operationMode"] = json!(mode);
    }
    json!({
        "id": id,
        "stackLevel": 1,
        "chargingProfilePurpose": purpose,
        "chargingProfileKind": "Dynamic",
        "chargingSchedule": [{
            "id": 1,
            "chargingRateUnit": "W",
            "chargingSchedulePeriod": [period],
        }],
    })
}

async fn update(
    rig: &Rig,
    evse: u32,
    profile_id: Option<i32>,
    limit: Option<f64>,
) -> Result<Outcome2, StationError> {
    rig.station
        .update_external_limit(evse, profile_id, limit)
        .await
}

// ---- K29 ---------------------------------------------------------------------------------

#[tokio::test]
async fn an_external_dynamic_profile_takes_updates_and_falls_back_after_its_duration() {
    let rig = Rig::new(Protocol::V21).await;
    rig.accepted(1, &absolute(&rig.clock, 1, 0, "TxDefaultProfile", 5000.0))
        .await;
    let mut raw = dynamic(
        -5,
        "ChargingStationExternalConstraints",
        2000.0,
        Some("ExternalLimits"),
    );
    raw["chargingSchedule"][0]["duration"] = json!(30);
    let mark = rig.csms.mark();
    rig.station
        .set_external_limit(1, raw)
        .await
        .expect("an external Dynamic profile is accepted");
    rig.notices(mark, 1).await;
    assert_eq!(rig.limit(1).await, 2000.0);
    let reported = rig.reported(1, json!({"chargingProfileId": [-5]})).await;
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].0, "EMS");
    assert_eq!(reported[0].1["chargingProfileKind"], "Dynamic");
    assert_eq!(reported[0].1["dynUpdateTime"], json!(rig.clock.now_utc()));

    // K29.FR.05/06: an update sets the limit and dynUpdateTime and is notified.
    rig.clock.advance(Duration::seconds(10));
    let mark = rig.csms.mark();
    let outcome = update(&rig, 1, Some(-5), Some(1500.0))
        .await
        .expect("updated");
    assert!(matches!(outcome, Outcome2::Response { .. }), "{outcome:?}");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(
        notice["chargingLimit"],
        json!({"chargingLimitSource": "EMS"})
    );
    assert_eq!(
        notice["chargingSchedule"][0]["chargingSchedulePeriod"][0]["limit"],
        1500.0
    );
    assert_eq!(rig.limit(1).await, 1500.0);
    let reported = rig.reported(2, json!({"chargingProfileId": [-5]})).await;
    assert_eq!(reported[0].1["dynUpdateTime"], json!(rig.clock.now_utc()));

    // K29.FR.07: without an update for `duration` the next profile applies.
    rig.clock.advance(Duration::seconds(31));
    assert_eq!(rig.limit(1).await, 5000.0);
    // K29.FR.08: an update makes it count again, and that is a change worth a notice.
    let mark = rig.csms.mark();
    let outcome = update(&rig, 1, None, None).await.expect("renewed");
    assert!(matches!(outcome, Outcome2::Response { .. }), "{outcome:?}");
    rig.notices(mark, 1).await;
    assert_eq!(rig.limit(1).await, 1500.0);
    // A renewal that changes nothing is not notified.
    let mark = rig.csms.mark();
    let outcome = update(&rig, 1, None, None).await.expect("renewed");
    assert_eq!(outcome, Outcome2::Done);
    assert_eq!(rig.notices_now(mark), 0);
    // The CSMS cannot update a profile of the external system.
    let reply = rig
        .call(
            "UpdateDynamicSchedule",
            json!({"chargingProfileId": -5, "scheduleUpdate": {"limit": 100}}),
        )
        .await;
    assert_eq!(reply["statusInfo"]["reasonCode"], "NotFound", "{reply}");
    // A profile id on another EVSE, or one that is not Dynamic, is refused.
    assert!(update(&rig, 2, Some(-5), Some(10.0)).await.is_err());
    assert!(update(&rig, 1, Some(1), Some(10.0)).await.is_err());
    rig.stop().await;
}

#[tokio::test]
async fn a_single_value_becomes_a_dynamic_external_constraints_profile() {
    let rig = Rig::new(Protocol::V21).await;
    let nominal = rig.limit(1).await;
    let mark = rig.csms.mark();
    update(&rig, 1, None, Some(2500.0))
        .await
        .expect("a new Dynamic profile");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(notice["evseId"], 1);
    assert_eq!(
        notice["chargingSchedule"][0]["chargingSchedulePeriod"][0],
        json!({"startPeriod": 0, "limit": 2500.0, "operationMode": "ExternalLimits"})
    );
    assert_eq!(rig.limit(1).await, 2500.0);
    // The next value updates the same profile.
    update(&rig, 1, None, Some(2000.0)).await.expect("updated");
    assert_eq!(rig.limit(1).await, 2000.0);
    let reported = rig
        .reported(
            1,
            json!({"chargingProfilePurpose": "ChargingStationExternalConstraints"}),
        )
        .await;
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].1["chargingProfileKind"], "Dynamic");
    assert!(reported[0].1["id"].as_i64().is_some_and(|id| id < 0));
    // Only the external system clears it.
    let reply = rig.call("ClearChargingProfile", json!({})).await;
    assert_eq!(reply["status"], "Unknown", "{reply}");
    assert_eq!(rig.limit(1).await, 2000.0);
    rig.station.clear_external_limit(1).await.expect("cleared");
    assert_eq!(rig.limit(1).await, nominal);
    // Nothing to renew.
    assert!(matches!(
        update(&rig, 1, None, None).await,
        Err(StationError::InvalidState { .. })
    ));
    rig.stop().await;
}

#[tokio::test]
async fn a_csms_profile_with_external_limits_takes_the_update_first() {
    let rig = Rig::new(Protocol::V21).await;
    let reply = rig
        .call(
            "SetVariables",
            json!({"setVariableData": [{
                "component": {"name": "SmartChargingCtrlr"},
                "variable": {"name": "ExternalConstraintsProfileDisallowed"},
                "attributeValue": "true",
            }]}),
        )
        .await;
    assert_eq!(
        reply["setVariableResult"][0]["attributeStatus"], "Accepted",
        "{reply}"
    );
    // The external system may not create external constraints any more.
    assert!(matches!(
        update(&rig, 1, None, Some(1000.0)).await,
        Err(StationError::InvalidState { .. })
    ));
    assert!(
        rig.station
            .set_external_limit(1, schedule(1000.0))
            .await
            .is_err()
    );
    // K29.FR.03: the CSMS lets it in through a Dynamic profile with ExternalLimits.
    rig.accepted(
        1,
        &dynamic(7, "TxDefaultProfile", 4000.0, Some("ExternalLimits")),
    )
    .await;
    assert_eq!(rig.limit(1).await, 4000.0);
    let mark = rig.csms.mark();
    update(&rig, 1, None, Some(3000.0))
        .await
        .expect("the CSMS profile takes the limit");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(notice["chargingLimit"]["chargingLimitSource"], "EMS");
    assert_eq!(rig.limit(1).await, 3000.0);
    let reported = rig.reported(1, json!({"chargingProfileId": [7]})).await;
    assert_eq!(reported[0].0, "CSO");
    assert_eq!(
        reported[0].1["chargingSchedule"][0]["chargingSchedulePeriod"][0]["limit"],
        3000.0
    );
    // An Absolute profile cannot take ExternalLimits; a Dynamic one takes ExternalSetpoint
    // (Q05).
    let mut absolute_mode = absolute(&rig.clock, 8, 2, "TxDefaultProfile", 1000.0);
    absolute_mode["chargingSchedule"][0]["chargingSchedulePeriod"][0]["operationMode"] =
        json!("ExternalLimits");
    let reply = rig.set_profile(1, &absolute_mode).await;
    assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidOperationMode");
    let reply = rig
        .set_profile(
            1,
            &dynamic(9, "TxDefaultProfile", 1000.0, Some("ExternalSetpoint")),
        )
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    rig.stop().await;
}

#[tokio::test]
async fn an_update_in_another_unit_than_its_profile_is_refused() {
    let rig = Rig::new(Protocol::V21).await;
    update(&rig, 1, None, Some(2500.0))
        .await
        .expect("a new Dynamic profile in W");
    let with_unit = |limit, unit| Command2::UpdateExternalLimit {
        evse: 1,
        profile_id: None,
        limit: Some(limit),
        unit: Some(unit),
        local_generation: false,
        setpoint: None,
    };
    assert!(matches!(
        rig.station.send(with_unit(16.0, ChargingRateUnit::A)).await,
        Err(StationError::InvalidArgument(_))
    ));
    assert_eq!(rig.limit(1).await, 2500.0);
    rig.station
        .send(with_unit(2000.0, ChargingRateUnit::W))
        .await
        .expect("the unit of the profile");
    assert_eq!(rig.limit(1).await, 2000.0);
    rig.stop().await;
}

#[tokio::test]
async fn a_station_wide_csms_profile_with_external_limits_takes_an_evse_update() {
    let rig = Rig::new(Protocol::V21).await;
    let reply = rig
        .call(
            "SetVariables",
            json!({"setVariableData": [{
                "component": {"name": "SmartChargingCtrlr"},
                "variable": {"name": "ExternalConstraintsProfileDisallowed"},
                "attributeValue": "true",
            }]}),
        )
        .await;
    assert_eq!(
        reply["setVariableResult"][0]["attributeStatus"], "Accepted",
        "{reply}"
    );
    // A TxDefaultProfile of EVSE 0 applies to every EVSE (K29.FR.03, 2.10.8).
    rig.accepted(
        0,
        &dynamic(7, "TxDefaultProfile", 4000.0, Some("ExternalLimits")),
    )
    .await;
    let mark = rig.csms.mark();
    update(&rig, 1, None, Some(3000.0))
        .await
        .expect("the profile of EVSE 0 takes the limit");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert!(notice.get("evseId").is_none(), "{notice}");
    assert_eq!(
        notice["chargingSchedule"][0]["chargingSchedulePeriod"][0]["limit"],
        3000.0
    );
    assert_eq!(rig.limit(1).await, 3000.0);
    assert_eq!(rig.limit(2).await, 3000.0);
    // A profile of the EVSE itself comes first.
    let mut own = dynamic(8, "TxDefaultProfile", 3500.0, Some("ExternalLimits"));
    own["stackLevel"] = json!(2);
    rig.accepted(1, &own).await;
    update(&rig, 1, None, Some(2000.0)).await.expect("updated");
    assert_eq!(rig.limit(1).await, 2000.0);
    assert_eq!(rig.limit(2).await, 3000.0);
    // A profile id of EVSE 0 is valid for an EVSE update too.
    update(&rig, 2, Some(7), Some(2500.0))
        .await
        .expect("updated by id");
    assert_eq!(rig.limit(2).await, 2500.0);
    rig.stop().await;
}

// ---- K27 ---------------------------------------------------------------------------------

#[tokio::test]
async fn local_generation_schedules_of_one_evse_are_notified_together() {
    let rig = Rig::new(Protocol::V21).await;
    rig.accepted(1, &absolute(&rig.clock, 1, 0, "TxDefaultProfile", 3000.0))
        .await;
    rig.station
        .set_local_generation(1, schedule(500.0))
        .await
        .expect("local generation at stack level 0");
    let mut second = absolute(&rig.clock, 0, 1, "LocalGeneration", 800.0);
    if let Some(profile) = second.as_object_mut() {
        profile.remove("id");
    }
    let mark = rig.csms.mark();
    rig.station
        .set_local_generation(1, second)
        .await
        .expect("local generation at stack level 1");
    let notice = rig.notices(mark, 1).await[0].clone();
    let limits: Vec<Value> = notice["chargingSchedule"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|schedule| schedule["chargingSchedulePeriod"][0]["limit"].clone())
        .collect();
    assert_eq!(limits, [json!(800.0), json!(500.0)], "{notice}");
    // Constraints go together in messages of their own (K27.FR.05).
    let mark = rig.csms.mark();
    rig.station
        .set_external_limit(1, schedule(2000.0))
        .await
        .expect("constraint");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(
        notice["chargingLimit"],
        json!({"chargingLimitSource": "EMS"})
    );
    assert_eq!(
        notice["chargingSchedule"].as_array().map(Vec::len),
        Some(1),
        "{notice}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn station_local_generation_without_a_cap_leaves_the_composite_alone() {
    let rig = Rig::new(Protocol::V21).await;
    let mut raw = absolute(&rig.clock, 1, 0, "TxDefaultProfile", 16.0);
    raw["chargingSchedule"][0]["chargingRateUnit"] = json!("A");
    raw["chargingSchedule"][0]["chargingSchedulePeriod"][0]["numberPhases"] = json!(1);
    rig.accepted(1, &raw).await;
    let composite = || async {
        let reply = rig
            .call(
                "GetCompositeSchedule",
                json!({"duration": 60, "evseId": 1, "chargingRateUnit": "A"}),
            )
            .await;
        reply["schedule"]["chargingSchedulePeriod"].clone()
    };
    let before = composite().await;
    assert_eq!(before[0]["limit"], 16.0, "{before}");
    assert_eq!(before[0]["numberPhases"], 1, "{before}");
    rig.station
        .set_local_generation(0, schedule(2000.0))
        .await
        .expect("local generation of the station");
    assert_eq!(composite().await, before);
    rig.stop().await;
}

#[tokio::test]
async fn local_generation_is_added_notified_apart_and_reported() {
    let rig = Rig::new(Protocol::V21).await;
    rig.accepted(1, &absolute(&rig.clock, 1, 0, "TxDefaultProfile", 3000.0))
        .await;
    let mark = rig.csms.mark();
    rig.station
        .set_local_generation(1, schedule(1500.0))
        .await
        .expect("local generation");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(
        notice["chargingLimit"],
        json!({"chargingLimitSource": "EMS", "isLocalGeneration": true})
    );
    assert_eq!(notice["evseId"], 1);
    assert_eq!(
        notice["chargingSchedule"][0]["chargingSchedulePeriod"][0]["limit"],
        1500.0
    );
    assert_eq!(rig.limit(1).await, 4500.0);
    // A constraint goes in a message of its own, without the flag (K27.FR.05).
    let mark = rig.csms.mark();
    rig.station
        .set_external_limit(1, schedule(2000.0))
        .await
        .expect("constraint");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(
        notice["chargingLimit"],
        json!({"chargingLimitSource": "EMS"})
    );
    assert_eq!(rig.limit(1).await, 3500.0);
    // The meter follows: min(3000, 2000) + 1500.
    start_tx(&rig.station).await;
    expect_offered(&rig.station, 3500.0).await;
    // K27.FR.02: reported with its purpose and source.
    let reported = rig
        .reported(1, json!({"chargingProfilePurpose": "LocalGeneration"}))
        .await;
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].0, "EMS");
    assert_eq!(reported[0].1["chargingProfilePurpose"], "LocalGeneration");
    // The CSMS cannot clear it; the external system clears both of its limits.
    let reply = rig
        .call(
            "ClearChargingProfile",
            json!({"chargingProfileCriteria": {"chargingProfilePurpose": "LocalGeneration"}}),
        )
        .await;
    assert_eq!(reply["status"], "Unknown", "{reply}");
    rig.station.clear_external_limit(1).await.expect("cleared");
    assert_eq!(rig.limit(1).await, 3000.0);
    rig.stop().await;
}

#[tokio::test]
async fn the_csms_sets_and_clears_its_own_local_generation() {
    let rig = Rig::new(Protocol::V21).await;
    rig.accepted(1, &absolute(&rig.clock, 1, 0, "TxDefaultProfile", 3000.0))
        .await;
    // The purpose is listed in SupportedAdditionalPurposes (K01.FR.120).
    rig.accepted(1, &absolute(&rig.clock, 2, 0, "LocalGeneration", 500.0))
        .await;
    assert_eq!(rig.limit(1).await, 3500.0);
    // The external system's local generation in the same slot does not replace it.
    rig.station
        .set_local_generation(1, schedule(1000.0))
        .await
        .expect("local generation");
    let reported = rig
        .reported(1, json!({"chargingProfilePurpose": "LocalGeneration"}))
        .await;
    assert_eq!(reported.len(), 2, "{reported:?}");
    let reply = rig
        .call(
            "ClearChargingProfile",
            json!({"chargingProfileCriteria": {"chargingProfilePurpose": "LocalGeneration"}}),
        )
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    let reported = rig
        .reported(2, json!({"chargingProfilePurpose": "LocalGeneration"}))
        .await;
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].0, "EMS");
    rig.stop().await;
}

#[tokio::test]
async fn local_generation_of_the_station_raises_the_max_profile() {
    let rig = Rig::new(Protocol::V21).await;
    rig.accepted(
        0,
        &absolute(&rig.clock, 1, 0, "ChargingStationMaxProfile", 3000.0),
    )
    .await;
    let mark = rig.csms.mark();
    rig.station
        .set_local_generation(0, schedule(2000.0))
        .await
        .expect("local generation of the station");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert!(notice.get("evseId").is_none(), "{notice}");
    assert_eq!(rig.limit(1).await, 5000.0);
    assert_eq!(rig.limit(0).await, 5000.0);
    rig.stop().await;
}

#[tokio::test]
async fn the_variables_describe_local_generation_and_external_profiles() {
    let rig = Rig::new(Protocol::V21).await;
    let value = |result: &Value| result["attributeValue"].as_str().map(str::to_owned);
    assert_eq!(
        value(&rig.variable("SupportedAdditionalPurposes", None).await).as_deref(),
        Some("PriorityCharging,LocalGeneration")
    );
    assert_eq!(
        value(
            &rig.variable("ExternalConstraintsProfileDisallowed", None)
                .await
        )
        .as_deref(),
        Some("false")
    );
    for (instance, expected) in [
        ("TxProfile", "false"),
        ("ChargingStationExternalConstraints", "true"),
        ("LocalGeneration", "true"),
    ] {
        assert_eq!(
            value(
                &rig.variable("ChargingProfilePersistence", Some(instance))
                    .await
            )
            .as_deref(),
            Some(expected),
            "{instance}"
        );
    }
    rig.stop().await;
}

#[tokio::test]
async fn ocpp_201_has_neither_local_generation_nor_dynamic_external_limits() {
    let rig = Rig::new(Protocol::V201).await;
    assert!(matches!(
        rig.station.set_local_generation(1, schedule(500.0)).await,
        Err(StationError::InvalidArgument(_))
    ));
    assert!(matches!(
        update(&rig, 1, None, Some(500.0)).await,
        Err(StationError::InvalidArgument(_))
    ));
    let mark = rig.csms.mark();
    rig.station
        .set_external_limit(1, schedule(500.0))
        .await
        .expect("a 2.0.1 external limit");
    let notice = rig.notices(mark, 1).await[0].clone();
    assert_eq!(
        notice["chargingLimit"],
        json!({"chargingLimitSource": "EMS"})
    );
    let result = rig
        .variable("ExternalConstraintsProfileDisallowed", None)
        .await;
    assert_ne!(result["attributeStatus"], "Accepted", "{result}");
    rig.stop().await;
}

#[tokio::test]
async fn external_dynamic_and_local_generation_profiles_survive_a_restart() {
    let csms = csms_for(Protocol::V21).await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, join) = boot_on(&csms, Protocol::V21, Some(dir.path()), &clock).await;
    station
        .set_local_generation(1, schedule(700.0))
        .await
        .expect("local generation");
    station
        .update_external_limit(2, None, Some(1200.0))
        .await
        .expect("a Dynamic external profile");
    station.shutdown().await.expect("shutdown");
    timeout(STEP, join).await.expect("stops").expect("joins");

    let (station, join) = boot_on(&csms, Protocol::V21, Some(dir.path()), &clock).await;
    let rig = Rig {
        csms,
        station,
        join,
        clock,
    };
    let reported = rig
        .reported(1, json!({"chargingLimitSource": ["EMS"]}))
        .await;
    let mut purposes: Vec<String> = reported
        .iter()
        .map(|(_, profile)| {
            format!(
                "{} {}",
                profile["chargingProfilePurpose"]
                    .as_str()
                    .unwrap_or_default(),
                profile["chargingProfileKind"].as_str().unwrap_or_default()
            )
        })
        .collect();
    purposes.sort();
    assert_eq!(
        purposes,
        [
            "ChargingStationExternalConstraints Dynamic",
            "LocalGeneration Absolute"
        ]
    );
    assert_eq!(rig.limit(2).await, 1200.0);
    rig.stop().await;
}

// ---- scenario steps --------------------------------------------------------------------------

fn parse(version: &str, body: &str) -> Result<Scenario, String> {
    Scenario::from_toml(&format!(
        "name = \"t\"\nocpp_version = \"{version}\"\n{body}"
    ))
    .map_err(|error| error.to_string())
}

#[test]
fn the_external_steps_load_per_version() {
    let limit = "[[steps]]\naction = \"external_limit\"\nevse = 0\n\
                 limit = { chargingRateUnit = \"W\", chargingSchedulePeriod = [{ startPeriod = 0, limit = 3000 }] }\n";
    parse("2.0.1", limit).expect("an external limit of the station on 2.0.1");
    parse(
        "2.0.1",
        "[[steps]]\naction = \"clear_external_limit\"\nevse = 1\n",
    )
    .expect("a release on 2.0.1");
    let error = parse("2.0.1", &format!("{limit}local_generation = true\n"))
        .expect_err("local generation is 2.1");
    assert!(
        error.contains("`local_generation` requires OCPP 2.1"),
        "{error}"
    );
    let error = parse(
        "2.0.1",
        "[[steps]]\naction = \"update_external_limit\"\nevse = 1\nlimit = 10\n",
    )
    .expect_err("update_external_limit is 2.1");
    assert!(error.contains("an OCPP 2.1 step"), "{error}");
    parse("2.1", &format!("{limit}local_generation = true\n")).expect("2.1 local generation");
    parse(
        "2.1",
        "[[steps]]\naction = \"update_external_limit\"\nevse = 1\nprofile_id = -3\nlimit = 1500\nunit = \"A\"\n",
    )
    .expect("an update with every key");
    let error = parse(
        "2.1",
        "[[steps]]\naction = \"external_limit\"\nevse = 1\nlimit = 5\n",
    )
    .expect_err("a limit is a table");
    assert!(error.contains("`limit` must be a table"), "{error}");
    let error = parse(
        "2.1",
        "[[steps]]\naction = \"update_external_limit\"\nevse = 1\nlimit = -1.0\n",
    )
    .expect_err("no negative limit");
    assert!(error.contains("`limit` must be 0 or more"), "{error}");
    let error = parse(
        "2.1",
        "[[steps]]\naction = \"update_external_limt\"\nevse = 1\n",
    )
    .expect_err("unknown step");
    assert!(error.contains("update_external_limit"), "{error}");
}

#[tokio::test]
async fn a_scenario_drives_the_external_system() {
    let rig = Rig::new(Protocol::V21).await;
    let scenario = parse(
        "2.1",
        r#"
[[steps]]
action = "external_limit"
evse = 1
local_generation = true
limit = { chargingRateUnit = "W", chargingSchedulePeriod = [{ startPeriod = 0, limit = 1000 }] }

[[steps]]
action = "update_external_limit"
evse = 1
limit = 2500

[[steps]]
action = "update_external_limit"
evse = 1
limit = 2500
expect = { error = false }

[[steps]]
action = "clear_external_limit"
evse = 1
"#,
    )
    .expect("the scenario loads");
    let mark = rig.csms.mark();
    let report = timeout(
        StdDuration::from_secs(60),
        run_scenario(&rig.station, &scenario, &CancelToken::new(), None),
    )
    .await
    .expect("the scenario ends");
    assert_eq!(report.status, RunStatus::Passed, "{report:?}");
    // Local generation and the new Dynamic constraint are notified; the repeat is not.
    let notices = rig.notices(mark, 2).await;
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert_eq!(rig.notices_now(mark), 2);
    assert_eq!(notices[0]["chargingLimit"]["isLocalGeneration"], true);
    assert!(
        notices[1]["chargingLimit"]
            .get("isLocalGeneration")
            .is_none()
    );
    let cleared = rig
        .csms
        .wait_for_call_after(mark, "ClearedChargingLimit", |_| true, STEP)
        .await
        .expect("a release");
    assert_eq!(cleared["evseId"], 1);
    rig.stop().await;
}
