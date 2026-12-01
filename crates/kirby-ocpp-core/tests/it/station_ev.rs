use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use kirby_ocpp_core::config::EvConfig;
use kirby_ocpp_core::ids::{ConnectorId, IdTag, TxId};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::types::{AvailabilityType, ConnectorStatus};
use kirby_ocpp_core::ocpp::v2::types::{ChargingState, IdTokenType, StopReason};
use kirby_ocpp_core::station::Command;
use kirby_ocpp_core::station::transaction::{ActiveTransaction, TransactionState};
use kirby_ocpp_core::store::{PersistedConnector, PersistedStation, StationStore};
use kirby_ocpp_core::{Command2, ManualClock, Station, Station2, Station2Handle, StationConfig};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, SubprotocolPolicy};
use serde_json::{Value, json};

use crate::station_support::{Rig, STEP, incrementing};
use crate::station2_support::{wait_booted, wait_snapshot};
use crate::station2_transactions::{call, set_variables};

const C1: ConnectorId = ConnectorId::new(1);
const EV: EvConfig = EvConfig {
    initial_soc: 20,
    target_soc: 21,
    max_power_w: None,
    ..EvConfig::new(1000)
};

async fn v16_rig(ev: EvConfig) -> Rig {
    v16_rig_with_power(ev, 7200).await
}

async fn v16_rig_with_power(ev: EvConfig, nominal_power_w: u32) -> Rig {
    let opts = CsmsOptions {
        heartbeat_interval: 60,
        ..incrementing()
    };
    let mut rig = Rig::with(opts, |mut config| {
        config.ev = Some(ev);
        config.nominal_power_w = nominal_power_w;
        config
    })
    .await;
    rig.connect_booted().await;
    rig
}

#[tokio::test]
async fn v16_fractional_ev_targets_keep_the_register_within_one_wh() {
    let rig = v16_rig_with_power(
        EvConfig {
            battery_wh: 1001,
            ..EV
        },
        72_000,
    )
    .await;
    rig.cfg("MeterValueSampleInterval", "0").await;
    let initial = rig.station.snapshot().connector(C1).unwrap().meter_wh;
    for _ in 0..5 {
        let mark = rig.csms.mark();
        rig.begin(1, "TAG1").await;
        rig.wait_status(mark, 1, "SuspendedEV").await;
        let mark = rig.csms.mark();
        rig.stop(1, kirby_ocpp_core::ocpp::types::StopReason::Local)
            .await;
        rig.csms
            .wait_for_call_after(mark, "StopTransaction", |_| true, STEP)
            .await
            .unwrap();
        rig.send(Command::Unplug { connector: C1 }).await;
    }
    let register = rig.station.snapshot().connector(C1).unwrap().meter_wh;
    let gain = u32::try_from(register - initial).unwrap();
    assert!((f64::from(gain) - 5.0 * 10.01).abs() <= 1.0, "{gain} Wh");
    rig.shutdown().await;
}

async fn sample16(rig: &Rig) -> Value {
    use kirby_ocpp_core::ocpp::types::Measurand::{
        CurrentImport, EnergyActiveImportRegister, PowerActiveImport, PowerOffered, SoC,
    };
    let mark = rig.csms.mark();
    rig.send(Command::MeterValues {
        connector: C1,
        wh_delta: 0,
        measurands: Some(vec![
            EnergyActiveImportRegister,
            PowerActiveImport,
            CurrentImport,
            PowerOffered,
            SoC,
        ]),
    })
    .await;
    rig.csms
        .wait_for_call_after(mark, "MeterValues", |_| true, STEP)
        .await
        .unwrap()["meterValue"][0]["sampledValue"]
        .clone()
}

fn profile(limit: u32) -> Value {
    json!({
        "connectorId": 1,
        "csChargingProfiles": {
            "chargingProfileId": 1, "stackLevel": 0,
            "chargingProfilePurpose": "TxDefaultProfile", "chargingProfileKind": "Absolute",
            "chargingSchedule": {"chargingRateUnit": "W",
                "chargingSchedulePeriod": [{"startPeriod": 0, "limit": limit}]}
        }
    })
}

