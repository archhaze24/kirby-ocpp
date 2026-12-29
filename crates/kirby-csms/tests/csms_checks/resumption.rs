//! OCPP 2.1 resumption checks on a station with no state file.

use std::sync::Arc;

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Action, Scenario, ScenarioReport, StepReport, StepStatus};
use kirby_ocpp_core::station::{Direction, Event};
use kirby_ocpp_core::{Station2, StationConfig, SystemClock};
use serde_json::json;
use tokio::time::timeout;

use super::{BOOT_WAIT, Csms, checks_dir, config, run, run_for_station, run_on, station_id};

enum Restore {
    Original,
    EquivalentNumber,
    WithExpiry,
    Missing,
}

pub(super) async fn run_with_restore(
    csms: &Csms,
    config: StationConfig,
    scenario: &Scenario,
) -> ScenarioReport {
    run_case(csms, config, scenario, Restore::Original).await
}

/// Model a CSMS that remembers the first profile and sends it again after
/// acknowledging TxResumed. The operator sets only the initial profile.
async fn run_case(
    csms: &Csms,
    config: StationConfig,
    scenario: &Scenario,
    restore: Restore,
) -> ScenarioReport {
    let id = config.charge_point_id.clone();
    let (handle, join) = Station2::spawn(config, Arc::new(SystemClock));
    let mut events = handle.subscribe();
    let replay = async {
        let mut profile = None;
        let mut resumed = None;
        while let Ok(event) = events.recv().await {
            let Event::Frame(record) = event else {
                continue;
            };
            let frame = record.frame;
            if record.direction == Direction::In && frame[2] == "SetChargingProfile" {
                profile = Some(frame[3].clone());
            } else if record.direction == Direction::Out
                && frame[2] == "TransactionEvent"
                && frame[3]["triggerReason"] == "TxResumed"
            {
                resumed = record.msg_id;
            } else if record.direction == Direction::In
                && frame[0] == 3
                && resumed.is_some()
                && record.msg_id == resumed
            {
                let mut payload = profile.expect("initial TxProfile");
                match restore {
                    Restore::Original => {}
                    Restore::EquivalentNumber => {
                        let schedule = &mut payload["chargingProfile"]["chargingSchedule"][0];
                        let limit = &mut schedule["chargingSchedulePeriod"][0]["limit"];
                        *limit = if limit.is_f64() {
                            json!(10)
                        } else {
                            json!(10.0)
                        };
                    }
                    Restore::WithExpiry => {
                        payload["chargingProfile"]["chargingSchedule"][0]["duration"] = json!(600);
                    }
                    Restore::Missing => return,
                }
                let reply = csms.command(json!({
                    "station": id, "action": "SetChargingProfile", "payload": payload
                }));
                assert_eq!(reply["result"]["status"], "Accepted", "{reply}");
                return;
            }
        }
    };
    let check = run_on(csms, &handle, scenario);
    tokio::pin!(check);
    let report = tokio::select! {
        report = &mut check => report,
        () = replay => check.await,
    };
    timeout(BOOT_WAIT, join).await.unwrap().unwrap();
    report
}

