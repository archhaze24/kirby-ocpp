//! Run the certificate and network checks on a loopback listener with mutual TLS.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{
    CsmsConfig, CsmsHandle, CsmsServer, Direction, Fault, Frame, Reply, SubprotocolPolicy,
};
use kirby_ocpp_core::scenario::{ScenarioReport, StepStatus};
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::station2::CertificateRequestKind;
use kirby_ocpp_core::{Command2, Snapshot2, Station2, Station2Handle, StationConfig, SystemClock};
use serde_json::json;
use tokio::time::timeout;

use super::{Action, Script, run};

#[path = "../../tests/common/mtls.rs"]
pub(super) mod mtls;

pub(super) const STATION: &str = "CP-1";

fn inventory_checks() -> impl Iterator<Item = Script> {
    ["v201", "v21"].into_iter().flat_map(|set| {
        ["TC_M_09_CS", "TC_M_15_CS"].map(|case| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../../conformance/station/{set}/security/{case}.toml"
            ));
            Script::load(&path).unwrap()
        })
    })
}

#[test]
fn m09_and_m15_bind_calls_to_the_booted_connection() {
    for script in inventory_checks() {
        assert!(matches!(
            script.steps[0].action,
            Action::WaitStation {
                booted: true,
                bind_calls: true,
                ..
            }
        ));
    }
}

