//! OCPP 2.1 V2X core of the 2.x station: operation modes, setpoints, discharging, the export
//! register, `OperationModeChanged`, `NotifyAllowedEnergyTransfer` and `AFRRSignal`.

use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use kirby_ocpp_core::config::{EvConfig, EvIso15118};
use kirby_ocpp_core::ocpp::frame::Frame;
use kirby_ocpp_core::ocpp::v2::types::IdTokenType;
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use kirby_ocpp_core::{
    Command2, Outcome2, Snapshot2, Station2, Station2Handle, StationConfig, SystemClock,
};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_support::{STEP, wait_booted, wait_snapshot};

const NEEDS: &str = "NotifyEVChargingNeeds";
/// Nominal power and the most the EV discharges: 10 Wh per second, 1 % of the battery.
const POWER_W: u32 = 36_000;

struct Session {
    csms: MockCsms,
    station: Station2Handle,
    task: JoinHandle<()>,
}

/// A bidirectional ISO 15118-20 EV with a 1 kWh battery at 20 %, never below 18 %.
fn ev() -> EvConfig {
    EvConfig {
        initial_soc: 20,
        target_soc: 80,
        iso15118: EvIso15118::Iso20,
        max_discharge_w: Some(POWER_W),
        min_soc: 18,
        ..EvConfig::new(1000)
    }
}

/// Now, in whole seconds: a schedule from then covers the first period of a composite.
fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// An Absolute profile from now with the given periods.
fn profile(id: i32, purpose: &str, tx: Option<&str>, periods: Value) -> Value {
    let mut raw = json!({
        "id": id,
        "stackLevel": 0,
        "chargingProfilePurpose": purpose,
        "chargingProfileKind": "Absolute",
        "chargingSchedule": [{
            "id": id,
            "startSchedule": now_text(),
            "chargingRateUnit": "W",
        }],
    });
    raw["chargingSchedule"][0]["chargingSchedulePeriod"] = periods;
    if let Some(tx) = tx {
        raw["transactionId"] = json!(tx);
    }
    raw
}

fn setpoint_profile(id: i32, tx: &str, setpoint: f64) -> Value {
    profile(
        id,
        "TxProfile",
        Some(tx),
        json!([{"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": setpoint}]),
    )
}

