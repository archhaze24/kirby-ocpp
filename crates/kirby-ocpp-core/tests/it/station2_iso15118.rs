//! ISO 15118 charging needs of the 2.x station: K15, K18, K19, K20.FR.01 and Q01.FR.02.

use std::sync::Arc;

use chrono::Utc;
use kirby_ocpp_core::config::{EvConfig, EvControlMode, EvIso15118};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::frame::Frame;
use kirby_ocpp_core::ocpp::v2::types::IdTokenType;
use kirby_ocpp_core::scenario::{CancelToken, RunStatus, Scenario, run_scenario};
use kirby_ocpp_core::station2::IsoTx;
use kirby_ocpp_core::store::PersistedStation2;
use kirby_ocpp_core::{Command2, Outcome2, Station2, Station2Handle, StationConfig, SystemClock};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_persistence as persistence;
use super::station2_support::{STEP, calls_of, wait_booted, wait_snapshot};

const NEEDS: &str = "NotifyEVChargingNeeds";
const SCHEDULE: &str = "NotifyEVChargingSchedule";

struct Session {
    csms: MockCsms,
    station: Station2Handle,
    task: JoinHandle<()>,
}

/// An energy request in Wh: the EV charged a little since the transaction started, so the
/// value may be somewhat below the one of the start SoC.
fn near(value: &Value, expected: f64) {
    let actual = value.as_f64().unwrap_or(f64::NAN);
    assert!(
        (expected - 200.0..=expected).contains(&actual),
        "{actual} is not just below {expected}"
    );
}

fn ev(iso15118: EvIso15118) -> EvConfig {
    EvConfig {
        initial_soc: 20,
        target_soc: 80,
        iso15118,
        ..EvConfig::new(60_000)
    }
}

impl Session {
    async fn new(protocol: Protocol, ev: EvConfig, needs_answer: &'static str) -> Self {
        let csms = MockCsms::start(CsmsOptions {
            subprotocol: SubprotocolPolicy::Require(protocol.token().to_owned()),
            heartbeat_interval: 3600,
            ..CsmsOptions::default()
        })
        .await
        .expect("mock CSMS starts");
        csms.respond("TransactionEvent", |_| Reply::Result(json!({})));
        csms.respond(NEEDS, move |_| {
            Reply::Result(json!({"status": needs_answer}))
        });
        csms.respond(SCHEDULE, |_| Reply::Result(json!({"status": "Accepted"})));
        let mut config = StationConfig::new(csms.url()).without_persistence();
        protocol.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = protocol;
        config.nominal_power_w = 11_000;
        config.phases = 3;
        config.ev = Some(ev);
        let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
        timeout(STEP, station.connect()).await.unwrap().unwrap();
        wait_booted(&station).await;
        Self {
            csms,
            station,
            task,
        }
    }

    async fn enabled(protocol: Protocol, ev: EvConfig, needs_answer: &'static str) -> Self {
        let session = Self::new(protocol, ev, needs_answer).await;
        session
            .set_variable("ISO15118Ctrlr", "Enabled", "true")
            .await;
        session
    }

    async fn stop(self) {
        timeout(STEP, self.station.shutdown())
            .await
            .unwrap()
            .unwrap();
        timeout(STEP, self.task).await.unwrap().unwrap();
        self.csms.shutdown().await;
    }

    async fn send(&self, command: Command2) -> Outcome2 {
        timeout(STEP, self.station.send(command))
            .await
            .unwrap()
            .unwrap()
    }

    async fn call(&self, action: &str, payload: Value) -> Value {
        match self.csms.send_call(action, payload).await.unwrap() {
            Frame::CallResult { payload, .. } => payload,
            other => panic!("{action} returned {other:?}"),
        }
    }

    async fn set_variable(&self, component: &str, variable: &str, value: &str) {
        let reply = self
            .call(
                "SetVariables",
                json!({"setVariableData": [{
                    "component": {"name": component},
                    "variable": {"name": variable},
                    "attributeValue": value,
                }]}),
            )
            .await;
        assert_eq!(reply["setVariableResult"][0]["attributeStatus"], "Accepted");
    }