#[test]
fn m09_and_m15_require_the_actual_attribute_on_reads_and_writes() {
    for script in inventory_checks() {
        let mut checked = 0;
        for step in script.steps.iter().chain(&script.cleanup) {
            let Action::Call {
                call,
                payload,
                expect_payload,
                ..
            } = &step.action
            else {
                continue;
            };
            let (request, result) = match call.as_str() {
                "GetVariables" => ("getVariableData", "getVariableResult"),
                "SetVariables" => ("setVariableData", "setVariableResult"),
                _ => continue,
            };
            let mut response = json!({result: payload[request]});
            let rows = response[result].as_array_mut().unwrap();
            let count = rows.len();
            for row in rows {
                row["attributeStatus"] = json!("Accepted");
                if call == "GetVariables" {
                    row["attributeValue"] = match row["variable"]["name"].as_str().unwrap() {
                        "SecurityProfile" => json!("3"),
                        "AdditionalRootCertificateCheck" => json!("true"),
                        "SeccId" => json!("test"),
                        name => panic!("unexpected variable {name}"),
                    };
                } else {
                    row.as_object_mut().unwrap().remove("attributeValue");
                }
            }
            let expected = expect_payload.as_ref().unwrap();
            assert!(super::match_json(expected, &response));
            for i in 0..count {
                response[result][i]["attributeType"] = json!("Target");
                assert!(!super::match_json(expected, &response), "{response}");
                response[result][i]["attributeType"] = json!("Actual");
                assert!(super::match_json(expected, &response));
                checked += 1;
            }
        }
        assert_eq!(checked, if script.name == "TC_M_09_CS" { 2 } else { 3 });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setup {
    MutualTls,
    Plain,
    NoCsr,
    WrongSigningMode,
    RejectDelivery,
    RejectBatch,
    EarlyRetry,
    AcceptOnly,
    WrongNetworkReason,
    WrongNetworkPriority,
}

pub(super) fn listener(script: &Script) -> CsmsConfig {
    let mut server = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    server.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
    server
}

// Leave an earlier request in the event stream, then acknowledge the trigger
// without sending a new request. Only a fresh CSR should satisfy the script.
async fn suppress_triggered_csr(csms: &CsmsHandle, station: &Station2Handle, script: &mut Script) {
    csms.inject(Fault::reply(
        "SignCertificate",
        Reply::Result(json!({"status":"Rejected"})),
    ));
    station
        .send(Command2::RequestCertificate {
            certificate_type: CertificateRequestKind::ChargingStation,
        })
        .await
        .unwrap();
    station
        .send(Command2::ArmScriptedReply {
            reply: ScriptedReply {
                tag: 1,
                action: "TriggerMessage".to_owned(),
                answer: ScriptedAnswer::Result {
                    payload: json!({"status":"Accepted"}),
                },
                remaining: 1,
                delay_ms: 0,
            },
        })
        .await
        .unwrap();
    for step in &mut script.steps {
        if let Action::WaitCall { timeout_ms, .. } = &mut step.action {
            *timeout_ms = 250;
        }
    }
}

fn test_intervals(script: &mut Script, setup: Setup) {
    if setup == Setup::EarlyRetry {
        let step = script
            .steps
            .iter_mut()
            .find(|step| matches!(step.action, Action::ExpectNoCall { .. }))
            .unwrap();
        if let Action::ExpectNoCall { within_ms, .. } = &mut step.action {
            *within_ms = super::StepInteger::Literal(3000);
        }
    }
    if setup == Setup::AcceptOnly {
        for step in &mut script.steps {
            if let Action::WaitCall { timeout_ms, .. } = &mut step.action {
                *timeout_ms = 1500;
            }
        }
    }
}

async fn check(set: &str, case: &str, setup: Setup) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../conformance/station/{set}/security/{case}.toml"
    ));
    let mut script = Script::load(&path).unwrap();
    let mut server = listener(&script);
    let renew = matches!(case, "TC_A_11_CS" | "TC_A_12_CS" | "TC_A_23_CS");
    let sign = renew != (setup == Setup::WrongSigningMode);
    let tls =
        (setup != Setup::Plain).then(|| mtls::MutualTls::configure(&mut server, STATION, sign));
    let csms = CsmsServer::start(server).await.unwrap();
    let events = csms.subscribe();
    if case == "TC_B_112_CS" {
        let url = format!("{}/spare", csms.url());
        script.set_var("secondary_url", json!(url), &url).unwrap();
    }
    let spare = if case == "TC_A_22_CS" {
        let spare = CsmsServer::start(listener(&script)).await.unwrap();
        let url = spare.url();
        script.set_var("secondary_url", json!(url), &url).unwrap();
        Some(spare)
    } else {
        None
    };
    let mut config = StationConfig::new(csms.url())
        .with_charge_point_id(STATION)
        .without_persistence();
    config.protocol = script.protocol;
    script
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    if let Some(tls) = &tls {
        config.tls = tls.station_tls();
    }
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(Snapshot2::booted)
        .await
        .unwrap();
    prepare_station(&csms, &station, tls.as_ref(), case, setup).await;
    let original_network = station.snapshot().network.clone();
    let cursor = csms.frame_cursor();
    test_intervals(&mut script, setup);
    let session = csms.connected_session(STATION).unwrap();
    assert!(csms.accepted_boot(STATION, script.protocol).is_some());
    assert_eq!(
        station.snapshot().security_profile,
        csms.security_profile().number()
    );
    if setup == Setup::NoCsr {
        suppress_triggered_csr(&csms, &station, &mut script).await;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let report = run(&script, &csms, events, deadline).await;
    assert!(csms.scoped_rule(STATION, "SignCertificate").is_none());
    if matches!(case, "TC_A_11_CS" | "TC_A_23_CS") && setup == Setup::MutualTls {
        assert_ne!(csms.connected_session(STATION), Some(session));
        let original = tls.as_ref().unwrap().station_tls().identity_pem.unwrap();
        assert!(
            csms.session_with_certificate(STATION, script.protocol, 0, &original.chain_pem)
                .is_none()
        );
        let history = csms.history_since(STATION, None).unwrap();
        let chain = history
            .frames
            .iter()
            .find_map(|(_, entry)| match &entry.frame {
                Frame::Call {
                    action, payload, ..
                } if action == "CertificateSigned" => payload["certificateChain"].as_str(),
                _ => None,
            })
            .unwrap();
        assert!(
            csms.session_with_certificate(STATION, script.protocol, u64::MAX, chain)
                .is_none()
        );
    } else if setup == Setup::AcceptOnly {
        // The script must close the original session after the grace period.
        assert_ne!(csms.connected_session(STATION), Some(session));
    } else {
        assert_eq!(csms.connected_session(STATION), Some(session));
    }
    check_outcome(&csms, &station, &report, case, setup).await;
    if case.starts_with("TC_B_") {
        let snapshot = station.snapshot();
        assert_eq!(snapshot.security_profile, 3);
        assert_eq!(snapshot.network, original_network);
        assert_slot_writes(&csms, cursor, case, setup);
    }
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    if let Some(spare) = spare {
        assert_eq!(spare.station_counts(), (0, 0));
        spare.shutdown().await;
    }
}

