//! Scripts run in process against a live engine and real stations: match operators,
//! `call` arrays, `after`, `expect_no_call`, `[[cleanup]]`, `check_schemas`, `manual_action`,
//! wait-timeout evidence, the rules and faults a run added and the report's station.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use kirby_csms_core::{CsmsConfig, CsmsEvent, CsmsHandle, CsmsServer, Scope};
use kirby_ocpp_core::ids::IdTag;
use kirby_ocpp_core::scenario::{ScenarioReport, StepStatus};
use kirby_ocpp_core::station::{Command as StationCommand, Snapshot};
use kirby_ocpp_core::{Station, StationConfig, StationHandle, SystemClock};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::{AddedRule, ManualPrompt, Operator, RunOptions, RunOutcome, Script, run, run_with};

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

/// [`run_with_station`] through [`run_with`], with `options` and a `deadline` after `limit`.
async fn outcome_with_station<F, Fut>(
    text: &str,
    options: RunOptions,
    limit: Duration,
    drive: F,
) -> RunOutcome
where
    F: FnOnce(StationHandle, Instant) -> Fut,
    Fut: Future<Output = StationHandle>,
{
    let script = Script::from_toml(text).unwrap();
    let (csms, events) = server().await;
    let deadline = Instant::now() + limit;
    let (outcome, station) =
        tokio::join!(run_with(&script, &csms, events, deadline, options), async {
            drive(station(&csms, "CP-1").await, deadline).await
        });
    let _ = station.shutdown().await;
    csms.shutdown().await;
    outcome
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

#[test]
fn offline_steps_validate_station_and_timeout() {
    for action in ["disconnect", "reconnect"] {
        let parse = |fields: &str| {
            Script::from_toml(&format!(
                "name = 'offline'\n[[steps]]\naction = '{action}'\n{fields}"
            ))
        };
        assert!(parse("").is_err());
        assert!(parse("station = ''").is_err());
        assert!(parse("station = 'CP'\ntimeout_ms = 0").is_err());
        assert!(parse("station = 'CP'\ntimeout_ms = 86400001").is_err());
        assert!(parse("station = 'CP'\non_reconnect = true").is_err());
        assert!(parse("station = 'CP'").is_ok());
    }
}

/// Run a script once the 2.0.1 station has received its boot reply.
async fn run_reconnecting(text: &str) -> ScenarioReport {
    use kirby_csms_core::{Protocol, SubprotocolPolicy};
    use kirby_ocpp_core::{Snapshot2, Station2};

    let script = Script::from_toml(text).unwrap();
    let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    config.subprotocol = SubprotocolPolicy::Require(Protocol::V201.token().to_owned());
    let csms = CsmsServer::start(config).await.unwrap();
    let mut config = StationConfig::new(csms.url()).with_charge_point_id("CP-1");
    config.persist = false;
    config.protocol = Protocol::V201;
    config
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.reconnect.initial_delay_ms = 25;
    config.reconnect.max_delay_ms = 50;
    let (station, join) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    tokio::time::timeout(WAIT, station.watch_snapshot().wait_for(Snapshot2::booted))
        .await
        .expect("station did not boot")
        .unwrap();
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + WAIT).await;
    station.shutdown().await.unwrap();
    tokio::time::timeout(WAIT, join).await.unwrap().unwrap();
    csms.shutdown().await;
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_reconnect_and_first_call_keep_marks_captures_and_checks() {
    let report = run_reconnecting(
        r#"
name = "reconnect"
ocpp_version = "2.0.1"
check_schemas = true
[vars]
cp = "CP-1"
[[steps]]
action = "disconnect"
station = "${cp}"
[[steps]]
action = "call"
station = "CP-1"
call = "GetTransactionStatus"
on_reconnect = true
expect_payload = { messagesInQueue = false }
capture = { queued = "/messagesInQueue" }
[[steps]]
action = "disconnect"
station = "CP-1"
[[steps]]
name = "online"
action = "reconnect"
station = "${cp}"
[[steps]]
action = "wait_call"
station = "${cp}"
call = "Heartbeat"
after = "online"
[[steps]]
action = "call"
station = "${cp}"
call = "GetTransactionStatus"
expect_payload = { messagesInQueue = "${queued}" }
"#,
    )
    .await;
    assert!(report.passed, "{report:#?}");
    assert_eq!(report.station.as_deref(), Some("CP-1"));
    assert_eq!(report.steps[0].name, "disconnect CP-1");
    assert_eq!(report.steps[1].detail.action, "call");
    assert_eq!(report.steps[3].detail.action, "reconnect");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_failure_releases_the_station_before_cleanup() {
    let report = run_reconnecting(
        r#"
name = "release"
ocpp_version = "2.0.1"
[[steps]]
action = "disconnect"
station = "CP-1"
[[steps]]
action = "reconnect"
station = "OTHER"
[[cleanup]]
action = "wait_station"
station = "CP-1"
[[cleanup]]
action = "call"
station = "CP-1"
call = "GetTransactionStatus"
expect_payload = { messagesInQueue = false }
"#,
    )
    .await;
    assert!(reason(&report, 1).contains("disconnect"), "{report:#?}");
    assert_eq!(
        report.steps[1].detail.params,
        Some(json!({"station":"OTHER"}))
    );
    assert_eq!(status(&report, 2), &StepStatus::Passed, "{report:#?}");
    assert_eq!(status(&report, 3), &StepStatus::Passed, "{report:#?}");
}

#[tokio::test]
async fn offline_first_call_requires_a_matching_disconnect() {
    let report = run_with_station(
        r#"
name = "missing disconnect"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "call"
station = "CP-1"
call = "GetConfiguration"
on_reconnect = true
"#,
        |station| async move { station },
    )
    .await;
    assert!(reason(&report, 1).contains("disconnect"), "{report:#?}");
    let params = report.steps[1].detail.params.as_ref().unwrap();
    assert_eq!(params["on_reconnect"], true);
}

#[tokio::test]
async fn offline_cancellation_allows_a_new_connection() {
    let script = Script::from_toml(
        r#"
name = "cancel"
[[steps]]
action = "wait_station"
station = "CP-1"
[[steps]]
action = "disconnect"
station = "CP-1"
[[steps]]
action = "wait_call"
call = "Heartbeat"
"#,
    )
    .unwrap();
    let (csms, mut events) = server().await;
    let _first = Raw::connect(&csms, "CP-1").await;
    let mut pending = Box::pin(run(&script, &csms, csms.subscribe(), Instant::now() + WAIT));
    let disconnected =
        async { while !matches!(events.recv().await.unwrap(), CsmsEvent::Disconnected { .. }) {} };
    tokio::select! {
        report = &mut pending => panic!("script ended before cancellation: {report:#?}"),
        result = tokio::time::timeout(WAIT, disconnected) => result.unwrap(),
    }
    drop(pending);
    let mut next = Raw::connect(&csms, "CP-1").await;
    assert_eq!(next.call("one", "Heartbeat", json!({})).await[0], 3);
    csms.shutdown().await;
}

async fn authorize(station: &StationHandle, tag: &str) {
    station.authorize(IdTag::new(tag).unwrap()).await.unwrap();
}

/// The value a `set_time` step set, read back from the reason of a later `set_time` whose
/// `base` is that value prefixed with `x` (not a date-time).
fn shown_time(report: &ScenarioReport, index: usize) -> chrono::DateTime<chrono::Utc> {
    let reason = reason(report, index);
    let quoted = reason.split('"').nth(1).unwrap_or_default();
    chrono::DateTime::parse_from_rfc3339(quoted.trim_start_matches('x'))
        .unwrap_or_else(|e| panic!("{reason}: {e}"))
        .with_timezone(&chrono::Utc)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_time_adds_seconds_to_the_clock_or_to_a_given_time() {
    let script = |steps: &str| Script::from_toml(&format!("name = \"t\"\n{steps}")).unwrap();
    let (csms, _) = server().await;
    let from_clock = script(
        "[[steps]]\naction = \"set_time\"\nvar = \"t\"\noffset_s = 3600\n\
         [[steps]]\naction = \"set_time\"\nvar = \"shown\"\nbase = \"x${t}\"\n",
    );
    let before = chrono::Utc::now();
    let report = run(&from_clock, &csms, csms.subscribe(), Instant::now() + WAIT).await;
    let at = shown_time(&report, 1);
    let expected = before + chrono::TimeDelta::seconds(3600);
    assert!(
        (at - expected).num_seconds().abs() < 5,
        "{at} is not about {expected}"
    );
    let from_base = script(
        "[vars]\nstation_time = \"2026-01-01T00:00:00Z\"\n\
         [[steps]]\naction = \"set_time\"\nvar = \"t\"\nbase = \"${station_time}\"\noffset_s = -60\n\
         [[steps]]\naction = \"set_time\"\nvar = \"shown\"\nbase = \"x${t}\"\n",
    );
    let report = run(&from_base, &csms, csms.subscribe(), Instant::now() + WAIT).await;
    assert_eq!(status(&report, 0), &StepStatus::Passed, "{report:#?}");
    assert!(
        reason(&report, 1).contains("\"x2025-12-31T23:59:00Z\""),
        "{report:#?}"
    );
    for (offset, ok) in [
        ("-60", true),
        ("'-60'", true),
        ("false", false),
        ("315360001", false),
    ] {
        let from_var = script(&format!(
            r#"
[vars]
delta = {offset}
[[steps]]
action = "set_time"
var = "t"
offset_s = "${{delta}}"
base = "2026-01-01T00:00:00Z"
[[steps]]
action = "set_time"
var = "shown"
base = "x${{t}}"
"#
        ));
        let report = run(&from_var, &csms, csms.subscribe(), Instant::now() + WAIT).await;
        if ok {
            assert!(
                reason(&report, 1).contains("2025-12-31T23:59:00Z"),
                "{report:#?}"
            );
        } else {
            assert!(reason(&report, 0).contains("offset_s"), "{report:#?}");
        }
    }
    csms.shutdown().await;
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
    // Every station-scoped step named CP-1.
    assert_eq!(report.station.as_deref(), Some("CP-1"));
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
    assert_eq!(
        reason(&report, 5),
        "no matching Authorize CALL within 300 ms: no Authorize CALL arrived after the step \"mark\" started",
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

/// A station can send its next CALL before the step that waits for the first one starts (a
/// fast reboot: BootNotification, then StatusNotification). `after` a `wait_call` counts from
/// when its CALL arrived, not from when the step started.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_wait_call_counts_from_the_call_it_took() {
    let report = run_with_station(
        r#"
name = "fast"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
name = "both sent meanwhile"
action = "sleep"
ms = 800
[[steps]]
name = "first received"
action = "wait_call"
call = "Authorize"
payload_contains = { idTag = "FIRST" }
[[steps]]
action = "wait_call"
call = "Authorize"
payload_contains = { idTag = "SECOND" }
after = "first received"
timeout_ms = 2000
"#,
        |station| async move {
            authorize(&station, "FIRST").await;
            authorize(&station, "SECOND").await;
            station
        },
    )
    .await;
    assert!(report.passed, "{report:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expect_no_call_reads_its_window_from_a_variable() {
    let report = run_with_station(
        r#"
name = "window from a variable"
[vars]
number_ms = 200
text_ms = "150"
bad_ms = "soon"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "expect_no_call"
call = "DataTransfer"
within_ms = "${number_ms}"
[[steps]]
action = "expect_no_call"
call = "DataTransfer"
within_ms = "${text_ms}"
[[steps]]
action = "expect_no_call"
call = "DataTransfer"
within_ms = "${bad_ms}"
[[cleanup]]
action = "expect_no_call"
call = "DataTransfer"
within_ms = "${unset_ms}"
"#,
        |station| async move { station },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    assert_eq!(status(&report, 1), &StepStatus::Passed, "{report:#?}");
    assert_eq!(status(&report, 2), &StepStatus::Passed, "{report:#?}");
    let reason = reason(&report, 3);
    assert!(
        reason.contains("variable `bad_ms` is \"soon\", not a number of milliseconds"),
        "{reason}"
    );
    // An unset variable skips a cleanup step, as in any other field.
    assert_eq!(status(&report, 4), &StepStatus::Skipped, "{report:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_step_names_show_their_variables_substituted() {
    let report = run_with_station(
        r#"
name = "names"
[vars]
station = "CP-1"
[[steps]]
action = "wait_station"
station = "${station}"
booted = true
[[steps]]
name = "as ${written}"
action = "expect_no_call"
station = "${station}"
call = "DataTransfer"
within_ms = 10
[[cleanup]]
action = "expect_no_call"
station = "${station}"
call = "DataTransfer"
within_ms = 10
"#,
        |station| async move { station },
    )
    .await;
    assert!(report.passed, "{report:#?}");
    // A given name is shown as written.
    assert_eq!(
        names(&report),
        [
            "wait_station CP-1",
            "as ${written}",
            "cleanup: expect_no_call CP-1 DataTransfer"
        ]
    );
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
    // No step named a station.
    assert_eq!(report.station, None);
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A raw 1.6 station: plain OCPP-J frames, so it can send what a real station must not.
struct Raw {
    socket: Socket,
}

impl Raw {
    async fn connect(csms: &CsmsHandle, id: &str) -> Self {
        let mut request = format!("{}/ocpp/{id}", csms.url())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", "ocpp1.6".parse().unwrap());
        let (socket, _) = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(request))
            .await
            .expect("handshake in time")
            .expect("handshake");
        Self { socket }
    }

    async fn recv(&mut self) -> Value {
        loop {
            match tokio::time::timeout(WAIT, self.socket.next())
                .await
                .expect("frame in time")
            {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
                Some(Ok(_)) => {}
                other => panic!("socket ended: {other:?}"),
            }
        }
    }

    /// Sends a CALL and returns the answer frame.
    async fn call(&mut self, id: &str, action: &str, payload: Value) -> Value {
        self.socket
            .send(Message::text(json!([2, id, action, payload]).to_string()))
            .await
            .unwrap();
        let answer = self.recv().await;
        assert_eq!(answer[1], id, "answer to another message: {answer}");
        answer
    }

    /// Answers the next CALL of the server with `reply` and returns its action.
    async fn serve(&mut self, reply: Value) -> String {
        let frame = self.recv().await;
        assert_eq!(frame[0], 2, "expected a CALL: {frame}");
        self.socket
            .send(Message::text(json!([3, frame[1], reply]).to_string()))
            .await
            .unwrap();
        frame[2].as_str().unwrap().to_owned()
    }
}

/// Runs `text` while `drive` acts on a raw station `CP-1`.
async fn run_with_raw<F, Fut>(text: &str, drive: F) -> ScenarioReport
where
    F: FnOnce(Raw) -> Fut,
    Fut: Future<Output = Raw>,
{
    let script = Script::from_toml(text).unwrap();
    let (csms, events) = server().await;
    let deadline = Instant::now() + WAIT;
    let (report, _raw) = tokio::join!(run(&script, &csms, events, deadline), async {
        drive(Raw::connect(&csms, "CP-1").await).await
    });
    csms.shutdown().await;
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_schemas_fails_the_running_step_on_an_invalid_station_call() {
    let started = Instant::now();
    let report = run_with_raw(
        r#"
name = "schemas"
check_schemas = true
[[steps]]
action = "wait_station"
station = "CP-1"
[[steps]]
action = "call"
station = "CP-1"
call = "ClearCache"
expect_status = "Accepted"
[[steps]]
name = "waits long"
action = "wait_call"
call = "DataTransfer"
timeout_ms = 600000
"#,
        |mut raw| async move {
            assert_eq!(raw.serve(json!({"status": "Accepted"})).await, "ClearCache");
            let answer = raw
                .call(
                    "s1",
                    "StatusNotification",
                    json!({"connectorId": 1, "errorCode": "NoError", "status": "Bogus"}),
                )
                .await;
            // The engine refuses it too; the script fails because of `check_schemas`.
            assert_eq!(answer[0], 4, "{answer}");
            raw
        },
    )
    .await;
    assert!(!report.passed, "{report:#?}");
    assert!(started.elapsed() < WAIT, "{:?}", started.elapsed());
    // The StatusNotification follows the ClearCache answer: the `call` step fails if it is
    // still running when the CALL is checked, else the long wait does.
    let failed = report
        .steps
        .iter()
        .position(|step| matches!(step.status, StepStatus::Failed(_)))
        .unwrap();
    assert!(failed == 1 || failed == 2, "{report:#?}");
    let why = reason(&report, failed);
    assert!(
        why.starts_with("check_schemas: the StatusNotification CALL from CP-1 is invalid")
            && why.contains("/status"),
        "{why}"
    );
    let detail = &report.steps[failed].detail;
    assert_eq!(
        detail.expected,
        Some(json!(
            "a StatusNotification request valid against the OCPP 1.6J schema"
        ))
    );
    assert!(
        detail
            .actual
            .as_deref()
            .is_some_and(|a| a.contains("Bogus")),
        "{detail:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_schemas_fails_a_call_whose_answer_is_invalid() {
    let script = |check: bool| {
        format!(
            "name = \"answers\"\ncheck_schemas = {check}\n\
             [[steps]]\naction = \"wait_station\"\nstation = \"CP-1\"\n\
             [[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"GetConfiguration\"\n\
             [[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"ClearCache\"\nexpect_status = \"Accepted\"\n"
        )
    };
    for check in [false, true] {
        let report = run_with_raw(&script(check), |mut raw| async move {
            assert_eq!(
                raw.serve(json!({"configurationKey": "not a list"})).await,
                "GetConfiguration"
            );
            if !check {
                assert_eq!(raw.serve(json!({"status": "Accepted"})).await, "ClearCache");
            }
            raw
        })
        .await;
        if !check {
            assert!(report.passed, "{report:#?}");
            continue;
        }
        assert!(!report.passed, "{report:#?}");
        let why = reason(&report, 1);
        assert!(
            why.starts_with("check_schemas: the answer of CP-1 is invalid: GetConfiguration response violates OCPP 1.6J schema"),
            "{why}"
        );
        assert_eq!(status(&report, 2), &StepStatus::Skipped);
        assert!(
            report.steps[1]
                .detail
                .actual
                .as_deref()
                .is_some_and(|a| a.contains("not a list"))
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_schemas_passes_valid_traffic_and_names_a_version_mismatch() {
    let report = run_with_station(
        r#"
name = "valid"
check_schemas = true
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "wait_call"
call = "Authorize"
timeout_ms = 20000
[[steps]]
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "60" }
expect_status = "Accepted"
[[steps]]
action = "call"
station = "CP-1"
call = "GetConfiguration"
payload = { key = ["HeartbeatInterval"] }
[[steps]]
action = "call"
station = "CP-1"
call = "NoSuchAction"
expect_error = true
"#,
        |station| async move {
            authorize(&station, "TAG1").await;
            station
        },
    )
    .await;
    assert!(report.passed, "{report:#?}");
    let report = run_with_station(
        "name = \"mismatch\"\nocpp_version = \"2.0.1\"\ncheck_schemas = true\n\
         [[steps]]\naction = \"wait_station\"\nstation = \"CP-1\"\nbooted = true\n\
         [[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"ClearCache\"\n",
        |station| async move { station },
    )
    .await;
    // The 1.6 station's own CALLs are not checked against 2.0.1; the answer cannot be.
    assert_eq!(status(&report, 0), &StepStatus::Passed, "{report:#?}");
    assert!(
        reason(&report, 1)
            .contains("CP-1 negotiated OCPP 1.6J, but the script is checked against OCPP 2.0.1"),
        "{report:#?}"
    );
}

/// A prompt and where the test sends the operator's result.
type Asked = (ManualPrompt, oneshot::Sender<Result<(), String>>);

/// Hands every prompt to the test, which answers it.
struct ChannelOperator {
    prompts: mpsc::UnboundedSender<Asked>,
}

/// Does nothing and reports success.
struct Idle;

impl Operator for Idle {
    fn act<'a>(&'a self, _: &'a ManualPrompt) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

impl Operator for ChannelOperator {
    fn act<'a>(&'a self, prompt: &'a ManualPrompt) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.prompts
                .send((prompt.clone(), tx))
                .map_err(|_| "the test is gone".to_owned())?;
            rx.await.map_err(|_| "no answer".to_owned())?
        })
    }
}

fn channel_operator() -> (RunOptions, mpsc::UnboundedReceiver<Asked>) {
    let (prompts, rx) = mpsc::unbounded_channel();
    let options = RunOptions {
        operator: Some(Arc::new(ChannelOperator { prompts })),
        ..RunOptions::default()
    };
    (options, rx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_action_asks_the_operator_and_waits_for_the_call() {
    let (options, mut prompts) = channel_operator();
    let outcome = outcome_with_station(
        r#"
name = "manual"
[vars]
tag = "TAG1"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
name = "present the card"
action = "manual_action"
station = "CP-1"
text = "Present card ${tag}."
call = ["Authorize", "StartTransaction"]
payload_contains = { idTag = "${tag}" }
capture = { seen = "/idTag" }
example = { action = "authorize", id_tag = "${tag}" }
timeout_ms = 20000
[[steps]]
action = "call"
station = "CP-1"
call = "DataTransfer"
payload = { vendorId = "${seen}" }
"#,
        options,
        WAIT,
        |station, _| async move {
            let (prompt, done) = prompts.recv().await.unwrap();
            assert_eq!(
                prompt,
                ManualPrompt {
                    scenario: "manual".to_owned(),
                    station: Some("CP-1".to_owned()),
                    step: 2,
                    step_name: "present the card".to_owned(),
                    text: "Present card TAG1.".to_owned(),
                    call: vec!["Authorize".to_owned(), "StartTransaction".to_owned()],
                    example: Some(json!({"action": "authorize", "id_tag": "TAG1"})),
                    timeout_ms: 20000,
                }
            );
            // The CALL arrives before the operator reports back: it counts.
            authorize(&station, "TAG1").await;
            done.send(Ok(())).unwrap();
            station
        },
    )
    .await;
    let report = &outcome.report;
    assert!(report.passed, "{report:#?}");
    assert_eq!(report.steps[1].detail.action, "manual_action");
    assert_eq!(report.station.as_deref(), Some("CP-1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_confirmation_requires_success_and_observes_traffic_during_the_action() {
    for success in [true, false] {
        let (options, mut prompts) = channel_operator();
        let outcome = outcome_with_station(
            r#"
name = "local action"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
name = "card"
action = "manual_action"
text = "Present the card."
confirm = true
[[steps]]
action = "expect_no_call"
call = "Authorize"
after = "card"
within_ms = 100
"#,
            options,
            WAIT,
            |station, _| async move {
                let (prompt, done) = tokio::time::timeout(WAIT, prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(prompt.call, Vec::<String>::new());
                assert_eq!(prompt.to_json()["call"], "");
                assert!(prompt.line(false).contains("Press Enter"));
                assert!(!prompt.line(true).contains("Press Enter"));
                if success {
                    authorize(&station, "UNEXPECTED").await;
                    done.send(Ok(())).unwrap();
                } else {
                    done.send(Err("card missing".to_owned())).unwrap();
                }
                station
            },
        )
        .await;
        let report = &outcome.report;
        if success {
            assert_eq!(status(report, 1), &StepStatus::Passed);
            assert!(reason(report, 2).contains("UNEXPECTED"), "{report:#?}");
        } else {
            assert!(reason(report, 1).contains("card missing"), "{report:#?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_action_counts_only_calls_after_it_started_and_fails_on_an_operator_error() {
    let (options, mut prompts) = channel_operator();
    let outcome = outcome_with_station(
        r#"
name = "fresh"
[[steps]]
action = "wait_call"
call = "DataTransfer"
timeout_ms = 20000
[[steps]]
action = "manual_action"
text = "Present a card."
call = "Authorize"
timeout_ms = 300
[[steps]]
action = "sleep"
ms = 1
[[cleanup]]
action = "manual_action"
station = "CP-1"
text = "Unplug."
call = "StatusNotification"
timeout_ms = 600000
"#,
        options,
        WAIT,
        |station, _| async move {
            // Arrives before the manual_action starts (the DataTransfer is waited for first).
            authorize(&station, "OLD").await;
            station
                .send(StationCommand::DataTransfer {
                    vendor_id: "v".to_owned(),
                    message_id: None,
                    data: None,
                })
                .await
                .unwrap();
            let (_, done) = prompts.recv().await.unwrap();
            done.send(Ok(())).unwrap();
            let (prompt, done) = prompts.recv().await.unwrap();
            assert_eq!(
                prompt.step_name,
                "cleanup: manual_action CP-1 StatusNotification"
            );
            done.send(Err("the command exited with status 3".to_owned()))
                .unwrap();
            station
        },
    )
    .await;
    let report = &outcome.report;
    assert!(!report.passed, "{report:#?}");
    assert_eq!(
        reason(report, 1),
        "no matching Authorize CALL within 300 ms: no Authorize CALL arrived after the step started"
    );
    assert_eq!(
        report.steps[1].detail.actual.as_deref(),
        Some("none arrived")
    );
    assert_eq!(status(report, 2), &StepStatus::Skipped);
    // The operator's error fails the step at once, not after its ten minutes.
    assert_eq!(
        reason(report, 3),
        "the manual action was not done: the command exited with status 3"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_does_not_use_up_the_timeout_but_an_operator_does() {
    let text = r#"
name = "budget"
[[steps]]
action = "manual_action"
station = "CP-1"
text = "Present a card."
call = "Authorize"
timeout_ms = 20000
[[steps]]
action = "sleep"
ms = 1
"#;
    // Acts after the deadline has passed.
    let late = |station: StationHandle, deadline: Instant| async move {
        tokio::time::sleep_until((deadline + Duration::from_millis(300)).into()).await;
        authorize(&station, "LATE").await;
        station
    };
    let outcome = outcome_with_station(
        text,
        RunOptions::default(),
        Duration::from_millis(500),
        late,
    )
    .await;
    assert!(outcome.report.passed, "{:#?}", outcome.report);
    let options = RunOptions {
        operator: Some(Arc::new(Idle)),
        ..RunOptions::default()
    };
    let outcome = outcome_with_station(text, options, Duration::from_millis(500), late).await;
    assert_eq!(
        reason(&outcome.report, 0),
        "the script --timeout was reached",
        "{:#?}",
        outcome.report
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_timed_out_wait_names_the_newest_call_that_did_not_match() {
    let report = run_with_station(
        r#"
name = "evidence"
[[steps]]
action = "wait_call"
call = "DataTransfer"
timeout_ms = 20000
[[steps]]
action = "wait_call"
station = "CP-1"
call = "Authorize"
payload_contains = { idTag = "WANTED" }
timeout_ms = 300
"#,
        |station| async move {
            authorize(&station, "FIRST").await;
            authorize(&station, "OTHER").await;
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
    assert_eq!(
        reason(&report, 1),
        r#"no matching Authorize CALL within 300 ms; the newest Authorize CALL from CP-1 did not match: {"idTag":"OTHER"}"#
    );
    let detail = &report.steps[1].detail;
    assert_eq!(detail.expected, Some(json!({"idTag": "WANTED"})));
    assert_eq!(
        detail.actual.as_deref(),
        Some(r#"Authorize {"idTag":"OTHER"}"#)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_outcome_lists_the_rules_and_faults_the_script_left() {
    let script = Script::from_toml(
        r#"
name = "left behind"
[[steps]]
action = "respond"
station = "CP-9"
call = "Authorize"
payload = { idTagInfo = { status = "Blocked" } }
[[steps]]
action = "respond"
station = "CP-9"
call = "Heartbeat"
payload = { currentTime = "2026-01-01T00:00:00Z" }
[[steps]]
action = "respond"
station = "CP-9"
call = "Authorize"
payload = { idTagInfo = { status = "Invalid" } }
[[steps]]
action = "clear_respond"
station = "CP-9"
call = "Heartbeat"
[[steps]]
action = "inject_fault"
station = "CP-9"
call = "Heartbeat"
kind = "silence"
times = 2
capture_id = "kept"
[[steps]]
action = "inject_fault"
call = "Authorize"
kind = "call_error"
capture_id = "gone"
[[steps]]
action = "remove_fault"
id = "${gone}"
[[steps]]
action = "faults"
station = "CP-9"
expect_count = 1
"#,
    )
    .unwrap();
    let (csms, events) = server().await;
    let outcome = run_with(
        &script,
        &csms,
        events,
        Instant::now() + WAIT,
        RunOptions::default(),
    )
    .await;
    assert!(outcome.report.passed, "{:#?}", outcome.report);
    assert_eq!(
        outcome.added_rules(),
        [AddedRule {
            scope: Scope {
                station: Some("CP-9".to_owned()),
                protocol: None,
            },
            action: "Authorize".to_owned(),
        }]
    );
    let faults = csms.faults();
    assert_eq!(faults.len(), 1);
    assert_eq!(outcome.added_faults(), [faults[0].id.clone()]);
    // Every station-scoped step named CP-9.
    assert_eq!(outcome.report.station.as_deref(), Some("CP-9"));
    // A single run leaves them in place.
    assert_eq!(csms.scoped_rules(Some("CP-9")).len(), 1);
    let two = Script::from_toml(
        "name = \"two\"\n[[steps]]\naction = \"faults\"\nstation = \"CP-1\"\n[[steps]]\naction = \"faults\"\nstation = \"CP-2\"\n",
    )
    .unwrap();
    let report = run(&two, &csms, csms.subscribe(), Instant::now() + WAIT).await;
    assert!(report.passed, "{report:#?}");
    assert_eq!(report.station, None);
    csms.shutdown().await;
}