    /// Sets a variable of an EVSE-level component (`V2XChargingCtrlr`).
    async fn set_evse_variable(&self, evse: u32, component: &str, variable: &str, value: &str) {
        let reply = self
            .call(
                "SetVariables",
                json!({"setVariableData": [{
                    "component": {"name": component, "evse": {"id": evse}},
                    "variable": {"name": variable},
                    "attributeValue": value,
                }]}),
            )
            .await;
        assert_eq!(reply["setVariableResult"][0]["attributeStatus"], "Accepted");
    }

    /// Plugs in, presents a token and returns the `Started` event.
    async fn start(&self) -> Value {
        let mark = self.csms.mark();
        self.send(Command2::PlugIn { evse: 1 }).await;
        self.send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG".to_owned(),
            token_type: IdTokenType::Central,
        })
        .await;
        self.csms
            .wait_for_call_after(
                mark,
                "TransactionEvent",
                |p| p["eventType"] == "Started",
                STEP,
            )
            .await
            .unwrap()
    }

    async fn needs_after(&self, mark: usize) -> Value {
        self.csms
            .wait_for_call_after(mark, NEEDS, |_| true, STEP)
            .await
            .unwrap()
    }

    async fn status(&self, status: &str) {
        wait_snapshot(&self.station, status, |s| {
            s.evse(1).and_then(|e| e.ev_needs_status.as_deref()) == Some(status)
        })
        .await;
    }

    /// Two heartbeats one after the other: whatever was queued before the first one has been
    /// recorded by the CSMS when the second one is answered.
    async fn drain(&self) {
        self.send(Command2::Heartbeat).await;
        self.send(Command2::Heartbeat).await;
    }

    fn transaction_id(&self) -> String {
        self.station
            .snapshot()
            .evse(1)
            .and_then(|e| e.transaction.as_ref())
            .map(|tx| tx.transaction_id.clone())
            .expect("a transaction runs")
    }

    async fn get(&self, component: Value, variable: &str) -> Value {
        let reply = self
            .call(
                "GetVariables",
                json!({"getVariableData": [{"component": component, "variable": {"name": variable}}]}),
            )
            .await;
        reply["getVariableResult"][0]["attributeValue"].clone()
    }
}

#[tokio::test]
async fn nothing_is_sent_while_iso15118_is_disabled() {
    for (protocol, iso) in [
        (Protocol::V21, EvIso15118::Iso20),
        (Protocol::V201, EvIso15118::Iso2),
        (Protocol::V21, EvIso15118::None),
    ] {
        let enabled = iso == EvIso15118::None;
        let s = if enabled {
            Session::enabled(protocol, ev(iso), "Accepted").await
        } else {
            Session::new(protocol, ev(iso), "Accepted").await
        };
        let started = s.start().await;
        assert!(started["idToken"].get("additionalInfo").is_none());
        s.drain().await;
        assert!(calls_of(&s.csms, NEEDS).is_empty(), "{protocol:?} {iso:?}");
        assert_eq!(
            s.get(
                json!({"name": "ConnectedEV", "evse": {"id": 1}}),
                "Available"
            )
            .await,
            "false"
        );
        s.stop().await;
    }
}