fn fails_at<'a>(report: &'a ScenarioReport, name: &str) -> &'a StepReport {
    assert!(!report.passed, "{report:#?}");
    let failed = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)))
        .expect("a failed step");
    assert_eq!(failed.name, name, "{report:#?}");
    failed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_boot_cannot_stand_in_for_the_restart() {
    let (csms, addr) = Csms::start(&[]);
    let scenario = Scenario::load(&checks_dir("v21").join("TC_E_113_CSMS.toml")).unwrap();
    let report = run(&csms, &addr, &scenario).await;
    assert!(report.passed, "{report:#?}\n{}", csms.dump());

    let id = station_id();
    for status in ["Accepted", "Rejected"] {
        let reply = csms.command(json!({
            "cmd": "faults", "op": "inject", "action": "BootNotification",
            "kind": "result", "times": 1, "station": id, "protocol": Protocol::V21.token(),
            "payload": {"status": status, "interval": 60, "currentTime": "2026-01-01T00:00:00Z"}
        }));
        assert_eq!(reply["injected"], true, "{reply}");
    }
    let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
    fails_at(&report, "the CSMS accepts the new boot");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_power_events_need_their_own_acknowledgment() {
    let (csms, addr) = Csms::start(&[]);
    let scenario = Scenario::load(&checks_dir("v21").join("TC_E_113_CSMS.toml")).unwrap();
    let id = station_id();
    let reply = csms.command(json!({
        "cmd": "faults", "op": "inject", "action": "NotifyEvent",
        "kind": "call_error", "times": 1, "station": id, "protocol": Protocol::V21.token()
    }));
    assert_eq!(reply["injected"], true, "{reply}");
    let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
    fails_at(&report, "the CSMS acknowledges the loss of power");
}

fn profile_case(file: &str) -> Scenario {
    Scenario::load(&checks_dir("v21/manual").join(format!("{file}_CSMS.toml"))).unwrap()
}

async fn check_profile(mut scenario: Scenario) {
    let (csms, addr) = Csms::start(&[]);
    let report = run(&csms, &addr, &scenario).await;
    assert!(report.passed, "{report:#?}\n{}", csms.dump());

    let station = config(&addr, Protocol::V21, &station_id());
    let report = run_case(&csms, station, &scenario, Restore::EquivalentNumber).await;
    assert!(report.passed, "{report:#?}");

    let name = "the CSMS restores the original TxProfile after TxResumed";
    for step in &mut scenario.steps {
        if step.name.as_deref() == Some(name)
            && let Action::ExpectCall { timeout_ms, .. } = &mut step.action
        {
            *timeout_ms = 1000;
        }
    }
    for restore in [Restore::WithExpiry, Restore::Missing] {
        let config = config(&addr, Protocol::V21, &station_id());
        let changed = matches!(restore, Restore::WithExpiry);
        let report = run_case(&csms, config, &scenario, restore).await;
        let failed = fails_at(&report, name);
        let actual = failed.detail.actual.as_deref().unwrap_or_default();
        assert_eq!(actual.contains("chargingProfile"), changed, "{report:#?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumption_requires_the_complete_original_profile() {
    check_profile(profile_case("TC_E_117")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_reset_requires_the_complete_original_profile() {
    check_profile(profile_case("TC_B_116")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_reset_requires_immediate_and_resume_for_the_whole_station() {
    let (csms, addr) = Csms::start(&[]);
    let mut scenario = profile_case("TC_B_116");
    for wrong in [
        json!({"type": "Immediate"}),
        json!({"type": "ImmediateAndResume", "evseId": 1}),
    ] {
        for step in &mut scenario.steps {
            if let Action::ManualAction {
                call,
                example,
                timeout_ms,
                ..
            } = &mut step.action
                && call == "Reset"
            {
                *example = Some(wrong.clone());
                *timeout_ms = 1000;
            }
        }
        let report = run(&csms, &addr, &scenario).await;
        let failed = fails_at(
            &report,
            "the CSMS requests ImmediateAndResume for the whole station",
        );
        assert_eq!(failed.detail.actual, Some(wrong.to_string()), "{report:#?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_reset_requires_a_reply_to_tx_resumed() {
    let (csms, addr) = Csms::start(&[]);
    let scenario = profile_case("TC_B_116");
    let id = station_id();
    // Acknowledge Started and ResetCommand, then fail the first TxResumed.
    for mut fault in [
        json!({"kind": "result", "payload": {"idTokenInfo": {"status": "Accepted"}}}),
        json!({"kind": "result", "payload": {}}),
        json!({"kind": "call_error"}),
    ] {
        fault["cmd"] = json!("faults");
        fault["op"] = json!("inject");
        fault["action"] = json!("TransactionEvent");
        fault["station"] = json!(id);
        fault["protocol"] = json!(Protocol::V21.token());
        fault["times"] = json!(1);
        let reply = csms.command(fault);
        assert_eq!(reply["injected"], true, "{reply}");
    }
    let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
    let failed = fails_at(&report, "the CSMS acknowledges TxResumed");
    assert!(matches!(&failed.status, StepStatus::Failed(reason) if reason.contains("CALLERROR")));
}
