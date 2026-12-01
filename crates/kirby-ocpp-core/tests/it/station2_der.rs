//! OCPP 2.1 DER control (R04, R05, R01.FR.03) over the station's WebSocket: the CSMS sets,
//! reads and clears controls, scheduled controls report their start and end, controls survive
//! a restart, and the `der_alarm` command reports simulated grid events.

use std::path::Path;
use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use kirby_ocpp_core::error::StationError;
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use kirby_ocpp_core::scenario::{Action, Action2, Scenario};
use kirby_ocpp_core::{Command2, Outcome2, Station2, Station2Handle, SystemClock};
use kirby_ocpp_testkit::{MockCsms, Reply};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_persistence::config;
use super::station2_support::{STEP, wait_booted, wait_snapshot};
use super::station2_transactions::{call, stop};
use super::station21::v21_csms;

/// A 2.1 mock CSMS that answers the DER notifications.
async fn csms() -> MockCsms {
    let csms = v21_csms().await;
    for action in ["NotifyDERStartStop", "NotifyDERAlarm", "ReportDERControl"] {
        csms.respond(action, |_| Reply::Result(json!({})));
    }
    csms
}

/// A booted station of `protocol` with its state in `dir` and the system clock.
async fn boot(csms: &MockCsms, dir: &Path, protocol: Protocol) -> (Station2Handle, JoinHandle<()>) {
    let mut config = config(csms, dir);
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    timeout(STEP, station.connect())
        .await
        .expect("connect in time")
        .expect("connect");
    wait_booted(&station).await;
    (station, task)
}

fn droop(id: &str, default: bool, priority: u32, window: Option<(i64, u32)>) -> Value {
    let mut body = json!({"priority": priority, "overFreq": 50.5, "underFreq": 49.5,
        "overDroop": 0.05, "underDroop": 0.05, "responseTime": 10});
    if let Some((start_ms, duration)) = window {
        body["startTime"] = json!(Utc::now() + TimeDelta::milliseconds(start_ms));
        body["duration"] = json!(duration);
    }
    json!({"isDefault": default, "controlId": id, "controlType": "FreqDroop", "freqDroop": body})
}

fn limit_max_discharge(id: &str) -> Value {
    json!({"isDefault": true, "controlId": id, "controlType": "LimitMaxDischarge",
        "limitMaxDischarge": {"priority": 1, "pctMaxDischargePower": 50}})
}

async fn set(csms: &MockCsms, request: Value) -> Value {
    call(csms, "SetDERControl", request).await
}

/// Every CALL the CSMS received is valid against the 2.1 request schemas.
fn assert_calls_valid(csms: &MockCsms) {
    let registry = SchemaRegistry::for_protocol(Protocol::V21).expect("schemas");
    for received in csms.calls_since(0) {
        registry
            .validate_request(&received.action, &received.payload)
            .unwrap_or_else(|error| panic!("{} is invalid: {error}", received.action));
    }
}

/// Waits for a `NotifyDERStartStop` of `control_id` with `started`.
async fn start_stop(csms: &MockCsms, control_id: &str, started: bool) -> Value {
    csms.wait_for_call_after(
        0,
        "NotifyDERStartStop",
        |p| p["controlId"] == control_id && p["started"] == started,
        STEP,
    )
    .await
    .unwrap_or_else(|error| panic!("NotifyDERStartStop {control_id} {started}: {error}"))
}