#[tokio::test]
async fn iso15118_20_needs_follow_the_token_and_the_ev_model() {
    let s = Session::enabled(
        Protocol::V21,
        EvConfig {
            departure_s: Some(7200),
            max_power_w: Some(11_000),
            ..ev(EvIso15118::Iso20)
        },
        "NoChargingProfile",
    )
    .await;
    s.set_evse_variable(1, "V2XChargingCtrlr", "Enabled", "true")
        .await;
    let mark = s.csms.mark();
    let started = s.start().await;
    // Q01.FR.02: the EVCCID goes with the token.
    let info = &started["idToken"]["additionalInfo"][0];
    assert_eq!(info["type"], "EVCCID");
    let evccid = info["additionalIdToken"].as_str().unwrap().to_owned();
    assert!(evccid.starts_with("KRB") && evccid.len() == 17);
    let needs = s.needs_after(mark).await;
    // K18.FR.16: every event of the transaction went out before the needs.
    let order: Vec<String> = s
        .csms
        .calls_since(mark)
        .into_iter()
        .map(|call| call.action)
        .filter(|action| action == "TransactionEvent" || action == NEEDS)
        .collect();
    assert_eq!(order.last().map(String::as_str), Some(NEEDS));
    assert_eq!(needs["evseId"], 1);
    assert_eq!(needs["maxScheduleTuples"], 24);
    assert!(needs.get("timestamp").is_none());
    let charging = &needs["chargingNeeds"];
    assert_eq!(charging["requestedEnergyTransfer"], "AC_three_phase");
    assert_eq!(
        charging["availableEnergyTransfer"],
        json!(["AC_three_phase"])
    );
    assert_eq!(charging["controlMode"], "ScheduledControl");
    assert!(charging["departureTime"].is_string());
    let v2x = &charging["v2xChargingParameters"];
    near(&v2x["evTargetEnergyRequest"], 36_000.0);
    near(&v2x["evMaxEnergyRequest"], 48_000.0);
    assert_eq!(v2x["maxChargePower"], 11_000);
    assert_eq!(v2x["targetSoC"], 80);
    // K18.FR.04, K18.FR.15: no profile comes, the transaction goes on.
    s.status("NoChargingProfile").await;
    assert!(s.station.snapshot().evse(1).unwrap().transaction.is_some());
    // Q01.FR.36: the EV in the device model.
    let evse = json!({"name": "ConnectedEV", "evse": {"id": 1}});
    assert_eq!(s.get(evse.clone(), "Available").await, "true");
    assert_eq!(s.get(evse.clone(), "VehicleId").await, evccid.as_str());
    assert_eq!(
        s.get(evse, "ProtocolAgreed").await,
        "urn:iso:std:iso:15118:-20:AC,1,0"
    );
    s.drain().await;
    assert_eq!(
        calls_of(&s.csms, NEEDS).len(),
        1,
        "sent once per transaction"
    );
    s.stop().await;
}

#[tokio::test]
async fn a_rejected_energy_transfer_ends_a_2_1_transaction() {
    let s = Session::enabled(Protocol::V21, ev(EvIso15118::Iso20), "Rejected").await;
    let mark = s.csms.mark();
    s.start().await;
    let ended = s
        .csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["eventType"] == "Ended",
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(ended["triggerReason"], "AbnormalCondition");
    assert_eq!(
        ended["transactionInfo"]["stoppedReason"],
        "ReqEnergyTransferRejected"
    );
    s.stop().await;
}

#[tokio::test]
async fn a_rejected_2_0_1_needs_answer_keeps_charging() {
    let s = Session::enabled(Protocol::V201, ev(EvIso15118::Iso2), "Rejected").await;
    let mark = s.csms.mark();
    s.start().await;
    let needs = s.needs_after(mark).await;
    let charging = &needs["chargingNeeds"];
    assert_eq!(charging["requestedEnergyTransfer"], "AC_three_phase");
    let ac = &charging["acChargingParameters"];
    near(&ac["energyAmount"], 36_000.0);
    assert_eq!(
        (
            &ac["evMinCurrent"],
            &ac["evMaxCurrent"],
            &ac["evMaxVoltage"]
        ),
        (&json!(6), &json!(16), &json!(230))
    );
    assert!(charging.get("controlMode").is_none());
    // K15.FR.04: the TxDefaultProfile applies.
    s.status("Rejected").await;
    s.drain().await;
    let snapshot = s.station.snapshot();
    assert!(snapshot.evse(1).unwrap().transaction.is_some());
    assert!(
        !calls_of(&s.csms, "TransactionEvent")
            .iter()
            .any(|event| event["eventType"] == "Ended")
    );
    s.stop().await;
}

#[tokio::test]
async fn a_rejected_iso15118_2_answer_keeps_a_2_1_transaction() {
    // K15.FR.04: for ISO 15118-2, Rejected means no schedule comes; only ISO 15118-20 ends the
    // transaction (K18.FR.23).
    let s = Session::enabled(Protocol::V21, ev(EvIso15118::Iso2), "Rejected").await;
    let mark = s.csms.mark();
    s.start().await;
    let needs = s.needs_after(mark).await;
    assert!(needs["chargingNeeds"].get("acChargingParameters").is_some());
    s.status("Rejected").await;
    s.drain().await;
    assert!(s.station.snapshot().evse(1).unwrap().transaction.is_some());
    assert!(
        !calls_of(&s.csms, "TransactionEvent")
            .iter()
            .any(|event| event["eventType"] == "Ended")
    );
    s.stop().await;
}

