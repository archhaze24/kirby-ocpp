//! Scripts run in process against a live engine and real 1.6 stations: match operators,
//! `call` arrays, `after`, `expect_no_call` and `[[cleanup]]`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsConfig, CsmsEvent, CsmsHandle, CsmsServer};
use kirby_ocpp_core::ids::IdTag;
use kirby_ocpp_core::scenario::{ScenarioReport, StepStatus};
use kirby_ocpp_core::station::{Command as StationCommand, Snapshot};
use kirby_ocpp_core::{Station, StationConfig, StationHandle, SystemClock};
use tokio::sync::broadcast;

use super::{Script, run};

const WAIT: Duration = Duration::from_secs(30);

/// A server and an event receiver taken before any station connects.
async fn server() -> (CsmsHandle, broadcast::Receiver<CsmsEvent>) {
    let handle = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let events = handle.subscribe();
    (handle, events)
}

/// A 1.6 station connected to `csms` and booted.
async fn station(csms: &CsmsHandle, id: &str) -> StationHandle {
    let mut config = StationConfig::new(csms.url()).with_charge_point_id(id);
    config.persist = false;
    let (station, _join) = Station::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    tokio::time::timeout(WAIT, station.watch_snapshot().wait_for(Snapshot::booted))
        .await
        .expect("station did not boot")
        .unwrap();
    station
}

/// Runs `text` against `csms` while `drive` acts on a station `CP-1`, then shuts both down.
async fn run_with_station<F, Fut>(text: &str, drive: F) -> ScenarioReport
where
    F: FnOnce(StationHandle) -> Fut,
    Fut: Future<Output = StationHandle>,
{
    let script = Script::from_toml(text).unwrap();
    let (csms, events) = server().await;
    let deadline = Instant::now() + WAIT;
    let (report, station) = tokio::join!(run(&script, &csms, events, deadline), async {
        drive(station(&csms, "CP-1").await).await
    });
    let _ = station.shutdown().await;
    csms.shutdown().await;
    report
}

fn status(report: &ScenarioReport, index: usize) -> &StepStatus {
    &report.steps[index].status
}

fn reason(report: &ScenarioReport, index: usize) -> &str {
    match status(report, index) {
        StepStatus::Failed(reason) => reason,
        other => panic!("step {index} did not fail: {other:?}\n{report:#?}"),
    }
}

fn names(report: &ScenarioReport) -> Vec<&str> {
    report.steps.iter().map(|step| step.name.as_str()).collect()
}