#[tokio::test]
async fn v16_ev_target_suspends_and_freezes_the_register() {
    let rig = v16_rig(EV).await;
    rig.cfg("MeterValueSampleInterval", "0").await;
    let mark = rig.csms.mark();
    rig.begin(1, "TAG1").await;
    rig.csms
        .wait_for_call_after(
            mark,
            "StatusNotification",
            |p| p["connectorId"] == 1 && p["status"] == "SuspendedEV",
            Duration::from_secs(8),
        )
        .await
        .expect("target suspension");

    let first = sample16(&rig).await;
    assert_eq!(first[0]["value"], "10");
    assert_eq!(first[1]["value"], "0");
    assert_eq!(first[2]["value"], "0");
    assert_eq!(first[3]["value"], "7200");
    assert_eq!(first[4]["value"], "21");
    assert_eq!(first[4]["location"], "EV");
    assert_eq!(
        rig.station.snapshot().connector(C1).unwrap().ev_soc,
        Some(21)
    );
    let mark = rig.csms.mark();
    rig.cfg("MeterValueSampleInterval", "1").await;
    let periodic = rig
        .csms
        .wait_for_call_after(mark, "MeterValues", |_| true, STEP)
        .await
        .unwrap();
    assert_eq!(
        reading(&periodic, "Energy.Active.Import.Register")["value"],
        "10"
    );
    rig.cfg("MeterValueSampleInterval", "0").await;
    rig.csms
        .expect_status("SetChargingProfile", profile(0), "Accepted")
        .await
        .unwrap();
    let last = sample16(&rig).await;
    assert_eq!(last[0]["value"], first[0]["value"]);
    assert_eq!(last[3]["value"], "0");
    assert_eq!(
        rig.station
            .snapshot()
            .connector(C1)
            .unwrap()
            .status
            .as_str(),
        "SuspendedEV"
    );
    rig.stop(1, kirby_ocpp_core::ocpp::types::StopReason::Local)
        .await;
    assert_eq!(sample16(&rig).await[4]["value"], "0");
    assert!(
        rig.station
            .snapshot()
            .connector(C1)
            .unwrap()
            .ev_soc
            .is_none()
    );
    rig.send(Command::Unplug { connector: C1 }).await;
    rig.begin(1, "TAG1").await;
    assert_eq!(sample16(&rig).await[4]["value"], "20");
    rig.shutdown().await;
}

#[tokio::test]
async fn v16_ev_soc_is_derived_in_the_first_restored_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = StationConfig::new("ws://127.0.0.1:9").with_state_dir(dir.path());
    config.ev = Some(EV);
    let now = Utc::now();
    let tag = IdTag::new("TAG1").unwrap();
    let store = StationStore::new(dir.path(), &config.charge_point_id);
    store
        .save(&PersistedStation {
            charge_point_id: config.charge_point_id.clone(),
            connector_count: 1,
            connectors: vec![PersistedConnector {
                id: C1,
                status: ConnectorStatus::SuspendedEV,
                availability: AvailabilityType::Operative,
                pending_availability: None,
                ev_connected: true,
                meter_wh: 30,
                last_id_tag: Some(tag.clone()),
                reservation: None,
                transaction: TransactionState::Active(ActiveTransaction {
                    tx_id: TxId::Csms(1),
                    id_tag: tag,
                    started_at: now,
                    meter_start_wh: 20,
                }),
            }],
            ..PersistedStation::default()
        })
        .unwrap();
    let (station, task) = Station::spawn(config, Arc::new(ManualClock::new(now)));
    let snapshot = station.snapshot();
    let connector = snapshot.connector(C1).unwrap();
    assert_eq!(connector.ev_soc, Some(21));
    assert_eq!(connector.status, ConnectorStatus::SuspendedEV);
    station.shutdown().await.unwrap();
    tokio::time::timeout(STEP, task).await.unwrap().unwrap();
}

async fn sample2(csms: &MockCsms, station: &Station2Handle) -> Value {
    let mark = csms.mark();
    station
        .send(Command2::SampleMeter { evse: 1 })
        .await
        .unwrap();
    csms.wait_for_call_after(
        mark,
        "TransactionEvent",
        |p| p["triggerReason"] == "MeterValuePeriodic",
        STEP,
    )
    .await
    .unwrap()
}

fn reading<'a>(sample: &'a Value, name: &str) -> &'a Value {
    sample["meterValue"][0]["sampledValue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["measurand"] == name)
        .unwrap()
}