#[tokio::test]
async fn needs_wait_for_the_token_of_a_transaction_started_on_plug_in() {
    let s = Session::enabled(Protocol::V21, ev(EvIso15118::Iso20), "Accepted").await;
    s.set_variable("TxCtrlr", "TxStartPoint", "EVConnected")
        .await;
    let mark = s.csms.mark();
    s.send(Command2::PlugIn { evse: 1 }).await;
    s.csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["eventType"] == "Started",
            STEP,
        )
        .await
        .unwrap();
    // Before the token went out, the EV has handed over no needs to renegotiate.
    let error = timeout(
        STEP,
        s.station.send(Command2::EvChargingNeeds {
            evse: 1,
            departure_s: None,
            target_soc: Some(70),
        }),
    )
    .await
    .unwrap();
    assert!(error.is_err(), "{error:?}");
    s.drain().await;
    assert_eq!(
        calls_of(&s.csms, NEEDS).len(),
        0,
        "no needs before the token"
    );
    s.send(Command2::PresentToken {
        evse: Some(1),
        id_token: "TAG".to_owned(),
        token_type: IdTokenType::Central,
    })
    .await;
    let needs = s.needs_after(mark).await;
    assert_eq!(
        needs["chargingNeeds"]["v2xChargingParameters"]["targetSoC"],
        80
    );
    s.stop().await;
}

#[tokio::test]
async fn needs_unanswered_before_a_restart_go_out_after_the_resume() {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require(Protocol::V21.token().to_owned()),
        heartbeat_interval: 3600,
        ..CsmsOptions::default()
    })
    .await
    .expect("mock CSMS starts");
    csms.respond("TransactionEvent", |_| Reply::Result(json!({})));
    csms.respond(NEEDS, |_| Reply::Result(json!({"status": "Accepted"})));
    let dir = tempfile::tempdir().unwrap();
    let mut state = PersistedStation2::new(persistence::ID);
    for (key, value) in [
        ("ISO15118Ctrlr.Enabled", "true"),
        ("TxCtrlr.TxResumptionTimeout", "60"),
    ] {
        state
            .device_model
            .values
            .insert(key.to_owned(), value.to_owned());
    }
    let mut tx = persistence::active_tx(1, "11111111-1111-4111-8111-111111111111", 3);
    tx.export_wh = 0.0;
    tx.operation_mode = None;
    // The station went down while NotifyEVChargingNeeds waited for its answer.
    tx.iso15118 = Some(IsoTx {
        needs_at: Some(Utc::now()),
        needs_status: Some("Pending".to_owned()),
        requested_energy_transfer: Some("AC_three_phase".to_owned()),
        ..IsoTx::default()
    });
    state.tx.active = vec![tx];
    state.saved_at = Some(Utc::now());
    persistence::store(dir.path()).save2(&state).unwrap();
    let mut config = persistence::config(&csms, dir.path());
    Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V21;
    config.ev = Some(ev(EvIso15118::Iso20));
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    let needs = csms.wait_for_call(NEEDS, STEP).await.unwrap();
    // Received before the restart: the time goes with them (K18.FR.21).
    assert!(needs["timestamp"].is_string(), "{needs}");
    wait_snapshot(&station, "the needs answered", |s| {
        s.evse(1).and_then(|e| e.ev_needs_status.as_deref()) == Some("Accepted")
    })
    .await;
    timeout(STEP, station.shutdown()).await.unwrap().unwrap();
    timeout(STEP, task).await.unwrap().unwrap();
    csms.shutdown().await;
}

fn tx_profile(transaction_id: &str, schedules: &[(i32, f64)]) -> Value {
    let schedules: Vec<Value> = schedules
        .iter()
        .map(|(id, limit)| {
            json!({
                "id": id,
                "chargingRateUnit": "W",
                "duration": 3600,
                "chargingSchedulePeriod": [{"startPeriod": 0, "limit": limit}],
            })
        })
        .collect();
    json!({
        "evseId": 1,
        "chargingProfile": {
            "id": 50,
            "stackLevel": 0,
            "chargingProfilePurpose": "TxProfile",
            "chargingProfileKind": "Relative",
            "transactionId": transaction_id,
            "chargingSchedule": schedules,
        }
    })
}