async fn prepare_station(
    csms: &CsmsHandle,
    station: &Station2Handle,
    tls: Option<&mtls::MutualTls>,
    case: &str,
    setup: Setup,
) {
    if (case == "TC_B_108_CS") != (setup == Setup::WrongNetworkPriority) {
        configure_fallback(csms).await;
        station
            .watch_snapshot()
            .wait_for(|snapshot| snapshot.network.priority == [0, 1])
            .await
            .unwrap();
    }
    if setup == Setup::WrongNetworkReason {
        reject_for_another_reason(station, case).await;
    }
    if case == "TC_A_12_CS" {
        let root = tls.unwrap().root_pem();
        let reply = csms
            .call(
                STATION,
                "InstallCertificate",
                json!({
                    "certificateType":"V2GRootCertificate", "certificate":root
                }),
            )
            .await
            .unwrap();
        assert!(matches!(reply, Frame::CallResult{payload,..} if payload["status"]=="Accepted"));
        let reply = csms
            .call(
                STATION,
                "SetVariables",
                json!({
                    "setVariableData":[{"component":{"name":"ISO15118Ctrlr"},
                    "variable":{"name":"SeccId"},"attributeValue":"TEST-SECC"}]
                }),
            )
            .await
            .unwrap();
        assert!(
            matches!(reply, Frame::CallResult{payload,..} if payload["setVariableResult"][0]["attributeStatus"]=="Accepted")
        );
    }
    if matches!(
        setup,
        Setup::RejectDelivery | Setup::RejectBatch | Setup::AcceptOnly
    ) {
        let status = if setup == Setup::AcceptOnly {
            "Accepted"
        } else {
            "Rejected"
        };
        station
            .send(Command2::ArmScriptedReply {
                reply: ScriptedReply {
                    tag: 2,
                    action: "CertificateSigned".to_owned(),
                    answer: ScriptedAnswer::Result {
                        payload: json!({"status":status}),
                    },
                    remaining: if setup == Setup::RejectBatch { 3 } else { 1 },
                    delay_ms: 0,
                },
            })
            .await
            .unwrap();
    }
}

async fn configure_fallback(csms: &CsmsHandle) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/setup/v21/seed-mtls-fallback.toml");
    let mut script = Script::load(&path).unwrap();
    let url = format!("{}/fallback", csms.url());
    script.set_var("secondary_url", json!(url), &url).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let report = run(&script, csms, csms.subscribe(), deadline).await;
    assert!(report.passed, "{report:#?}");

    // A configured slot stays off limits even if it is no longer in the priority list.
    set_priority(csms, "0").await;
    let cursor = csms.frame_cursor();
    let report = run(&script, csms, csms.subscribe(), deadline).await;
    assert_failure(&report, "call", "GetVariables: payload");
    let history = csms.history_since(STATION, Some(cursor)).unwrap();
    assert!(!history.frames.iter().any(|(_, entry)| matches!(
        &entry.frame, Frame::Call { action, .. }
        if matches!(action.as_str(), "SetNetworkProfile" | "SetVariables")
    )));
    set_priority(csms, "0,1").await;
}

async fn set_priority(csms: &CsmsHandle, priority: &str) {
    let reply = csms
        .call(
            STATION,
            "SetVariables",
            json!({"setVariableData":[{
                "component":{"name":"OCPPCommCtrlr"},
                "variable":{"name":"NetworkConfigurationPriority"}, "attributeValue":priority
            }]}),
        )
        .await
        .unwrap();
    assert!(matches!(reply, Frame::CallResult { payload, .. }
            if payload["setVariableResult"][0]["attributeStatus"] == "Accepted"));
}

async fn reject_for_another_reason(station: &Station2Handle, case: &str) {
    let (action, payload) = if case == "TC_B_112_CS" {
        (
            "SetNetworkProfile",
            json!({"status":"Rejected","statusInfo":{"reasonCode":"InvalidNetworkConf"}}),
        )
    } else {
        let (slot, variable) = if case == "TC_B_108_CS" {
            ("0", "MessageTimeout")
        } else {
            ("1", "SecurityProfile")
        };
        (
            "SetVariables",
            json!({"setVariableResult":[{
                "component":{"name":"NetworkConfiguration","instance":slot},
                "variable":{"name":variable}, "attributeStatus":"Rejected",
                "attributeStatusInfo":{"reasonCode":"ReadOnly"}
            }]}),
        )
    };
    station
        .send(Command2::ArmScriptedReply {
            reply: ScriptedReply {
                tag: 3,
                action: action.to_owned(),
                answer: ScriptedAnswer::Result { payload },
                remaining: 1,
                delay_ms: 0,
            },
        })
        .await
        .unwrap();
}