async fn v2_ev_target(protocol: Protocol) {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require(protocol.token().to_owned()),
        heartbeat_interval: 60,
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    let mut config = StationConfig::new(csms.url())
        .with_call_timeout_ms(2000)
        .without_persistence();
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = protocol;
    config.ev = Some(EV);
    let (station, task) = Station2::spawn(config, Arc::new(ManualClock::new(Utc::now())));
    station.send(Command2::Connect).await.unwrap();
    wait_booted(&station).await;
    set_variables(
        &csms,
        &[
            ("TxCtrlr", "TxStopPoint", None, "EnergyTransfer"),
            ("SampledDataCtrlr", "TxUpdatedInterval", None, "0"),
            (
                "SampledDataCtrlr", "TxUpdatedMeasurands", None,
                "Energy.Active.Import.Register,Power.Active.Import,Current.Import,Power.Offered,SoC",
            ),
        ],
    )
    .await;
    station.send(Command2::PlugIn { evse: 1 }).await.unwrap();
    station
        .send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG1".to_owned(),
            token_type: IdTokenType::Central,
        })
        .await
        .unwrap();
    csms.wait_for_call_after(
        0,
        "TransactionEvent",
        |p| {
            p["eventType"] == "Updated"
                && p["triggerReason"] == "ChargingStateChanged"
                && p["transactionInfo"]["chargingState"] == "SuspendedEV"
        },
        Duration::from_secs(8),
    )
    .await
    .expect("target suspension");
    let sample = sample2(&csms, &station).await;
    assert_eq!(
        reading(&sample, "Energy.Active.Import.Register")["value"],
        10
    );
    assert_eq!(
        reading(&sample, "Power.Active.Import")["value"].as_f64(),
        Some(0.0)
    );
    assert_eq!(
        reading(&sample, "Current.Import")["value"].as_f64(),
        Some(0.0)
    );
    assert_eq!(
        reading(&sample, "Power.Offered")["value"].as_f64(),
        Some(7200.0)
    );
    assert_eq!(reading(&sample, "SoC")["value"], 21);
    assert_eq!(reading(&sample, "SoC")["location"], "EV");
    assert_eq!(station.snapshot().evses[0].ev_soc, Some(21));

    v2_zero_limit_keeps_ev_suspension(&csms, &station).await;
    let mark = csms.mark();
    station
        .send(Command2::StopTransaction {
            evse: 1,
            reason: StopReason::Local,
        })
        .await
        .unwrap();
    csms.wait_for_call_after(
        mark,
        "TransactionEvent",
        |p| p["eventType"] == "Ended",
        STEP,
    )
    .await
    .unwrap();
    let snapshot = wait_snapshot(&station, "transaction end", |s| {
        s.evses[0].transaction.is_none()
    })
    .await;
    assert!(snapshot.evses[0].ev_soc.is_none());

    station.send(Command2::Shutdown).await.unwrap();
    tokio::time::timeout(STEP, task).await.unwrap().unwrap();
}

async fn v2_zero_limit_keeps_ev_suspension(csms: &MockCsms, station: &Station2Handle) {
    let start = Utc::now() - chrono::Duration::seconds(60);
    let response = call(
        csms,
        "SetChargingProfile",
        json!({
            "evseId": 1,
            "chargingProfile": {
                "id": 1, "stackLevel": 0,
                "chargingProfilePurpose": "TxDefaultProfile", "chargingProfileKind": "Absolute",
                "chargingSchedule": [{
                    "id": 1, "startSchedule": start, "chargingRateUnit": "W",
                    "chargingSchedulePeriod": [{"startPeriod": 0, "limit": 0}]
                }]
            }
        }),
    )
    .await;
    assert_eq!(response["status"], "Accepted", "{response}");
    station
        .send(Command2::SetChargingState {
            evse: 1,
            state: ChargingState::SuspendedEvse,
        })
        .await
        .unwrap();
    let sample = sample2(csms, station).await;
    assert_eq!(
        reading(&sample, "Energy.Active.Import.Register")["value"],
        10
    );
    assert_eq!(
        reading(&sample, "Power.Offered")["value"].as_f64(),
        Some(0.0)
    );
    assert_eq!(
        station.snapshot().evses[0]
            .transaction
            .as_ref()
            .unwrap()
            .charging_state,
        ChargingState::SuspendedEv
    );
}

#[tokio::test]
async fn v201_ev_target_updates_the_charging_state() {
    v2_ev_target(Protocol::V201).await;
}

#[tokio::test]
async fn v21_ev_target_updates_the_charging_state() {
    v2_ev_target(Protocol::V21).await;
}

#[tokio::test]
async fn v16_ev_power_tapers_above_eighty_percent() {
    let rig = v16_rig(EvConfig {
        initial_soc: 85,
        target_soc: 100,
        ..EV
    })
    .await;
    rig.begin(1, "TAG1").await;
    let power = |sample: &Value| sample[1]["value"].as_str().unwrap().parse::<f64>().unwrap();
    let first = power(&sample16(&rig).await);
    assert!(first > 0.0 && first <= 5580.0, "{first}");
    let mut snapshots = rig.station.watch_snapshot();
    let soc = snapshots.borrow().connector(C1).unwrap().ev_soc.unwrap();
    tokio::time::timeout(
        STEP,
        snapshots.wait_for(|snapshot| {
            snapshot
                .connector(C1)
                .unwrap()
                .ev_soc
                .is_some_and(|actual| actual > soc)
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let last = power(&sample16(&rig).await);
    assert!(last > 0.0 && last < first, "{first}, {last}");
    rig.shutdown().await;
}

#[tokio::test]
async fn v16_ev_power_respects_vehicle_and_profile_limits() {
    let rig = v16_rig(EvConfig {
        target_soc: 100,
        max_power_w: Some(4000),
        ..EV
    })
    .await;
    rig.begin(1, "TAG1").await;
    let initial = sample16(&rig).await;
    assert_eq!(initial[1]["value"], "4000");
    assert_eq!(initial[2]["value"], "17.4");
    assert_eq!(initial[3]["value"], "7200");
    rig.csms
        .expect_status("SetChargingProfile", profile(3000), "Accepted")
        .await
        .unwrap();
    let limited = sample16(&rig).await;
    assert_eq!(limited[1]["value"], "3000");
    assert_eq!(limited[3]["value"], "3000");
    rig.shutdown().await;
}
