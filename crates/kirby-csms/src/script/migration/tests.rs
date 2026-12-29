use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsHandle, Frame, ProfileRoute, Protocol};
use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::scenario::StepStatus;
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Station2, Station2Handle, SystemClock};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{ACTIVE, ATTEMPTS, MINIMUM, Mode, PRIORITY};
use crate::script::network_profile_tests::listener;
use crate::script::network_security_tests::load;
use crate::script::{Action, Script, run};

const STATION: &str = "CP-1";
const BOUND: Duration = Duration::from_secs(15);

fn script(edition: &str, mode: Mode) -> Script {
    let file = match mode {
        Mode::Migrate => "TC_B_45_CS.toml",
        Mode::Fallback => "TC_B_46_CS.toml",
        Mode::Cycle => "TC_B_49_CS.toml",
    };
    let script = load(edition, file);
    assert!(matches!(
        script.steps.last().unwrap().action,
        Action::CheckProfileSwitch { mode: selected, timeout_ms: 60_000, .. } if selected == mode
    ));
    script
}

#[test]
fn profile_switch_requires_a_station_a_known_mode_and_a_bounded_timeout() {
    let parse = |station: &str, mode: &str, wait: u64| {
        Script::from_toml(&format!(
            r#"
name = "switch"
ocpp_version = "2.0.1"
[[steps]]
action = "check_profile_switch"
station = "{station}"
mode = "{mode}"
timeout_ms = {wait}
"#
        ))
    };
    assert!(parse("", "fallback", 5000).is_err());
    assert!(parse(STATION, "unknown", 5000).is_err());
    assert!(parse(STATION, "cycle", 0).is_err());
    assert!(parse(STATION, "migrate", 86_400_001).is_err());
    assert!(parse(STATION, "migrate", 86_400_000).is_ok());
}

fn writes(csms: &CsmsHandle) -> Vec<(String, Value)> {
    csms.history(STATION)
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.frame {
            Frame::Call {
                action, payload, ..
            } if matches!(
                action.as_str(),
                "SetNetworkProfile" | "SetVariables" | "Reset"
            ) =>
            {
                Some((action, payload))
            }
            _ => None,
        })
        .collect()
}