#[tokio::test]
async fn a_tx_profile_after_processing_brings_the_ev_schedule() {
    for protocol in [Protocol::V21, Protocol::V201] {
        let iso = if protocol == Protocol::V21 {
            EvIso15118::Iso20
        } else {
            EvIso15118::Iso2
        };
        let s = Session::enabled(protocol, ev(iso), "Processing").await;
        s.start().await;
        s.status("Processing").await;
        let tx = s.transaction_id();
        let mark = s.csms.mark();
        // K15.FR.07, K18.FR.07: up to three schedules with distinct ids; the EV takes the first.
        let reply = s
            .call(
                "SetChargingProfile",
                tx_profile(&tx, &[(7, 4000.0), (8, 6000.0)]),
            )
            .await;
        assert_eq!(reply["status"], "Accepted", "{protocol:?}");
        let schedule = s
            .csms
            .wait_for_call_after(mark, SCHEDULE, |_| true, STEP)
            .await
            .unwrap();
        assert_eq!(schedule["evseId"], 1);
        let ev_schedule = &schedule["chargingSchedule"];
        assert_eq!(ev_schedule["id"], 7);
        assert_eq!(ev_schedule["chargingRateUnit"], "W");
        // The composite of the EVSE: the first schedule caps it from its first period on.
        let first = &ev_schedule["chargingSchedulePeriod"][0];
        assert_eq!(first["startPeriod"], 0, "{ev_schedule}");
        assert_eq!(first["limit"].as_f64(), Some(4000.0), "{ev_schedule}");
        assert_eq!(
            schedule.get("selectedChargingScheduleId").cloned(),
            (protocol == Protocol::V21).then(|| json!(7))
        );
        // The schema allows at most three schedules; their ids must differ.
        let reply = s
            .call(
                "SetChargingProfile",
                tx_profile(&tx, &[(7, 4000.0), (7, 6000.0)]),
            )
            .await;
        assert_eq!(reply["status"], "Rejected");
        assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidSchedule");
        s.stop().await;
    }
}

#[tokio::test]
async fn a_transaction_without_iso15118_takes_one_schedule() {
    let s = Session::new(Protocol::V21, ev(EvIso15118::Iso20), "Accepted").await;
    s.start().await;
    let tx = s.transaction_id();
    let reply = s
        .call(
            "SetChargingProfile",
            tx_profile(&tx, &[(7, 4000.0), (8, 6000.0)]),
        )
        .await;
    assert_eq!(reply["status"], "Rejected");
    assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidSchedule");
    let reply = s
        .call("SetChargingProfile", tx_profile(&tx, &[(7, 4000.0)]))
        .await;
    assert_eq!(reply["status"], "Accepted");
    s.drain().await;
    assert_eq!(calls_of(&s.csms, SCHEDULE), Vec::<Value>::new());
    s.stop().await;
}

#[tokio::test]
async fn dynamic_control_reports_the_csms_schedule_and_takes_one_schedule() {
    let s = Session::enabled(
        Protocol::V21,
        EvConfig {
            control_mode: EvControlMode::Dynamic,
            ..ev(EvIso15118::Iso20)
        },
        "Accepted",
    )
    .await;
    let mark = s.csms.mark();
    s.start().await;
    let needs = s.needs_after(mark).await;
    assert_eq!(needs["chargingNeeds"]["controlMode"], "DynamicControl");
    s.status("Accepted").await;
    let tx = s.transaction_id();
    let reply = s
        .call(
            "SetChargingProfile",
            tx_profile(&tx, &[(7, 4000.0), (8, 6000.0)]),
        )
        .await;
    assert_eq!(reply["status"], "Rejected", "K19.FR.07: one schedule");
    let mark = s.csms.mark();
    let reply = s
        .call("SetChargingProfile", tx_profile(&tx, &[(9, 5000.0)]))
        .await;
    assert_eq!(reply["status"], "Accepted");
    let schedule = s
        .csms
        .wait_for_call_after(mark, SCHEDULE, |_| true, STEP)
        .await
        .unwrap();
    // K19.FR.10: the CSMS schedule as received.
    assert_eq!(
        schedule["chargingSchedule"],
        tx_profile(&tx, &[(9, 5000.0)])["chargingProfile"]["chargingSchedule"][0]
    );
    assert_eq!(schedule["selectedChargingScheduleId"], 9);
    s.stop().await;
}

