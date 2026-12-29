//! OCPP 2.1 network slot writes on a disposable profile 2 connection.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsHandle, CsmsServer, Frame, SecurityProfile, SubprotocolPolicy};
use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::ocpp::frame::REDACTED;
use kirby_ocpp_core::scenario::{ScenarioReport, StepStatus};
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Station2, Station2Handle, StationConfig, SystemClock};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::network_security_tests::{auth_fixture, load, secondary};
use super::{Action, Script, run};

const STATION: &str = "CP-1";
const BOUND: Duration = Duration::from_secs(20);
const ADD: &str = "TC_B_105_CS.toml";
const PRIORITY: &str = "TC_B_107_CS.toml";

#[derive(Clone, Copy)]
enum Probe {
    Normal,
    Limits(&'static str, &'static str),
    WrongPriority,
    RefusePassword,
    AdmitFirstAttempt,
    WrongReason,
}

async fn reply(station: &Station2Handle, action: &str, payload: Value) {
    station
        .send(Command2::ArmScriptedReply {
            reply: ScriptedReply {
                tag: 1,
                action: action.to_owned(),
                answer: ScriptedAnswer::Result { payload },
                remaining: 1,
                delay_ms: 0,
            },
        })
        .await
        .unwrap();
}

fn setup_reply(priority: &str, read: &str, write: &str) -> Value {
    // Return the requested fields in a different order.
    json!({"getVariableResult": [
        {"component":{"name":"DeviceDataCtrlr"}, "variable":{"name":"ItemsPerMessage","instance":"SetVariables"}, "attributeStatus":"Accepted", "attributeValue":write},
        {"component":{"name":"DeviceDataCtrlr"}, "variable":{"name":"ItemsPerMessage","instance":"GetVariables"}, "attributeStatus":"Accepted", "attributeValue":read},
        {"component":{"name":"SecurityCtrlr"}, "variable":{"name":"SecurityProfile"}, "attributeStatus":"Accepted", "attributeValue":"2"},
        {"component":{"name":"OCPPCommCtrlr"}, "variable":{"name":"ActiveNetworkProfile"}, "attributeStatus":"Accepted", "attributeValue":"0"},
        {"component":{"name":"OCPPCommCtrlr"}, "variable":{"name":"NetworkConfigurationPriority"}, "attributeStatus":"Accepted", "attributeValue":priority},
    ]})
}

async fn prepare(station: &Station2Handle, script: &mut Script, probe: Probe) {
    let rows = script
        .steps
        .iter_mut()
        .find_map(|step| match &mut step.action {
            Action::Call { call, payload, .. } if call == "SetVariables" => {
                payload["setVariableData"].as_array_mut()
            }
            _ => None,
        })
        .unwrap();
    match probe {
        Probe::Normal => {}
        Probe::Limits(read, write) => {
            reply(station, "GetVariables", setup_reply("0", read, write)).await;
        }
        Probe::WrongPriority => {
            reply(station, "GetVariables", setup_reply("0,1", "100", "100")).await;
        }
        Probe::AdmitFirstAttempt => {
            // Make the initial slot valid so the station admits it on the first attempt.
            let url = rows
                .iter_mut()
                .find(|row| row["variable"]["name"] == "OcppCsmsUrl")
                .unwrap();
            let secure = url["attributeValue"]
                .as_str()
                .unwrap()
                .replacen("ws:", "wss:", 1);
            url["attributeValue"] = json!(secure);
        }
        Probe::RefusePassword | Probe::WrongReason => {
            let results = rows
                .iter()
                .rev()
                .map(|row| {
                    let refuse = matches!(probe, Probe::RefusePassword)
                        && row["variable"]["name"] == "BasicAuthPassword";
                    json!({"component":row["component"], "variable":row["variable"],
                           "attributeStatus":if refuse { "Rejected" } else { "Accepted" }})
                })
                .collect::<Vec<_>>();
            reply(
                station,
                "SetVariables",
                json!({"setVariableResult":results}),
            )
            .await;
            if matches!(probe, Probe::WrongReason) {
                reply(station, "SetVariables", json!({"setVariableResult":[{
                    "component":{"name":"OCPPCommCtrlr"},
                    "variable":{"name":"NetworkConfigurationPriority"},
                    "attributeStatus":"Rejected", "attributeStatusInfo":{"reasonCode":"ReadOnly"}
                }]})).await;
            }
        }
    }
}

fn assert_masked(rows: &[Value]) {
    let password = rows
        .iter()
        .find(|row| row["variable"]["name"] == "BasicAuthPassword")
        .unwrap();
    assert!(matches!(
        password["attributeValue"].as_str(),
        Some(REDACTED)
    ));
}

fn writes(csms: &CsmsHandle) -> Vec<Vec<Value>> {
    csms.history(STATION)
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.frame {
            Frame::Call {
                action, payload, ..
            } if action == "SetVariables" => payload["setVariableData"].as_array().cloned(),
            _ => None,
        })
        .collect()
}