async fn authorize(station: &StationHandle, tag: &str) {
    station.authorize(IdTag::new(tag).unwrap()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operators_and_call_arrays_match_live_calls() {
    let report = run_with_station(
        r#"
name = "operators"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "wait_call"
call = ["StatusNotification", "Authorize"]
payload_contains = { idTag = { "$in" = ["TAG1", "TAG2"] } }
capture = { tag = "/idTag" }
timeout_ms = 20000
[[steps]]
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "60" }
expect_payload = { status = { "$ne" = "Rejected", "$type" = "string" } }
[[steps]]
action = "call"
station = "CP-1"
call = "GetConfiguration"
payload = { key = ["HeartbeatInterval"] }
expect_payload = { configurationKey = { "$contains" = [{ key = "HeartbeatInterval" }], "$size" = { "$gte" = 1 } } }
[[steps]]
action = "call"
station = "CP-1"
call = "DataTransfer"
payload = { vendorId = "${tag}" }
expect_payload = { "$or" = [{ status = "UnknownVendorId" }, { status = "Rejected" }] }
"#,
        |station| async move {
            authorize(&station, "TAG2").await;
            station
        },
    )
    .await;
    assert!(report.passed, "{report:#?}");
    assert_eq!(
        report.steps[1].name,
        "wait_call StatusNotification|Authorize"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operator_mismatch_or_a_bad_variable_operand_fails_the_step() {
    for (expect, wanted) in [
        (
            r#"expect_payload = { status = { "$in" = ["Rejected"] } }"#,
            "does not contain",
        ),
        (
            r#"expect_payload = { status = { "$in" = "${not_a_list}" } }"#,
            "`expect_payload`: `$in` needs an array",
        ),
    ] {
        let text = format!(
            "name = \"mismatch\"\n[vars]\nnot_a_list = \"Accepted\"\n\
             [[steps]]\naction = \"wait_station\"\nstation = \"CP-1\"\nbooted = true\n\
             [[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"ChangeConfiguration\"\n\
             payload = {{ key = \"HeartbeatInterval\", value = \"60\" }}\n{expect}\n"
        );
        let report = run_with_station(&text, |station| async move { station }).await;
        assert!(!report.passed, "{report:#?}");
        assert!(reason(&report, 1).contains(wanted), "{report:#?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_counts_only_calls_that_arrived_after_the_named_step_started() {
    let report = run_with_station(
        r#"
name = "after"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "wait_call"
call = "DataTransfer"
timeout_ms = 20000
[[steps]]
name = "mark"
action = "call"
station = "CP-1"
call = "TriggerMessage"
payload = { requestedMessage = "StatusNotification", connectorId = 1 }
expect_status = "Accepted"
[[steps]]
action = "wait_call"
call = "StatusNotification"
after = "mark"
payload_contains = { connectorId = 1 }
timeout_ms = 20000
[[steps]]
action = "expect_no_call"
call = ["Authorize", "Heartbeat"]
after = "mark"
within_ms = 300
[[steps]]
action = "wait_call"
call = "Authorize"
after = "mark"
timeout_ms = 300
[[cleanup]]
action = "wait_call"
call = "Authorize"
payload_contains = { idTag = "OLD" }
"#,
        |station| async move {
            // Both arrive before the step `mark` starts: the DataTransfer is waited for first.
            authorize(&station, "OLD").await;
            station
                .send(StationCommand::DataTransfer {
                    vendor_id: "v".to_owned(),
                    message_id: None,
                    data: None,
                })
                .await
                .unwrap();
            station
        },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    for index in 0..5 {
        assert_eq!(status(&report, index), &StepStatus::Passed, "{report:#?}");
    }
    assert!(
        reason(&report, 5).contains("no matching Authorize CALL within 300 ms"),
        "{report:#?}"
    );
    // The CALL `after` ignored is still there for a step without `after`.
    assert_eq!(status(&report, 6), &StepStatus::Passed, "{report:#?}");
    assert_eq!(names(&report)[6], "cleanup: wait_call Authorize");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_runs_after_a_failure_and_skips_what_cannot_run() {
    let report = run_with_station(
        r#"
name = "cleanup"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
name = "refused"
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "60" }
expect_status = "Rejected"
[[steps]]
name = "never"
action = "wait_call"
call = "Authorize"
capture = { tag = "/idTag" }
[[cleanup]]
action = "wait_call"
call = "Heartbeat"
after = "never"
[[cleanup]]
name = "uses an unset variable"
action = "call"
station = "CP-1"
call = "DataTransfer"
payload = { vendorId = "${tag}" }
[[cleanup]]
name = "interval restored"
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "30" }
expect_status = "Accepted"
"#,
        |station| async move { station },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    assert!(reason(&report, 1).contains("expected status Rejected"));
    assert_eq!(status(&report, 2), &StepStatus::Skipped);
    assert_eq!(status(&report, 3), &StepStatus::Skipped, "{report:#?}");
    assert_eq!(status(&report, 4), &StepStatus::Skipped, "{report:#?}");
    assert_eq!(status(&report, 5), &StepStatus::Passed, "{report:#?}");
    assert_eq!(
        names(&report)[3..],
        [
            "cleanup: wait_call Heartbeat",
            "cleanup: uses an unset variable",
            "cleanup: interval restored"
        ]
    );
    let indexes: Vec<usize> = report.steps.iter().map(|step| step.index).collect();
    assert_eq!(indexes, [0, 1, 2, 3, 4, 5]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expect_no_call_passes_quietly_and_fails_naming_the_call() {
    let started = Instant::now();
    let report = run_with_station(
        r#"
name = "no call"
[[steps]]
name = "connected"
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "expect_no_call"
call = "DataTransfer"
within_ms = 200
[[steps]]
action = "expect_no_call"
station = "CP-1"
call = "Authorize"
after = "connected"
payload_contains = { idTag = "BAD" }
within_ms = 600000
"#,
        |station| async move {
            authorize(&station, "GOOD").await;
            authorize(&station, "BAD").await;
            station
        },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    assert_eq!(status(&report, 1), &StepStatus::Passed, "{report:#?}");
    let reason = reason(&report, 2);
    assert!(
        reason.contains("Authorize CALL from CP-1 arrived") && reason.contains("BAD"),
        "{reason}"
    );
    // It fails when the CALL arrives, not at the end of the window.
    assert!(started.elapsed() < WAIT, "{:?}", started.elapsed());
    let detail = &report.steps[2].detail;
    assert!(detail.actual.as_deref().is_some_and(|a| a.contains("BAD")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failing_cleanup_step_fails_the_script_and_the_rest_still_run() {
    let report = run_with_station(
        r#"
name = "bad cleanup"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[cleanup]]
action = "call"
station = "CP-1"
call = "NoSuchAction"
expect_status = "Accepted"
[[cleanup]]
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "30" }
expect_status = "Accepted"
"#,
        |station| async move { station },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    assert_eq!(status(&report, 0), &StepStatus::Passed);
    assert!(reason(&report, 1).contains("CALLERROR"), "{report:#?}");
    assert_eq!(status(&report, 2), &StepStatus::Passed, "{report:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_runs_after_the_deadline_within_its_grace() {
    let script = Script::from_toml(
        r#"
name = "late"
[[steps]]
action = "wait_call"
call = "Heartbeat"
timeout_ms = 60000
[[steps]]
action = "sleep"
ms = 1
[[cleanup]]
action = "sleep"
ms = 50
[[cleanup]]
action = "faults"
expect_count = 0
"#,
    )
    .unwrap();
    let (csms, events) = server().await;
    let started = Instant::now();
    let report = run(
        &script,
        &csms,
        events,
        Instant::now() + Duration::from_millis(300),
    )
    .await;
    csms.shutdown().await;
    assert!(!report.passed, "{report:#?}");
    assert_eq!(reason(&report, 0), "the script --timeout was reached");
    assert_eq!(status(&report, 1), &StepStatus::Skipped);
    assert_eq!(status(&report, 2), &StepStatus::Passed, "{report:#?}");
    assert_eq!(status(&report, 3), &StepStatus::Passed, "{report:#?}");
    assert!(started.elapsed() < WAIT);
}
