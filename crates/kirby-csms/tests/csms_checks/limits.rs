//! Prepaid and transaction limit replies scoped to one OCPP 2.1 station.

use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Action, Scenario, ScenarioReport, StepStatus, Vars};
use kirby_ocpp_core::{ManualClock, Station2, StationConfig};
use serde_json::{Value, json};

use super::{Csms, checks_dir, run, run_for_station, run_on, station_id};

fn rule(csms: &Csms, id: &str, action: &str, payload: &Value) {
    let result = csms.command(json!({
        "cmd": "rules", "op": "set", "action": action, "payload": payload,
        "station": id, "protocol": Protocol::V21.token()
    }));
    assert_eq!(result["set"], true, "{result}\n{}", csms.dump());
}

/// Queue one response. A permanent rule would repeat the limit on its confirmation.
pub(super) fn event(csms: &Csms, id: &str, payload: &Value) {
    let result = csms.command(json!({
        "cmd": "faults", "op": "inject", "action": "TransactionEvent", "kind": "result",
        "station": id, "protocol": Protocol::V21.token(), "payload": payload, "times": 1
    }));
    assert_eq!(result["injected"], true, "{result}\n{}", csms.dump());
}

fn prepaid(csms: &Csms, id: &str, status: &str, now: &str, expiry: &str) {
    rule(csms, id, "Heartbeat", &json!({"currentTime": now}));
    rule(
        csms,
        id,
        "Authorize",
        &json!({"idTokenInfo": {"status": status, "cacheExpiryDateTime": expiry}}),
    );
}

pub(super) fn configure(csms: &Csms, id: &str, scenario: &Scenario) {
    let accepted = json!({"status": "Accepted"});
    match scenario.name.as_str() {
        "TC_C_103_CSMS" => {
            let now = Utc::now().to_rfc3339();
            prepaid(csms, id, "Accepted", &now, &now);
            event(
                csms,
                id,
                &json!({
                    "idTokenInfo": {"status": "Accepted", "cacheExpiryDateTime": now},
                    "transactionLimit": {"maxCost": 10}
                }),
            );
        }
        "TC_C_104_CSMS" => {
            let now = Utc::now().to_rfc3339();
            prepaid(csms, id, "NoCredit", &now, &now);
        }
        "TC_E_102_CSMS" => {
            // Accept Started and the driver limit. Change the policy at the meter update.
            event(csms, id, &json!({"idTokenInfo": accepted}));
            event(csms, id, &json!({}));
            event(csms, id, &json!({"transactionLimit": {"maxEnergy": 10000}}));
        }
        "TC_E_109_CSMS" => {
            rule(csms, id, "TransactionEvent", &json!({"totalCost": 0.25}));
            event(
                csms,
                id,
                &json!({
                    "idTokenInfo": accepted, "transactionLimit": {"maxCost": 10}, "totalCost": 0
                }),
            );
        }
        "TC_E_110_CSMS" => event(
            csms,
            id,
            &json!({
                "idTokenInfo": accepted, "transactionLimit": {"maxEnergy": 6000}
            }),
        ),
        "TC_E_111_CSMS" => event(
            csms,
            id,
            &json!({
                "idTokenInfo": accepted, "transactionLimit": {"maxTime": 120}
            }),
        ),
        _ => {}
    }
}

/// Preserve the four cost intervals and the EUR 2 limit in a twelve-second run.
pub(super) fn override_cost_interval(scenario: &Scenario, vars: &mut Vars) {
    if scenario.name == "TC_E_108_CSMS" {
        vars.insert("price_108", json!(10.0)).unwrap();
        vars.insert("running_interval_s", json!("3")).unwrap();
    }
}

/// Keep the 120 s limit on the wire. Advance only the station clock once the
/// limit is active. The actor checks for expiry every second on a real timer.
pub(super) async fn run_to_time_limit(
    csms: &Csms,
    config: StationConfig,
    scenario: &Scenario,
) -> ScenarioReport {
    let clock = ManualClock::new(Utc::now());
    let (handle, join) = Station2::spawn(config, Arc::new(clock.clone()));
    let mut snapshots = handle.watch_snapshot();
    // Drop the snapshot read guard before the actor publishes the next event.
    let active = async {
        snapshots
            .wait_for(|s| {
                s.evses.iter().any(|evse| {
                    evse.transaction_limit.and_then(|limit| limit.max_time_s) == Some(120)
                })
            })
            .await
            .is_ok()
    };
    let check = run_on(csms, &handle, scenario);
    tokio::pin!(check);
    let report = tokio::select! {
        report = &mut check => report,
        true = active => {
            clock.advance(TimeDelta::seconds(120));
            check.await
        }
    };
    tokio::time::timeout(super::BOOT_WAIT, join)
        .await
        .unwrap()
        .unwrap();
    report
}