fn check_failure(report: &ScenarioReport, rows: &[Vec<Value>], probe: Probe) {
    let failed = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)))
        .unwrap();
    assert!(!report.passed);
    match probe {
        Probe::Limits(..) | Probe::WrongPriority => {
            assert_eq!(rows.len(), 0);
            assert_eq!(failed.index, 1);
        }
        Probe::RefusePassword => {
            assert_eq!(rows.len(), 1);
            let params = failed.detail.params.as_ref().unwrap();
            assert_masked(params["payload"]["setVariableData"].as_array().unwrap());
        }
        Probe::AdmitFirstAttempt | Probe::WrongReason => {
            assert_eq!(rows.len(), 3);
            let actual = failed.detail.actual.as_deref().unwrap();
            assert!(actual.contains(if matches!(probe, Probe::WrongReason) {
                "ReadOnly"
            } else {
                "Accepted"
            }));
            assert_eq!(rows[2][0]["attributeValue"], "0");
            assert_eq!(report.steps.last().unwrap().status, StepStatus::Passed);
        }
        Probe::Normal => unreachable!(),
    }
}

pub(super) async fn listener(
    script: &Script,
) -> (CsmsHandle, StationConfig, tempfile::NamedTempFile, String) {
    let (mut server, root) = secondary();
    server.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
    server.security.profile = SecurityProfile::BasicAuthTls;
    let password = auth_fixture::test_password();
    server
        .security
        .keys
        .insert(STATION.to_owned(), password.clone());
    let csms = CsmsServer::start(server).await.unwrap();

    let mut url = url::Url::parse(&format!("{}/ocpp", csms.url())).unwrap();
    url.set_username(STATION).unwrap();
    url.set_password(Some(&password)).unwrap();
    let mut config = StationConfig::new(url.as_str())
        .with_charge_point_id(STATION)
        .without_persistence();
    config.protocol = script.protocol;
    script
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.bootstrap_basic_auth = true;
    let ca = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(ca.path(), root).unwrap();
    config.tls.ca_file = Some(ca.path().to_owned());
    config.validate().unwrap();
    (csms, config, ca, password)
}

async fn check(case: &str, probe: Probe, pass: bool) {
    let mut script = load("v21", case);
    let (csms, config, _ca, password) = listener(&script).await;
    let port = csms.local_addr().port();
    script
        .set_var("spare_port", json!(port), &port.to_string())
        .unwrap();
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();
    let session = csms.connected_session(STATION).unwrap();
    prepare(&station, &mut script, probe).await;
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + BOUND).await;
    let rows = writes(&csms);
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    assert_eq!(csms.connected_session(STATION), Some(session));
    let snapshot = station.snapshot();
    assert_eq!(snapshot.security_profile, 2);
    assert_eq!(snapshot.network.active_slot, 0);
    assert_eq!(snapshot.network.priority, [0]);
    if let Some(batch) = rows.first() {
        assert_masked(batch);
    }
    if pass {
        for step in &report.steps {
            assert_eq!(step.status, StepStatus::Passed, "{case} {}", step.name);
        }
        assert!(report.passed);
        let spare = snapshot
            .network
            .profiles
            .iter()
            .find(|p| p.slot == 1)
            .unwrap();
        assert!(spare.has_password);
        assert_eq!(spare.security_profile, 2);
        assert_eq!(spare.url, format!("{}/ocpp", csms.url()));
        if case == ADD {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].len(), 10);
            assert_eq!(spare.identity.as_deref(), Some(STATION));
        } else {
            assert_eq!(rows.len(), 5);
            assert_eq!(rows[0].len(), 9);
            assert_eq!(rows[1][0]["attributeValue"], "0,1");
            assert_eq!(rows[2][0]["attributeValue"], spare.url);
            assert_eq!(rows[3][0]["attributeValue"], "0,1");
            assert_eq!(rows[4][0]["attributeValue"], "0");
        }
    } else {
        check_failure(&report, &rows, probe);
    }
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn network_slot_writes_check_the_limits_and_each_result() {
    for (case, minimum, short) in [(ADD, "10", "9"), (PRIORITY, "9", "8")] {
        for (probe, pass) in [
            (Probe::Normal, true),
            (Probe::Limits("9", minimum), true),
            (Probe::Limits("9", short), false),
            (Probe::Limits("8", minimum), false),
            (Probe::WrongPriority, false),
            (Probe::RefusePassword, false),
        ] {
            timeout(BOUND, check(case, probe, pass)).await.unwrap();
        }
    }
}

#[tokio::test]
async fn priority_is_restored_even_if_the_first_admission_check_fails() {
    for probe in [Probe::AdmitFirstAttempt, Probe::WrongReason] {
        timeout(BOUND, check(PRIORITY, probe, false)).await.unwrap();
    }
}