#[tokio::test]
async fn set_get_and_clear_follow_r04() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;

    // FR.44: clearing nothing is accepted (TC_R_107 starts so).
    let answer = call(&csms, "ClearDERControl", json!({"isDefault": true})).await;
    assert_eq!(answer["status"], "Accepted");
    // FR.02, FR.01, FR.15, FR.05.
    assert_eq!(
        set(&csms, droop("droop", true, 6, None)).await["status"],
        "Accepted"
    );
    let volt_var = json!({"isDefault": true, "controlId": "vv", "controlType": "VoltVar",
        "curve": {"priority": 1, "yUnit": "PctMaxVar", "curveData": [{"x": 1, "y": 2}]}});
    assert_eq!(set(&csms, volt_var).await["status"], "NotSupported");
    let service = json!({"isDefault": false, "controlId": "es", "controlType": "EnterService",
        "enterService": {"priority": 1, "highVoltage": 250, "lowVoltage": 210,
            "highFreq": 50.5, "lowFreq": 49.5}});
    assert_eq!(set(&csms, service).await["status"], "Rejected");
    let watt = json!({"isDefault": false, "controlId": "fw", "controlType": "FreqWatt",
        "curve": {"priority": 4, "yUnit": "PctMaxW", "startTime": Utc::now() + TimeDelta::hours(1),
            "duration": 900, "curveData": [{"x": 49, "y": 75}, {"x": 51, "y": 100}]}});
    assert_eq!(set(&csms, watt).await["status"], "Accepted");
    // FR.03: a lower priority value supersedes the stored default.
    let answer = set(&csms, droop("droop-2", true, 2, None)).await;
    assert_eq!(answer["status"], "Accepted");
    assert_eq!(answer["supersededIds"], json!(["droop"]));

    // FR.37 and FR.31: the defaults, reported with the request id.
    let mark = csms.mark();
    let answer = call(
        &csms,
        "GetDERControl",
        json!({"requestId": 42, "isDefault": true}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted");
    let report = csms
        .wait_for_call_after(mark, "ReportDERControl", |_| true, STEP)
        .await
        .expect("ReportDERControl follows");
    assert_eq!(report["requestId"], 42);
    assert!(report.get("tbc").is_none());
    let ids: Vec<&str> = report["freqDroop"]
        .as_array()
        .expect("freqDroop entries")
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(ids, ["droop", "droop-2"]);
    assert_eq!(report["freqDroop"][0]["isSuperseded"], true);
    assert_eq!(report["freqDroop"][1]["freqDroop"]["priority"], 2);
    assert!(report.get("curve").is_none());
    // FR.34, FR.36, FR.35, FR.30.
    let get = |filter: Value| call(&csms, "GetDERControl", filter);
    let answer = get(json!({"requestId": 1, "controlType": "FreqWatt"})).await;
    assert_eq!(answer["status"], "Accepted");
    let answer = get(json!({"requestId": 2, "controlType": "VoltVar"})).await;
    assert_eq!(answer["status"], "NotSupported");
    let answer = get(json!({"requestId": 3, "controlId": "nope"})).await;
    assert_eq!(answer["status"], "NotFound");
    let answer = get(json!({"requestId": 4, "isDefault": true, "controlId": "fw"})).await;
    assert_eq!(answer["status"], "NotFound");

    let snapshot = wait_snapshot(&station, "three controls", |s| s.der_controls.len() == 3).await;
    let active: Vec<&str> = snapshot
        .der_controls
        .iter()
        .filter(|control| control.active)
        .map(|control| control.id.as_str())
        .collect();
    assert_eq!(active, ["droop-2"]);

    // FR.45, FR.42, FR.46, FR.43.
    let clear = |request: Value| call(&csms, "ClearDERControl", request);
    let answer = clear(json!({"isDefault": false, "controlType": "FreqWatt"})).await;
    assert_eq!(answer["status"], "Accepted");
    let answer = clear(json!({"isDefault": false, "controlId": "droop"})).await;
    assert_eq!(answer["status"], "NotFound");
    let answer = clear(json!({"isDefault": true, "controlId": "droop"})).await;
    assert_eq!(answer["status"], "Accepted");
    let answer = clear(json!({"isDefault": true, "controlType": "VoltVar"})).await;
    assert_eq!(answer["status"], "NotSupported");
    let answer = get(json!({"requestId": 5, "isDefault": false})).await;
    assert_eq!(answer["status"], "NotFound");
    wait_snapshot(&station, "one control left", |s| s.der_controls.len() == 1).await;

    assert_calls_valid(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn scheduled_controls_report_start_supersede_and_end() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;

    // FR.20: a control whose start time has come starts at once.
    assert_eq!(
        set(&csms, droop("long", false, 5, Some((0, 3)))).await["status"],
        "Accepted"
    );
    let started = start_stop(&csms, "long", true).await;
    assert!(started.get("supersededIds").is_none());
    // FR.07: a lower priority value waits for its start, then supersedes the running one.
    let answer = set(&csms, droop("short", false, 2, Some((600, 1)))).await;
    assert_eq!(answer["status"], "Accepted");
    assert!(answer.get("supersededIds").is_none());
    let started = start_stop(&csms, "short", true).await;
    assert_eq!(started["supersededIds"], json!(["long"]));
    // FR.22 and FR.10: the end is reported and the control deleted; the superseded one ends
    // without a notification.
    start_stop(&csms, "short", false).await;
    wait_snapshot(&station, "both controls deleted", |s| {
        s.der_controls.is_empty()
    })
    .await;
    let notes: Vec<Value> = csms
        .calls_since(0)
        .into_iter()
        .filter(|call| call.action == "NotifyDERStartStop")
        .map(|call| call.payload)
        .collect();
    assert_eq!(notes.len(), 3, "{notes:?}");

    assert_calls_valid(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn controls_survive_a_restart() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    set(&csms, droop("kept", true, 3, None)).await;
    set(&csms, limit_max_discharge("discharge")).await;
    stop(&station, task).await;

    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let snapshot =
        wait_snapshot(&station, "restored controls", |s| s.der_controls.len() == 2).await;
    assert_eq!(snapshot.der_controls[0].id, "kept");
    let mark = csms.mark();
    let answer = call(&csms, "GetDERControl", json!({"requestId": 9})).await;
    assert_eq!(answer["status"], "Accepted");
    let report = csms
        .wait_for_call_after(mark, "ReportDERControl", |_| true, STEP)
        .await
        .expect("ReportDERControl follows");
    assert_eq!(report["freqDroop"][0]["id"], "kept");
    assert_eq!(report["limitMaxDischarge"][0]["id"], "discharge");
    stop(&station, task).await;

    // A 2.0.1 station on the same files neither reads nor answers DER control.
    let csms201 = super::station2_support::v201_csms().await;
    let (station, task) = boot(&csms201, dir.path(), Protocol::V201).await;
    assert_eq!(station.snapshot().der_controls.len(), 0);
    stop(&station, task).await;
}

#[tokio::test]
async fn der_alarms_take_over_and_end() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let alarm = |control_type: &str, fault: &str, ended: bool| Command2::DerAlarm {
        control_type: control_type.to_owned(),
        grid_event_fault: fault.to_owned(),
        ended,
        extra_info: Some("simulated".to_owned()),
    };
    let send = |command: Command2| {
        let station = station.clone();
        async move {
            timeout(STEP, station.send(command))
                .await
                .expect("the command completes")
        }
    };
    // Refused while no control of the type is active.
    let refused = send(alarm("FreqDroop", "UnderFrequency", false)).await;
    assert!(
        matches!(refused, Err(StationError::InvalidState { .. })),
        "{refused:?}"
    );
    set(&csms, droop("droop", true, 1, None)).await;
    set(&csms, limit_max_discharge("discharge")).await;

    // R05.FR.01.
    let outcome = send(alarm("FreqDroop", "UnderFrequency", false)).await;
    assert!(
        matches!(outcome, Ok(Outcome2::Response { .. })),
        "{outcome:?}"
    );
    let first = csms
        .wait_for_call_after(0, "NotifyDERAlarm", |_| true, STEP)
        .await
        .expect("NotifyDERAlarm");
    assert_eq!(first["controlType"], "FreqDroop");
    assert_eq!(first["gridEventFault"], "UnderFrequency");
    assert_eq!(first["extraInfo"], "simulated");
    assert!(first.get("alarmEnded").is_none());
    let snapshot = wait_snapshot(&station, "the alarm", |s| s.der_alarm.is_some()).await;
    assert_eq!(
        snapshot.der_alarm.map(|a| a.control_type),
        Some("FreqDroop".to_owned())
    );

    // R05.FR.03/04: another control takes over; the first alarm is not ended.
    send(alarm("LimitMaxDischarge", "OverCurrent", false))
        .await
        .expect("takeover");
    let refused = send(alarm("FreqDroop", "UnderFrequency", true)).await;
    assert!(
        matches!(refused, Err(StationError::InvalidState { .. })),
        "{refused:?}"
    );
    // R05.FR.02.
    send(alarm("LimitMaxDischarge", "OverCurrent", true))
        .await
        .expect("end");
    let alarms: Vec<Value> = csms
        .calls_since(0)
        .into_iter()
        .filter(|call| call.action == "NotifyDERAlarm")
        .map(|call| call.payload)
        .collect();
    assert_eq!(alarms.len(), 3);
    assert_eq!(alarms[1]["controlType"], "LimitMaxDischarge");
    assert!(alarms[1].get("alarmEnded").is_none());
    assert_eq!(alarms[2]["alarmEnded"], true);
    wait_snapshot(&station, "no alarm", |s| s.der_alarm.is_none()).await;
    // Bad values are refused before anything is sent.
    let refused = send(alarm("FreqDroop", "Earthquake", false)).await;
    assert!(
        matches!(refused, Err(StationError::InvalidArgument(_))),
        "{refused:?}"
    );

    assert_calls_valid(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn a_2_0_1_station_has_no_der_control() {
    let csms = super::station2_support::v201_csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V201).await;
    let refused = timeout(
        STEP,
        station.send(Command2::DerAlarm {
            control_type: "FreqDroop".to_owned(),
            grid_event_fault: "OverFrequency".to_owned(),
            ended: false,
            extra_info: None,
        }),
    )
    .await
    .expect("the command completes");
    assert!(
        matches!(refused, Err(StationError::InvalidArgument(_))),
        "{refused:?}"
    );
    stop(&station, task).await;
}

fn parse(version: &str, body: &str) -> Result<Scenario, String> {
    Scenario::from_toml(&format!(
        "name = \"t\"\nocpp_version = \"{version}\"\n{body}"
    ))
    .map_err(|e| e.to_string())
}

#[test]
fn the_der_alarm_step_is_2_1_only_and_checks_its_values() {
    let step = "[[steps]]\naction = \"der_alarm\"\ncontrol_type = \"FreqDroop\"\ngrid_event_fault = \"OverFrequency\"\n";
    let scenario = parse("2.1", step).expect("a 2.1 step");
    assert!(matches!(
        &scenario.steps[0].action,
        Action::V201(action) if matches!(**action, Action2::DerAlarm { ended: false, .. })
    ));
    let error = parse("2.0.1", step).expect_err("2.1 only");
    assert!(
        error.contains("not available for OCPP 2.0.1") && error.contains("2.1"),
        "{error}"
    );
    let error = parse(
        "2.1",
        "[[steps]]\naction = \"der_alarm\"\ncontrol_type = \"FreqDrop\"\ngrid_event_fault = \"OverFrequency\"\n",
    )
    .expect_err("unknown type");
    assert!(error.contains("FreqDroop"), "{error}");
    let error = parse(
        "2.1",
        "[[steps]]\naction = \"der_alarm\"\ncontrol_type = \"FreqDroop\"\ngrid_event_fault = \"Quake\"\n",
    )
    .expect_err("unknown fault");
    assert!(error.contains("grid_event_fault"), "{error}");
}