#[tokio::test]
async fn needs_received_offline_carry_their_time() {
    let s = Session::enabled(Protocol::V21, ev(EvIso15118::Iso20), "Accepted").await;
    s.send(Command2::Disconnect).await;
    wait_snapshot(&s.station, "the link down", |snapshot| {
        snapshot.connection == kirby_ocpp_core::ws::ConnectionState::Disconnected
    })
    .await;
    let mark = s.csms.mark();
    s.send(Command2::PlugIn { evse: 1 }).await;
    s.send(Command2::PresentToken {
        evse: Some(1),
        id_token: "TAG".to_owned(),
        token_type: IdTokenType::Central,
    })
    .await;
    wait_snapshot(&s.station, "an offline transaction", |snapshot| {
        snapshot
            .evse(1)
            .and_then(|e| e.transaction.as_ref())
            .is_some()
    })
    .await;
    s.send(Command2::Connect).await;
    let needs = s.needs_after(mark).await;
    // K18.FR.21: the time the EV handed over its needs.
    assert!(needs["timestamp"].is_string(), "{needs}");
    let started = calls_of(&s.csms, "TransactionEvent")
        .into_iter()
        .find(|event| event["eventType"] == "Started")
        .unwrap();
    assert_eq!(started["offline"], true);
    s.stop().await;
}

#[tokio::test]
async fn new_needs_of_the_ev_are_sent_again() {
    let s = Session::enabled(Protocol::V21, ev(EvIso15118::Iso20), "Accepted").await;
    let mark = s.csms.mark();
    s.start().await;
    s.needs_after(mark).await;
    s.status("Accepted").await;
    let mark = s.csms.mark();
    // K20.FR.01: a new departure time and a new target.
    let outcome = s
        .send(Command2::EvChargingNeeds {
            evse: 1,
            departure_s: Some(1800),
            target_soc: Some(60),
        })
        .await;
    assert_eq!(
        outcome,
        Outcome2::Response {
            payload: json!({"status": "Accepted"})
        }
    );
    let needs = s.needs_after(mark).await;
    let charging = &needs["chargingNeeds"];
    assert!(charging["departureTime"].is_string());
    assert_eq!(charging["v2xChargingParameters"]["targetSoC"], 60);
    near(
        &charging["v2xChargingParameters"]["evTargetEnergyRequest"],
        24_000.0,
    );
    // The scenario step does the same.
    let scenario = parse(
        "2.1",
        "[[steps]]\naction = \"ev_charging_needs\"\nevse = 1\ntarget_soc = 70\n",
    )
    .expect("the scenario loads");
    let mark = s.csms.mark();
    let report = timeout(
        STEP,
        run_scenario(&s.station, &scenario, &CancelToken::new(), None),
    )
    .await
    .expect("the scenario ends");
    assert_eq!(report.status, RunStatus::Passed, "{report:?}");
    let needs = s.needs_after(mark).await;
    assert_eq!(
        needs["chargingNeeds"]["v2xChargingParameters"]["targetSoC"],
        70
    );
    // Without a transaction there are no needs to send.
    let error = timeout(
        STEP,
        s.station.send(Command2::EvChargingNeeds {
            evse: 2,
            departure_s: None,
            target_soc: None,
        }),
    )
    .await
    .unwrap();
    assert!(error.is_err());
    s.stop().await;
}

fn parse(version: &str, body: &str) -> Result<Scenario, String> {
    Scenario::from_toml(&format!(
        "name = \"t\"\nocpp_version = \"{version}\"\n{body}"
    ))
    .map_err(|error| error.to_string())
}

#[test]
fn the_ev_charging_needs_step_loads_on_both_versions() {
    for version in ["2.0.1", "2.1"] {
        parse(
            version,
            "[[steps]]\naction = \"ev_charging_needs\"\nevse = 1\ndeparture_s = 3600\ntarget_soc = 90\n",
        )
        .expect("every key");
        parse(
            version,
            "[[steps]]\naction = \"ev_charging_needs\"\nevse = 2\n",
        )
        .expect("no key");
        for (body, message) in [
            ("evse = 0\n", "`evse` must be 1 or more"),
            (
                "evse = 1\ntarget_soc = 0\n",
                "`target_soc` must be 1 to 100",
            ),
            (
                "evse = 1\ntarget_soc = 101\n",
                "`target_soc` must be 1 to 100",
            ),
            ("evse = 1\nsoc = 50\n", "unknown field `soc`"),
        ] {
            let error = parse(
                version,
                &format!("[[steps]]\naction = \"ev_charging_needs\"\n{body}"),
            )
            .expect_err(body);
            assert!(error.contains(message), "{error}");
        }
    }
}