impl Session {
    async fn new(ev: EvConfig) -> Self {
        let csms = MockCsms::start(CsmsOptions {
            subprotocol: SubprotocolPolicy::Require(Protocol::V21.token().to_owned()),
            heartbeat_interval: 3600,
            ..CsmsOptions::default()
        })
        .await
        .expect("mock CSMS starts");
        csms.respond("TransactionEvent", |_| Reply::Result(json!({})));
        csms.respond(NEEDS, |_| {
            Reply::Result(json!({"status": "NoChargingProfile"}))
        });
        csms.respond("NotifyEVChargingSchedule", |_| {
            Reply::Result(json!({"status": "Accepted"}))
        });
        let mut config = StationConfig::new(csms.url()).without_persistence();
        Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = Protocol::V21;
        config.nominal_power_w = POWER_W;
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

    async fn stop(self) {
        let registry = SchemaRegistry::for_protocol(Protocol::V21).expect("schemas");
        for call in self.csms.calls_since(0) {
            if let Err(violation) = registry.validate_request(&call.action, &call.payload) {
                panic!("{} is not valid: {violation:?}", call.action);
            }
        }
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
        match timeout(STEP, self.csms.send_call(action, payload))
            .await
            .unwrap()
            .unwrap()
        {
            Frame::CallResult { payload, .. } => {
                let registry = SchemaRegistry::for_protocol(Protocol::V21).expect("schemas");
                registry
                    .validate_response(action, &payload)
                    .unwrap_or_else(|violation| panic!("{action} answer: {violation:?}"));
                payload
            }
            other => panic!("{action} returned {other:?}"),
        }
    }

    async fn set_variable(&self, component: Value, variable: &str, value: &str) {
        let reply = self
            .call(
                "SetVariables",
                json!({"setVariableData": [{
                    "component": component,
                    "variable": {"name": variable},
                    "attributeValue": value,
                }]}),
            )
            .await;
        assert_eq!(
            reply["setVariableResult"][0]["attributeStatus"], "Accepted",
            "{reply}"
        );
    }

    async fn set_profile(&self, evse: u32, profile: &Value) -> Value {
        self.call(
            "SetChargingProfile",
            json!({"evseId": evse, "chargingProfile": profile}),
        )
        .await
    }

    /// Enables ISO 15118 and V2X, starts a transaction and lets the CSMS allow `AC_BPT`
    /// afterwards (Q02): the EV renegotiates and asks for it. Returns the transaction id.
    async fn start_bidirectional(&self) -> String {
        self.set_variable(json!({"name": "ISO15118Ctrlr"}), "Enabled", "true")
            .await;
        self.set_variable(
            json!({"name": "V2XChargingCtrlr", "evse": {"id": 1}}),
            "Enabled",
            "true",
        )
        .await;
        let mark = self.csms.mark();
        self.send(Command2::PlugIn { evse: 1 }).await;
        self.send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG".to_owned(),
            token_type: IdTokenType::Central,
        })
        .await;
        let first = self
            .csms
            .wait_for_call_after(mark, NEEDS, |_| true, STEP)
            .await
            .unwrap();
        assert_eq!(
            first["chargingNeeds"]["requestedEnergyTransfer"],
            "AC_three_phase"
        );
        let tx = self.transaction_id();
        // Before bidirectional power transfer is agreed, a bidirectional mode is refused.
        let reply = self
            .set_profile(1, &setpoint_profile(1, &tx, -1000.0))
            .await;
        assert_eq!(reply["status"], "Rejected");
        assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidOperationMode");
        let mark = self.csms.mark();
        let reply = self
            .call(
                "NotifyAllowedEnergyTransfer",
                json!({"transactionId": tx, "allowedEnergyTransfer": ["AC_three_phase", "AC_BPT"]}),
            )
            .await;
        assert_eq!(reply["status"], "Accepted");
        let renegotiated = self
            .csms
            .wait_for_call_after(mark, NEEDS, |_| true, STEP)
            .await
            .unwrap();
        assert_eq!(
            renegotiated["chargingNeeds"]["requestedEnergyTransfer"],
            "AC_BPT"
        );
        self.wait("the renegotiated needs answered", |s| {
            s.evse(1).and_then(|e| e.ev_needs_status.as_deref()) == Some("NoChargingProfile")
        })
        .await;
        tx
    }

    fn transaction_id(&self) -> String {
        self.station
            .snapshot()
            .evse(1)
            .and_then(|e| e.transaction.as_ref())
            .map(|tx| tx.transaction_id.clone())
            .expect("a transaction runs")
    }

    async fn wait(&self, what: &str, pred: impl Fn(&Snapshot2) -> bool) -> Snapshot2 {
        wait_snapshot(&self.station, what, pred).await
    }

    async fn mode_changed_after(&self, mark: usize, mode: &str) -> Value {
        self.csms
            .wait_for_call_after(
                mark,
                "TransactionEvent",
                |p| {
                    p["triggerReason"] == "OperationModeChanged"
                        && p["transactionInfo"]["operationMode"] == mode
                },
                STEP,
            )
            .await
            .unwrap_or_else(|_| panic!("no OperationModeChanged to {mode}"))
    }
}

fn evse(snapshot: &Snapshot2) -> &kirby_ocpp_core::station2::EvseSnapshot {
    snapshot.evse(1).expect("EVSE 1")
}

/// The value of `measurand` in the meter values of an event.
fn sampled(event: &Value, measurand: &str) -> Option<f64> {
    event["meterValue"]
        .as_array()?
        .iter()
        .flat_map(|value| value["sampledValue"].as_array().into_iter().flatten())
        .find(|sample| sample["measurand"] == measurand)?
        .get("value")?
        .as_f64()
}

