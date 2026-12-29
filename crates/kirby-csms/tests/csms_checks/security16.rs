//! OCPP 1.6 Security Whitepaper checks against the local central system.

use std::collections::BTreeMap;

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Action, Scenario, Step, StepStatus};
use serde_json::json;

use super::{Csms, checks, checks_dir, run, run_for_station, station_id};

#[test]
fn simulated_transfers_stay_out_of_regular_checks() {
    for set in ["v16", "v16/manual", "v16/registration"] {
        for scenario in checks(set) {
            for step in scenario.expanded_steps() {
                if let Action::ManualAction { call, .. } = &step.step.action {
                    assert!(
                        !matches!(call.as_str(), "GetLog" | "SignedUpdateFirmware"),
                        "{} requests {call} outside the simulator directory",
                        scenario.name
                    );
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn security_notifications_need_an_acknowledgment() {
    let (csms, addr) = Csms::start(&[]);
    for (file, action) in [
        ("security-event", "SecurityEventNotification"),
        ("manual/security-log-idle", "LogStatusNotification"),
    ] {
        let mut scenario = Scenario::load(&checks_dir("v16").join(format!("{file}.toml"))).unwrap();
        let report = run(&csms, &addr, &scenario).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());

        // The first security event is the automatic startup notification.
        let id = station_id();
        let answer = csms.command(json!({
            "cmd": "faults", "op": "inject", "kind": "call_error", "action": action,
            "station": id, "protocol": Protocol::V16.token(), "times": 2
        }));
        assert_eq!(answer["injected"], true, "{answer}\n{}", csms.dump());
        for step in &mut scenario.steps {
            if let Action::ExpectReply { timeout_ms, .. } = &mut step.action {
                *timeout_ms = 1_000;
            }
        }
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        assert!(!report.passed, "{report:#?}");
        let last = report.steps.last().expect("notification acknowledgment");
        assert!(matches!(last.status, StepStatus::Failed(_)), "{report:#?}");
        assert_eq!(last.detail.action, action);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simulated_security_requests_receive_the_expected_notifications() {
    let (csms, addr) = Csms::start(&[]);
    let scenarios = checks("v16/manual/simulator");
    assert!(!scenarios.is_empty(), "no 1.6 security simulations");
    for scenario in scenarios {
        assert_eq!(scenario.protocol(), Protocol::V16);
        assert!(scenario.name.starts_with("csms-security-"));
        assert!(scenario.waits_for_operator());
        for tag in ["csms-check", "ocpp1.6", "manual", "security", "simulator"] {
            assert!(
                scenario.tags.iter().any(|t| t == tag),
                "{}: {tag}",
                scenario.name
            );
        }
        let report = run(&csms, &addr, &scenario).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn earlier_acknowledgments_cannot_hide_a_rejected_notification() {
    let (csms, addr) = Csms::start(&[]);
    let log = "LogStatusNotification";
    for (file, call, payload, prior, failed) in [
        (
            "simulator/security-invalid-firmware",
            "SecurityEventNotification",
            json!({"type":"InvalidFirmwareSigningCertificate","timestamp":"2026-01-01T00:00:00Z"}),
            2,
            "signing certificate error acknowledged",
        ),
        (
            "security-log-idle",
            log,
            json!({"status":"Idle"}),
            1,
            "idle log status acknowledged",
        ),
        (
            "simulator/security-log-upload",
            log,
            json!({"status":"Uploading","requestId":160_108}),
            1,
            "upload start acknowledged",
        ),
        (
            "simulator/security-log-upload",
            log,
            json!({"status":"Uploaded","requestId":160_108}),
            2,
            "upload completion acknowledged",
        ),
    ] {
        let mut scenario =
            Scenario::load(&checks_dir("v16/manual").join(format!("{file}.toml"))).unwrap();
        let id = station_id();
        // Acknowledge a previous notification and any intervening startup or upload status.
        let reply = csms.command(json!({
            "cmd":"faults", "op":"inject", "kind":"result", "action":call,
            "station":id, "times":prior, "payload":{}
        }));
        assert_eq!(reply["injected"], true, "{reply}");
        let reply = csms.command(json!({
            "cmd":"faults", "op":"inject", "kind":"call_error", "action":call,
            "station":id, "times":1
        }));
        assert_eq!(reply["injected"], true, "{reply}");
        scenario.steps.insert(
            0,
            Step {
                name: Some("previous notification".to_owned()),
                expect: None,
                capture: BTreeMap::new(),
                action: Action::SendRaw {
                    call: call.to_owned(),
                    payload,
                    validate: true,
                },
            },
        );
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        let step = report
            .steps
            .iter()
            .find(|step| matches!(step.status, StepStatus::Failed(_)))
            .unwrap_or_else(|| panic!("accepted an earlier reply: {report:#?}"));
        assert_eq!(step.name, failed, "{report:#?}");
        assert_eq!(step.detail.action, call, "{report:#?}");
        assert!(
            step.detail
                .actual
                .as_deref()
                .is_some_and(|text| text.contains("InternalError")),
            "{report:#?}"
        );
    }
}