async fn successful_switch(edition: &str, mode: Mode) {
    let script = script(edition, mode);
    let (csms, mut config, _ca, password) = listener(&script).await;
    config.reconnect.initial_delay_ms = if mode == Mode::Cycle { 1_000 } else { 50 };
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();
    let initial = csms.connected_session(STATION).unwrap();
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + BOUND).await;
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    for step in &report.steps {
        assert_eq!(
            step.status,
            StepStatus::Passed,
            "{edition} {mode:?} {}",
            step.name
        );
    }
    assert!(report.passed);
    let current = csms.connected_session(STATION).unwrap();
    assert_ne!(current, initial);
    assert_eq!(
        csms.accepted_boot(STATION, script.protocol).unwrap().0,
        current.id()
    );
    let state = station.snapshot();
    assert!(state.booted());
    assert_eq!(state.security_profile, 2);
    assert_eq!(state.network.priority, [1, 0]);
    assert_eq!(state.network.active_slot, u8::from(mode != Mode::Fallback));
    let spare = state.network.profiles.iter().find(|p| p.slot == 1).unwrap();
    assert!(!spare.has_password);
    assert_eq!(spare.url, format!("{}/ocpp-alternate", csms.url()));
    let calls = writes(&csms);
    let mut settings = Vec::new();
    for (action, payload) in &calls {
        match action.as_str() {
            "SetNetworkProfile" => {
                assert_eq!(payload["configurationSlot"], 1);
                let data = &payload["connectionData"];
                assert_eq!(data["ocppCsmsUrl"], spare.url);
                assert_eq!(data["securityProfile"], 2);
                assert_eq!(data["ocppInterface"], "Wired0");
                assert_eq!(
                    data["ocppVersion"],
                    if script.protocol == Protocol::V21 {
                        "OCPP21"
                    } else {
                        "OCPP20"
                    }
                );
                assert!(data.get("basicAuthPassword").is_none());
            }
            "SetVariables" => {
                for row in payload["setVariableData"].as_array().unwrap() {
                    settings.push((
                        row["variable"]["name"].as_str().unwrap(),
                        row["attributeValue"].as_str().unwrap(),
                    ));
                }
            }
            "Reset" => assert_eq!(payload, &json!({"type":"OnIdle"})),
            _ => unreachable!(),
        }
    }
    assert_eq!(settings.pop(), Some((PRIORITY, "1,0")));
    let expected: &[(&str, &str)] = match mode {
        Mode::Migrate => &[],
        Mode::Fallback => &[(ATTEMPTS, "2")],
        Mode::Cycle => &[
            (ATTEMPTS, "1"),
            ("RetryBackOffRepeatTimes", "0"),
            ("RetryBackOffRandomRange", "0"),
        ],
    };
    assert_eq!(settings, expected);
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn migrations_and_fallbacks_reboot_on_the_expected_slot() {
    for edition in ["v201", "v21"] {
        for mode in [Mode::Migrate, Mode::Fallback] {
            timeout(BOUND, successful_switch(edition, mode))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn a_full_cycle_retries_the_alternate_path_on_both_versions() {
    timeout(BOUND, async {
        tokio::join!(
            successful_switch("v201", Mode::Cycle),
            successful_switch("v21", Mode::Cycle)
        );
    })
    .await
    .unwrap();
}

async fn reply(station: &Station2Handle, call: &str, payload: Value) {
    station
        .send(Command2::ArmScriptedReply {
            reply: ScriptedReply {
                tag: 1,
                action: call.to_owned(),
                answer: ScriptedAnswer::Result { payload },
                remaining: 1,
                delay_ms: 0,
            },
        })
        .await
        .unwrap();
}

async fn report_value(station: &Station2Handle, name: &str, value: &str) {
    let component = if name == "SecurityProfile" {
        "SecurityCtrlr"
    } else {
        "OCPPCommCtrlr"
    };
    reply(
        station,
        "GetVariables",
        json!({"getVariableResult":[{
            "component":{"name":component}, "variable":{"name":name}, "attributeStatus":"Accepted",
            "attributeValue":value
        }]}),
    )
    .await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    WrongSlot,
    WrongPriority,
    WrongProfile,
    ExtraEvse,
    ExtraConnector,
    Occupied,
    IgnoreAttempts,
    MisreportAttempts,
    ZeroMinimum,
    WrongFinalSlot,
    RejectStatus,
}

async fn prepare(station: &Station2Handle, csms: &CsmsHandle, fault: Fault) {
    if matches!(fault, Fault::IgnoreAttempts | Fault::MisreportAttempts) {
        // Return Accepted without applying the requested two attempts.
        reply(
            station,
            "SetVariables",
            json!({"setVariableResult":[{
                "component":{"name":"OCPPCommCtrlr"}, "variable":{"name":ATTEMPTS},
                "attributeStatus":"Accepted"
            }]}),
        )
        .await;
    }
    match fault {
        Fault::WrongSlot => report_value(station, ACTIVE, "1").await,
        Fault::WrongPriority => {
            report_value(station, ACTIVE, "0").await;
            report_value(station, PRIORITY, "0,1").await;
        }
        Fault::WrongProfile
        | Fault::ExtraConnector
        | Fault::ZeroMinimum
        | Fault::WrongFinalSlot
        | Fault::MisreportAttempts => {
            report_value(station, ACTIVE, "0").await;
            report_value(station, PRIORITY, "0").await;
            if fault == Fault::WrongProfile {
                report_value(station, "SecurityProfile", "1").await;
                return;
            }
            report_value(station, "SecurityProfile", "2").await;
            if fault == Fault::ZeroMinimum {
                report_value(station, MINIMUM, "0").await;
                return;
            }
            let mut evse = json!({"id":2});
            if fault == Fault::ExtraConnector {
                evse["connectorId"] = json!(99);
            }
            reply(
                station,
                "GetVariables",
                json!({"getVariableResult":[{
                    "component":{"name":"EVSE","evse":evse},
                    "variable":{"name":"AvailabilityState"},"attributeStatus":"UnknownComponent"
                }]}),
            )
            .await;
            if fault == Fault::MisreportAttempts {
                // The readback claims two attempts. Only one will reach the listener.
                report_value(station, ATTEMPTS, "2").await;
            } else {
                report_value(station, ACTIVE, "0").await;
            }
        }
        Fault::Occupied | Fault::RejectStatus => {
            if fault == Fault::Occupied {
                station.send(Command2::PlugIn { evse: 1 }).await.unwrap();
            }
            station
                .send(Command2::StatusNotification {
                    evse: 1,
                    connector: 1,
                })
                .await
                .unwrap();
            if fault == Fault::RejectStatus {
                // The original socket has a valid status. Only reject the one after Reset.
                csms.inject(kirby_csms_core::Fault::call_error("StatusNotification"));
            }
        }
        Fault::ExtraEvse | Fault::IgnoreAttempts => {}
    }
}

async fn negative(fault: Fault, reason: &str) {
    let mode = match fault {
        Fault::IgnoreAttempts | Fault::MisreportAttempts => Mode::Fallback,
        Fault::ZeroMinimum => Mode::Cycle,
        _ => Mode::Migrate,
    };
    let script = script("v201", mode);
    let (csms, mut config, _ca, _password) = listener(&script).await;
    if fault == Fault::ExtraEvse {
        config.connector_count = 2;
    }
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();
    let initial = csms.connected_session(STATION).unwrap();
    prepare(&station, &csms, fault).await;
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + BOUND).await;
    assert!(!report.passed);
    let step = report.steps.last().unwrap();
    assert!(
        matches!(&step.status, StepStatus::Failed(s) if s.contains(reason)),
        "{:?}",
        step.status
    );
    let calls = writes(&csms);
    if fault == Fault::MisreportAttempts {
        assert_eq!(calls.last().unwrap().0, "Reset");
    } else if matches!(fault, Fault::WrongFinalSlot | Fault::RejectStatus) {
        assert_ne!(csms.connected_session(STATION), Some(initial));
        assert_eq!(station.snapshot().network.active_slot, 1);
    } else {
        assert_eq!(csms.connected_session(STATION).as_ref(), Some(&initial));
        assert_eq!(calls.len(), usize::from(fault == Fault::IgnoreAttempts));
        assert_eq!(station.snapshot().network.priority, [0]);
        drop(
            csms.watch_profile_switch(&initial, ProfileRoute::Migrate)
                .unwrap(),
        );
    }
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn profile_switch_stops_before_writing_a_slot_with_the_wrong_setup() {
    for (fault, reason) in [
        (Fault::WrongSlot, ACTIVE),
        (Fault::WrongPriority, PRIORITY),
        (Fault::WrongProfile, "SecurityProfile"),
        (Fault::ExtraEvse, "one idle EVSE"),
        (Fault::ExtraConnector, "one idle EVSE"),
        (Fault::Occupied, "one idle EVSE"),
        (Fault::IgnoreAttempts, ATTEMPTS),
        (Fault::ZeroMinimum, MINIMUM),
    ] {
        timeout(BOUND, negative(fault, reason)).await.unwrap();
    }
}

#[tokio::test]
async fn the_listener_checks_real_attempts_even_if_the_readback_matches() {
    timeout(
        BOUND,
        negative(Fault::MisreportAttempts, "wrong network profile"),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_new_session_needs_an_acknowledged_status_and_the_right_slot() {
    for (fault, reason) in [
        (Fault::WrongFinalSlot, ACTIVE),
        (Fault::RejectStatus, "status"),
    ] {
        timeout(BOUND, negative(fault, reason)).await.unwrap();
    }
}