fn load(file: &str) -> Scenario {
    Scenario::load(&checks_dir("v21").join(format!("{file}_CSMS.toml"))).unwrap()
}

fn fails_at(report: &ScenarioReport, name: &str) {
    assert!(!report.passed, "{report:#?}");
    let failed = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)))
        .expect("a failed step");
    assert_eq!(failed.name, name, "{report:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prepaid_expiry_and_balance_must_match() {
    let (csms, addr) = Csms::start(&[]);
    let credit = load("TC_C_103");
    let empty = load("TC_C_104");
    for scenario in [&credit, &empty] {
        let report = run(&csms, &addr, scenario).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());
        let report = run_for_station(&csms, &addr, scenario, &station_id(), None).await;
        assert!(!report.passed, "{report:#?}");
    }
    let now = "2026-01-01T10:00:00Z";
    let later = "2026-01-01T10:00:01Z";
    let id = station_id();
    prepaid(&csms, &id, "NoCredit", now, later);
    let report = run_for_station(&csms, &addr, &empty, &id, None).await;
    fails_at(&report, "authorization already expired on the CSMS clock");
    for (expiry, amount) in [(later, 10), (now, 11)] {
        let id = station_id();
        prepaid(&csms, &id, "Accepted", now, now);
        event(
            &csms,
            &id,
            &json!({
                "idTokenInfo": {"status": "Accepted", "cacheExpiryDateTime": expiry},
                "transactionLimit": {"maxCost": amount}
            }),
        );
        let report = run_for_station(&csms, &addr, &credit, &id, None).await;
        fails_at(&report, "same expiry and prepaid balance on Started");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transaction_limits_are_reported_once_and_acknowledged() {
    let (csms, addr) = Csms::start(&[]);
    for case in [
        "TC_E_102", "TC_E_106", "TC_E_107", "TC_E_109", "TC_E_110", "TC_E_111",
    ] {
        let scenario = load(case);
        let report = run(&csms, &addr, &scenario).await;
        assert!(report.passed, "{case}: {report:#?}\n{}", csms.dump());
    }

    for (case, reply, step) in [
        (
            "TC_E_109",
            json!({}),
            "the CSMS supplies the cost again without repeating the limit",
        ),
        (
            "TC_E_110",
            json!({"transactionLimit": {"maxEnergy": 6000}}),
            "the CSMS accepts the energy limit confirmation without repeating it",
        ),
    ] {
        let mut scenario = load(case);
        shorten_wait(&mut scenario, step);
        let id = station_id();
        configure(&csms, &id, &scenario);
        event(&csms, &id, &reply);
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        fails_at(&report, step);
    }
}

/// Negative checks wait for the missing answer only at the step that should fail.
fn shorten_wait(scenario: &mut Scenario, name: &str) {
    for step in &mut scenario.steps {
        if step.name.as_deref() == Some(name)
            && let Action::ExpectReply { timeout_ms, .. } = &mut step.action
        {
            *timeout_ms = 1000;
            return;
        }
    }
    panic!("no expect_reply named {name}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_cost_rejects_a_central_price() {
    let (csms, addr) = Csms::start(&[]);
    let mut scenario = load("manual/TC_E_108");
    let report = run(&csms, &addr, &scenario).await;
    assert!(report.passed, "{report:#?}\n{}", csms.dump());

    let id = station_id();
    // Started, the first two cost updates and the driver's LimitSet.
    event(&csms, &id, &json!({"idTokenInfo": {"status": "Accepted"}}));
    event(&csms, &id, &json!({}));
    event(&csms, &id, &json!({}));
    event(&csms, &id, &json!({"totalCost": 1}));
    let step = "the CSMS accepts the local cost limit";
    shorten_wait(&mut scenario, step);
    let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
    fails_at(&report, step);
}