fn assert_slot_writes(csms: &CsmsHandle, cursor: u64, case: &str, setup: Setup) {
    let history = csms.history_since(STATION, Some(cursor)).unwrap();
    let mut slots = Vec::new();
    for (_, entry) in &history.frames {
        let Frame::Call {
            action, payload, ..
        } = &entry.frame
        else {
            continue;
        };
        match action.as_str() {
            "SetNetworkProfile" => {
                assert_eq!(case, "TC_B_112_CS");
                assert_eq!(payload["configurationSlot"], 1);
                assert_eq!(payload["connectionData"]["securityProfile"], 2);
                assert!(payload["connectionData"].get("basicAuthPassword").is_none());
                slots.push("1");
            }
            "SetVariables" => {
                let values = payload["setVariableData"].as_array().unwrap();
                let [value] = values.as_slice() else {
                    panic!("expected exactly one variable");
                };
                let (variable, expected) = match case {
                    "TC_B_108_CS" => ("MessageTimeout", "123"),
                    "TC_B_113_CS" => ("SecurityProfile", "2"),
                    _ => panic!("unexpected SetVariables for {case}"),
                };
                assert_eq!(value["variable"]["name"], variable);
                assert_eq!(value["attributeValue"], expected);
                assert_eq!(value["component"]["name"], "NetworkConfiguration");
                slots.push(value["component"]["instance"].as_str().unwrap());
            }
            _ => {}
        }
    }
    let expected: &[&str] = match (case, setup) {
        (_, Setup::WrongNetworkPriority) => &[],
        ("TC_B_108_CS", Setup::WrongNetworkReason) => &["0"],
        ("TC_B_108_CS", _) => &["0", "1"],
        _ => &["1"],
    };
    assert_eq!(slots, expected);
}

async fn check_outcome(
    csms: &CsmsHandle,
    station: &Station2Handle,
    report: &ScenarioReport,
    case: &str,
    setup: Setup,
) {
    match setup {
        Setup::WrongNetworkPriority => assert_failure(report, "call", "GetVariables: payload"),
        Setup::WrongNetworkReason => {
            let reason = if case == "TC_B_112_CS" {
                "InvalidNetworkConf"
            } else {
                "ReadOnly"
            };
            assert_failure(report, "call", reason);
        }
        Setup::WrongSigningMode => {
            assert_failure(report, "wait_station", "automatic certificate signing");
            assert!(
                !csms
                    .history(STATION)
                    .unwrap()
                    .iter()
                    .any(|e| e.frame.action() == Some("TriggerMessage"))
            );
        }
        Setup::RejectBatch => {
            assert_failure(report, "deliver_certificates", "got 0");
            assert_deliveries(csms);
        }
        Setup::EarlyRetry => {
            assert_failure(report, "expect_no_call", "SignCertificate CALL");
            drop(csms.defer_signing(STATION).unwrap());
        }
        Setup::AcceptOnly => assert_failure(report, "wait_call", "no mutual TLS reconnect"),
        Setup::RejectDelivery => assert_failure(
            report,
            if case == "TC_A_12_CS" {
                "renew_v2g_certificates"
            } else {
                "wait_call"
            },
            "CertificateSigned: expected status Accepted",
        ),
        Setup::Plain => assert_failure(report, "wait_station", "profile 3"),
        Setup::NoCsr => assert_failure(report, "wait_call", "SignCertificate"),
        Setup::MutualTls => {
            for step in &report.steps {
                assert_eq!(step.status, StepStatus::Passed, "{case} {}", step.name);
            }
            assert!(report.passed);
            if matches!(case, "TC_A_22_CS" | "TC_B_112_CS") {
                check_rejection(csms, "SetNetworkProfile", Direction::Out).await;
                let snapshot = station.snapshot();
                assert_eq!(snapshot.security_profile, 3);
                assert_eq!(snapshot.network.active_slot, 0);
                assert!(snapshot.network.profiles.iter().all(|slot| slot.slot != 1));
            } else if case == "TC_A_23_CS" {
                assert_deliveries(csms);
            } else if matches!(case, "TC_A_11_CS" | "TC_A_12_CS") {
                if case == "TC_A_12_CS" {
                    let history = csms.history(STATION).unwrap();
                    assert!(
                        history
                            .iter()
                            .any(|entry| entry.frame.action() == Some("GetBaseReport"))
                    );
                    assert!(
                        history
                            .iter()
                            .any(|entry| entry.frame.action() == Some("NotifyReport"))
                    );
                }
                let kind = if case == "TC_A_11_CS" {
                    "ChargingStationCertificate"
                } else {
                    "V2GCertificate"
                };
                assert!(
                    station
                        .snapshot()
                        .certificates
                        .iter()
                        .any(|c| c.kind == kind)
                );
            } else if case == "TC_A_14_CS" {
                check_rejection(csms, "CertificateSigned", Direction::Out).await;
            } else if case == "TC_A_15_CS" {
                check_rejection(csms, "SignCertificate", Direction::In).await;
            }
        }
    }
}