#[tokio::test]
async fn a_central_setpoint_discharges_the_ev_down_to_its_minimum_soc() {
    let s = Session::new(ev()).await;
    let tx = s.start_bidirectional().await;
    // Q01.FR.35: the measurands of the mode come on top of SampledDataCtrlr.
    let reply = s
        .call(
            "SetVariables",
            json!({"setVariableData": [{
                "component": {"name": "V2XChargingCtrlr", "evse": {"id": 1}},
                "variable": {"name": "TxUpdatedMeasurands", "instance": "CentralSetpoint"},
                "attributeValue":
                    "Energy.Active.Export.Register,Power.Active.Export,Energy.Active.Import.Register",
            }]}),
        )
        .await;
    assert_eq!(
        reply["setVariableResult"][0]["attributeStatus"], "Accepted",
        "{reply}"
    );
    let mark = s.csms.mark();
    let reply = s.set_profile(1, &setpoint_profile(1, &tx, -36_000.0)).await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    // K01.FR.110.
    let changed = s.mode_changed_after(mark, "CentralSetpoint").await;
    assert_eq!(changed["eventType"], "Updated");
    let discharging = s
        .wait("the EV discharging", |snap| evse(snap).power_w < 0.0)
        .await;
    assert_eq!(
        evse(&discharging).operation_mode.as_deref(),
        Some("CentralSetpoint")
    );
    s.send(Command2::SampleMeter { evse: 1 }).await;
    let sample = s
        .csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["triggerReason"] == "MeterValuePeriodic",
            STEP,
        )
        .await
        .unwrap();
    assert!(
        sampled(&sample, "Energy.Active.Export.Register").is_some(),
        "{sample}"
    );
    assert!(
        sampled(&sample, "Energy.Active.Import.Register").is_some(),
        "{sample}"
    );
    // The EV stops at 18 %: 20 Wh below the start, plus what it charged before.
    let done = s
        .wait("the EV at its minimum SoC", |snap| {
            let e = evse(snap);
            e.ev_soc == Some(18) && e.power_w == 0.0 && e.export_wh > 0
        })
        .await;
    let e = evse(&done);
    let import = e.transaction.as_ref().expect("a transaction").energy_wh;
    let export = e.export_wh;
    assert!(
        export + 1 >= import + 20 && export <= import + 21,
        "export {export} Wh, import {import} Wh"
    );
    s.stop().await;
}

#[tokio::test]
async fn the_operation_mode_changes_at_the_period_boundary() {
    let s = Session::new(ev()).await;
    let tx = s.start_bidirectional().await;
    let mark = s.csms.mark();
    let periods = json!([
        {"startPeriod": 0, "operationMode": "CentralSetpoint", "setpoint": -1000.0},
        {"startPeriod": 2, "limit": 5000.0},
    ]);
    let reply = s
        .set_profile(1, &profile(1, "TxProfile", Some(&tx), periods))
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    s.mode_changed_after(mark, "CentralSetpoint").await;
    let back = s.mode_changed_after(mark, "ChargingOnly").await;
    assert_eq!(back["transactionInfo"]["transactionId"], tx.as_str());
    let charging = s
        .wait("charging again", |snap| evse(snap).power_w > 0.0)
        .await;
    assert_eq!(
        evse(&charging).operation_mode.as_deref(),
        Some("ChargingOnly")
    );
    s.stop().await;
}

#[tokio::test]
async fn a_dynamic_setpoint_update_flips_the_sign_and_obeys_its_limits() {
    let s = Session::new(ev()).await;
    let tx = s.start_bidirectional().await;
    let mut dynamic = setpoint_profile(5, &tx, 3000.0);
    dynamic["chargingProfileKind"] = json!("Dynamic");
    dynamic["chargingSchedule"][0]
        .as_object_mut()
        .unwrap()
        .remove("startSchedule");
    let reply = s.set_profile(1, &dynamic).await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    s.wait("charging at the setpoint", |snap| {
        (evse(snap).power_w - 3000.0).abs() < 1.0
    })
    .await;
    // Q04: the CSMS moves the setpoint below 0.
    let reply = s
        .call(
            "UpdateDynamicSchedule",
            json!({"chargingProfileId": 5, "scheduleUpdate": {"setpoint": -2000.0}}),
        )
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    s.wait("discharging at the setpoint", |snap| {
        (evse(snap).power_w + 2000.0).abs() < 1.0
    })
    .await;
    // V2X.05: a setpoint outside dischargeLimit to limit is refused.
    let reply = s
        .call(
            "UpdateDynamicSchedule",
            json!({"chargingProfileId": 5, "scheduleUpdate": {"dischargeLimit": -1000.0}}),
        )
        .await;
    assert_eq!(reply["status"], "Rejected");
    assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidSchedule");
    let reply = s
        .call(
            "UpdateDynamicSchedule",
            json!({"chargingProfileId": 5, "scheduleUpdate": {"setpoint_L2": -1000.0}}),
        )
        .await;
    assert_eq!(reply["statusInfo"]["reasonCode"], "UnsupportedParam");
    s.stop().await;
}