fn assert_deliveries(csms: &CsmsHandle) {
    let history = csms.history(STATION).unwrap();
    let ids = |name| {
        history
            .iter()
            .filter_map(|entry| match &entry.frame {
                Frame::Call {
                    action, payload, ..
                } if action == name => Some(payload.get("requestId").cloned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let requests = ids("SignCertificate");
    assert_eq!(requests.len(), 3);
    assert_eq!(requests, ids("CertificateSigned"));
}

pub(super) fn assert_failure(report: &ScenarioReport, action: &str, expected: &str) {
    assert!(!report.passed);
    let mut failures = report.steps.iter().filter_map(|step| match &step.status {
        StepStatus::Failed(reason) => Some((&step.detail.action, reason)),
        _ => None,
    });
    let (failed, reason) = failures.next().unwrap();
    assert_eq!(failed, action);
    assert!(reason.contains(expected), "{reason}");
    assert!(failures.next().is_none());
}

// The script can see the CALL just before the CSMS writes its response.
async fn check_rejection(csms: &CsmsHandle, call: &str, direction: Direction) {
    let mut events = csms.subscribe();
    let history = csms.history(STATION).unwrap();
    let id = history
        .iter()
        .find_map(|entry| match &entry.frame {
            Frame::Call { action, id, .. } if entry.direction == direction && action == call => {
                Some(id)
            }
            _ => None,
        })
        .unwrap();
    loop {
        for entry in csms.history(STATION).unwrap() {
            if let Frame::CallResult { id: reply, payload } = entry.frame
                && entry.direction != direction
                && &reply == id
            {
                assert_eq!(payload["status"], "Rejected");
                if call == "SetNetworkProfile" {
                    assert_eq!(payload["statusInfo"]["reasonCode"], "NoSecurityDowngrade");
                }
                return;
            }
        }
        events.recv().await.unwrap();
    }
}

async fn both_versions(case: &str, setup: Setup) {
    for set in ["v201", "v21"] {
        timeout(Duration::from_secs(25), check(set, case, setup))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a23_requires_two_retries_then_answers_every_request() {
    both_versions("TC_A_23_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn a23_rejects_an_early_retry_or_three_refused_certificates() {
    for setup in [Setup::EarlyRetry, Setup::RejectBatch] {
        both_versions("TC_A_23_CS", setup).await;
    }
}

#[tokio::test]
async fn a11_checks_the_leaf_on_a_new_tls_connection() {
    both_versions("TC_A_11_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn a12_checks_the_secc_id_and_v2g_delivery() {
    both_versions("TC_A_12_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn accepting_a_leaf_without_using_it_is_not_renewal() {
    both_versions("TC_A_11_CS", Setup::AcceptOnly).await;
}

#[tokio::test]
async fn renewal_cannot_pass_after_rejected_delivery() {
    for case in ["TC_A_11_CS", "TC_A_12_CS"] {
        both_versions(case, Setup::RejectDelivery).await;
    }
}

#[tokio::test]
async fn check_the_signing_mode_before_triggering_a_renewal() {
    for case in ["TC_A_11_CS", "TC_A_12_CS", "TC_A_14_CS"] {
        both_versions(case, Setup::WrongSigningMode).await;
    }
}

#[tokio::test]
async fn a14_requires_rejection_and_a_security_event() {
    both_versions("TC_A_14_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn a15_rejects_the_triggered_signing_request() {
    both_versions("TC_A_15_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn a15_requires_a_csr_after_the_trigger() {
    both_versions("TC_A_15_CS", Setup::NoCsr).await;
}

#[tokio::test]
async fn a22_rejects_the_downgrade_and_keeps_profile_three() {
    both_versions("TC_A_22_CS", Setup::MutualTls).await;
}

#[tokio::test]
async fn b09_protects_priority_slots_and_rejects_profile_two() {
    for case in ["TC_B_108_CS", "TC_B_112_CS", "TC_B_113_CS"] {
        for setup in [
            Setup::MutualTls,
            Setup::WrongNetworkReason,
            Setup::WrongNetworkPriority,
        ] {
            timeout(Duration::from_secs(15), check("v21", case, setup))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn a_plain_listener_cannot_pass_mutual_tls_checks() {
    for case in ["TC_A_14_CS", "TC_A_15_CS", "TC_A_22_CS"] {
        both_versions(case, Setup::Plain).await;
    }
}