#[tokio::test]
async fn the_max_profile_caps_the_discharge_and_the_composite_shows_the_setpoint() {
    let s = Session::new(ev()).await;
    let tx = s.start_bidirectional().await;
    let cap = profile(
        2,
        "ChargingStationMaxProfile",
        None,
        json!([{"startPeriod": 0, "limit": 30_000.0, "dischargeLimit": -2000.0}]),
    );
    assert_eq!(s.set_profile(0, &cap).await["status"], "Accepted");
    let reply = s.set_profile(1, &setpoint_profile(1, &tx, -36_000.0)).await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    s.wait("discharging at the cap", |snap| {
        (evse(snap).power_w + 2000.0).abs() < 1.0
    })
    .await;
    let reply = s
        .call(
            "GetCompositeSchedule",
            json!({"evseId": 1, "duration": 60, "chargingRateUnit": "W"}),
        )
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    let period = &reply["schedule"]["chargingSchedulePeriod"][0];
    assert_eq!(period["operationMode"], "CentralSetpoint", "{reply}");
    assert_eq!(period["setpoint"], -2000.0, "{reply}");
    assert_eq!(period["dischargeLimit"], -2000.0, "{reply}");
    assert_eq!(period["limit"], 30_000.0, "{reply}");
    s.stop().await;
}

#[tokio::test]
async fn priority_charging_never_discharges() {
    let s = Session::new(ev()).await;
    let tx = s.start_bidirectional().await;
    let priority = profile(
        3,
        "PriorityCharging",
        None,
        json!([{"startPeriod": 0, "limit": 11_000.0}]),
    );
    assert_eq!(s.set_profile(1, &priority).await["status"], "Accepted");
    let reply = s.set_profile(1, &setpoint_profile(1, &tx, -36_000.0)).await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    s.wait("discharging", |snap| evse(snap).power_w < 0.0).await;
    let reply = s
        .call(
            "UsePriorityCharging",
            json!({"transactionId": tx, "activate": true}),
        )
        .await;
    assert_eq!(reply["status"], "Accepted", "{reply}");
    let charging = s
        .wait("charging with priority", |snap| evse(snap).power_w > 0.0)
        .await;
    assert_eq!(
        evse(&charging).operation_mode.as_deref(),
        Some("ChargingOnly")
    );
    s.stop().await;
}

#[tokio::test]
async fn unknown_transactions_and_afrr_signals_are_rejected() {
    let s = Session::new(ev()).await;
    let reply = s
        .call(
            "NotifyAllowedEnergyTransfer",
            json!({"transactionId": "nope", "allowedEnergyTransfer": ["AC_BPT"]}),
        )
        .await;
    assert_eq!(reply["status"], "Rejected");
    assert_eq!(reply["statusInfo"]["reasonCode"], "TxNotFound");
    // Q08.FR.11: no LocalFrequency period with a v2xSignalWattCurve is active.
    let reply = s
        .call("AFRRSignal", json!({"timestamp": now_text(), "signal": 1}))
        .await;
    assert_eq!(reply["status"], "Rejected");
    assert_eq!(reply["statusInfo"]["reasonCode"], "NoSignalWattCurve");
    // The V2X variables of an EVSE.
    let reply = s
        .call(
            "GetVariables",
            json!({"getVariableData": [
                {"component": {"name": "V2XChargingCtrlr", "evse": {"id": 1}},
                 "variable": {"name": "SupportedOperationModes"}},
                {"component": {"name": "V2XChargingCtrlr", "evse": {"id": 1}},
                 "variable": {"name": "Enabled"}},
                {"component": {"name": "V2XChargingCtrlr"},
                 "variable": {"name": "Enabled"}},
            ]}),
        )
        .await;
    let results = &reply["getVariableResult"];
    assert_eq!(
        results[0]["attributeValue"],
        "ChargingOnly,CentralSetpoint,CentralFrequency,ExternalSetpoint,ExternalLimits,Idle"
    );
    assert_eq!(results[1]["attributeValue"], "false");
    assert_eq!(results[2]["attributeStatus"], "UnknownComponent");
    s.stop().await;
}

#[tokio::test]
async fn v2x_is_enabled_per_evse() {
    let s = Session::new(ev()).await;
    s.set_variable(
        json!({"name": "V2XChargingCtrlr", "evse": {"id": 1}}),
        "Enabled",
        "true",
    )
    .await;
    let reply = s
        .call(
            "GetVariables",
            json!({"getVariableData": [
                {"component": {"name": "V2XChargingCtrlr", "evse": {"id": 1}},
                 "variable": {"name": "Enabled"}},
            ]}),
        )
        .await;
    assert_eq!(reply["getVariableResult"][0]["attributeValue"], "true");
    // Without a transaction, V2XChargingCtrlr.Enabled decides K01.FR.116.
    let idle = profile(
        4,
        "TxDefaultProfile",
        None,
        json!([{"startPeriod": 0, "operationMode": "Idle"}]),
    );
    assert_eq!(s.set_profile(1, &idle).await["status"], "Accepted");
    s.set_variable(
        json!({"name": "V2XChargingCtrlr", "evse": {"id": 1}}),
        "Enabled",
        "false",
    )
    .await;
    let reply = s.set_profile(1, &idle).await;
    assert_eq!(reply["statusInfo"]["reasonCode"], "InvalidOperationMode");
    s.stop().await;
}

#[tokio::test]
async fn an_allowed_list_sent_before_the_token_goes_into_the_first_needs() {
    let s = Session::new(ev()).await;
    s.set_variable(json!({"name": "ISO15118Ctrlr"}), "Enabled", "true")
        .await;
    s.set_variable(
        json!({"name": "V2XChargingCtrlr", "evse": {"id": 1}}),
        "Enabled",
        "true",
    )
    .await;
    s.set_variable(json!({"name": "TxCtrlr"}), "TxStartPoint", "EVConnected")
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
    let tx = s.transaction_id();
    // Q02: the CSMS allows bidirectional transfer for the transaction before the driver
    // authorizes; the needs that follow the token ask for it.
    let reply = s
        .call(
            "NotifyAllowedEnergyTransfer",
            json!({"transactionId": tx, "allowedEnergyTransfer": ["AC_three_phase", "AC_BPT"]}),
        )
        .await;
    assert_eq!(reply["status"], "Accepted");
    s.send(Command2::PresentToken {
        evse: Some(1),
        id_token: "TAG".to_owned(),
        token_type: IdTokenType::Central,
    })
    .await;
    let needs = s
        .csms
        .wait_for_call_after(mark, NEEDS, |_| true, STEP)
        .await
        .unwrap();
    assert_eq!(needs["chargingNeeds"]["requestedEnergyTransfer"], "AC_BPT");
    s.stop().await;
}

#[tokio::test]
async fn a_bidirectional_default_profile_charges_a_transaction_without_bpt() {
    let s = Session::new(ev()).await;
    s.set_variable(
        json!({"name": "V2XChargingCtrlr", "evse": {"id": 1}}),
        "Enabled",
        "true",
    )
    .await;
    // Admitted without a transaction (V2XChargingCtrlr.Enabled decides K01.FR.116).
    let idle = profile(
        4,
        "TxDefaultProfile",
        None,
        json!([{"startPeriod": 0, "operationMode": "Idle"}]),
    );
    assert_eq!(s.set_profile(1, &idle).await["status"], "Accepted");
    // ISO 15118 is off: the transaction never negotiates bidirectional power transfer, so
    // Idle does not apply to it and it charges as ChargingOnly.
    let mark = s.csms.mark();
    s.send(Command2::PlugIn { evse: 1 }).await;
    s.send(Command2::PresentToken {
        evse: Some(1),
        id_token: "TAG".to_owned(),
        token_type: IdTokenType::Central,
    })
    .await;
    let charging = s
        .wait("charging under the Idle default", |snap| {
            evse(snap).power_w > 0.0
        })
        .await;
    assert_ne!(evse(&charging).operation_mode.as_deref(), Some("Idle"));
    s.send(Command2::Heartbeat).await;
    s.send(Command2::Heartbeat).await;
    assert!(
        s.csms
            .calls_since(mark)
            .iter()
            .all(|call| call.payload["triggerReason"] != "OperationModeChanged")
    );
    s.stop().await;
}
