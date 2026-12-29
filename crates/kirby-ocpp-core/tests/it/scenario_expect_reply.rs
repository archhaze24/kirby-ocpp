use std::sync::Arc;
use std::time::Duration;

use kirby_ocpp_core::ocpp::frame::ErrorCode;
use kirby_ocpp_core::scenario::{
    CancelToken, RunStatus, Scenario, ScenarioReport, ScenarioTarget, StepStatus, run_scenario,
    run_scenario_with_events,
};
use kirby_ocpp_core::station::Event;
use kirby_ocpp_core::{Station2, StationConfig, clock::ManualClock, ocpp::Protocol};
use kirby_ocpp_testkit::{Fault, Reply};
use serde_json::json;
use tokio::time::timeout;

use crate::station_support::Rig;

fn load(version: &str, steps: &str) -> Scenario {
    Scenario::from_toml(&format!(
        "name = \"answers\"\nocpp_version = \"{version}\"\n{steps}"
    ))
    .expect("valid scenario")
}

async fn run(station: &impl ScenarioTarget, version: &str, steps: &str) -> ScenarioReport {
    timeout(
        Duration::from_secs(10),
        run_scenario(station, &load(version, steps), &CancelToken::new(), None),
    )
    .await
    .expect("scenario ends")
}

fn failure(report: &ScenarioReport) -> &str {
    report
        .steps
        .iter()
        .find_map(|step| match &step.status {
            StepStatus::Failed(reason) => Some(reason.as_str()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing failure: {report:#?}"))
}

#[test]
fn invalid_patterns_and_reply_steps_are_load_errors() {
    for version in ["1.6", "2.0.1", "2.1"] {
        let invalid = |step: &str, message: &str| {
            let text =
                format!("name = \"invalid\"\nocpp_version = \"{version}\"\n[[steps]]\n{step}");
            let error = Scenario::from_toml(&text).unwrap_err().to_string();
            assert!(error.contains(&format!("step 1: {message}")), "{error}");
        };
        for (pattern, message) in [
            (
                r#"{ "$exists" = true }"#,
                "`$exists` is only allowed as the value of an object key",
            ),
            (
                r#"[{ "$exists" = false }]"#,
                "`$exists` is only allowed as the value of an object key",
            ),
            (r#"{ a = { "$exists" = 1 } }"#, "`$exists` needs a boolean"),
            (
                r#"{ "$foo" = 1 }"#,
                "unknown match operator `$foo` (supported: $exists, $type, $gt, $gte, $lt, $lte, $in, $ne, $datetime, $contains, $size, $integer, $every, $or)",
            ),
            (
                r#"{ "$gt" = 1, a = 1 }"#,
                "a match object cannot mix operators ($...) and plain keys",
            ),
            (
                r#"{ "$type" = "foo" }"#,
                "unknown `$type` `foo` (supported: string, integer, number, boolean, object, array, null)",
            ),
            (r#"{ "$gt" = "1" }"#, "`$gt` needs a number"),
            (r#"{ "$gte" = true }"#, "`$gte` needs a number"),
            (r#"{ "$lt" = "1" }"#, "`$lt` needs a number"),
            (r#"{ "$lte" = [] }"#, "`$lte` needs a number"),
            (r#"{ "$in" = {} }"#, "`$in` needs an array"),
            (r#"{ "$datetime" = false }"#, "`$datetime` must be true"),
        ] {
            for action in ["expect_call", "expect_reply", "send_raw"] {
                let assertion = if action == "send_raw" {
                    format!("expect = {{ payload = {pattern} }}")
                } else {
                    format!("match = {pattern}")
                };
                invalid(
                    &format!("action = \"{action}\"\ncall = \"Heartbeat\"\n{assertion}"),
                    message,
                );
            }
        }
        invalid(
            "action = \"expect_reply\"\ncall = \"Reset\"",
            &format!(
                "action `expect_reply`: `Reset` is not a message the station sends in OCPP {version}"
            ),
        );
        for (field, message) in [
            (
                "error_code = \"InternalError\"",
                "`error_code` needs `error = true`",
            ),
            (
                "error = true\nmatch = {}",
                "`match` cannot be combined with `error = true`",
            ),
            (r#"request = { "$gt" = "1" }"#, "`$gt` needs a number"),
            ("timeout_ms = 0", "`timeout_ms` must be positive"),
            (
                "timeout_ms = 86400001",
                "`timeout_ms` / `ms` must be at most 86400000 (one day)",
            ),
            ("within_ms = 0", "`within_ms` must be positive"),
            (
                "within_ms = 86400001",
                "`within_ms` must be at most 86400000 (one day)",
            ),
        ] {
            invalid(
                &format!("action = \"expect_reply\"\ncall = \"Heartbeat\"\n{field}"),
                message,
            );
        }
    }
    load(
        "2.1",
        "[[steps]]\naction = \"expect_reply\"\ncall = \"NotifySettlement\"",
    );
    for (version, call) in [
        ("2.0.1", "NotifySettlement"),
        ("2.1", "NotifyPeriodicEventStream"),
    ] {
        let error = Scenario::from_toml(&format!(
            "name = \"t\"\nocpp_version = \"{version}\"\n[[steps]]\naction = \"expect_reply\"\ncall = \"{call}\""
        )).unwrap_err().to_string();
        assert!(
            error.contains(&format!(
                "`{call}` is not a message the station sends in OCPP {version}"
            )),
            "{error}"
        );
    }
}

#[test]
fn expect_is_rejected_on_expect_reply() {
    for version in ["1.6", "2.0.1", "2.1"] {
        let error = Scenario::from_toml(&format!(
            r#"
name = "invalid"
ocpp_version = "{version}"
[[steps]]
action = "expect_reply"
call = "Heartbeat"
expect = {{ error = true }}
"#,
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(
                "step 1: `expect` does not apply to expect_reply; use `match` for the answer and `request` for the CALL"
            ),
            "{error}"
        );
    }
}

const BOOT: &str = r#"
[[steps]]
action = "boot"
[[steps]]
action = "expect_reply"
call = "BootNotification"
match = { status = "Accepted", interval = { "$gt" = 0 }, currentTime = { "$datetime" = true } }
timeout_ms = 150
"#;

#[tokio::test]
async fn boot_answer_matches_or_reports_the_pending_reply() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let report = run(&rig.station, "1.6", BOOT).await;
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
    assert_eq!(
        report.steps[1].detail.label,
        "expect_reply BootNotification"
    );

    let pending =
        json!({"status": "Pending", "interval": 60, "currentTime": "2026-11-29T00:00:00Z"});
    let reply = pending.clone();
    rig.csms
        .respond("BootNotification", move |_| Reply::Result(reply.clone()));
    let report = run(&rig.station, "1.6", BOOT).await;
    assert_eq!(
        failure(&report),
        format!(
            "no answer to BootNotification matched within 150 ms; last answer: CALLRESULT {pending}"
        )
    );
    let detail = &report.steps[1].detail;
    assert_eq!(detail.action, "BootNotification");
    assert_eq!(
        detail.expected,
        Some(json!({"match": {
            "status": "Accepted", "interval": {"$gt": 0}, "currentTime": {"$datetime": true}
        }}))
    );
    assert_eq!(detail.actual, Some(json!({"result": pending}).to_string()));
}

#[tokio::test]
async fn start_transaction_answer_checks_payload_and_elapsed_time() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    rig.csms.inject(Fault::silence("StartTransaction"));
    let answer = rig.csms.send_delayed_result(
        rig.csms.mark(),
        "StartTransaction",
        json!({"transactionId": 42, "idTagInfo": {"status": "Accepted"}}),
        Duration::from_millis(35),
        Duration::from_secs(5),
    );
    let steps = r#"
[[steps]]
action = "plug"
connector = 1
[[steps]]
action = "start_tx"
connector = 1
id_tag = "TAG"
[[steps]]
action = "expect_reply"
call = "StartTransaction"
match = { transactionId = { "$type" = "integer" } }
"#;
    let bounded = format!("{steps}\nwithin_ms = 5\n");
    let (answer, report) = tokio::join!(answer, run(&rig.station, "1.6", &bounded));
    answer.unwrap();
    let reason = failure(&report);
    assert!(
        reason.starts_with("answer to StartTransaction took "),
        "{reason}"
    );
    assert!(reason.ends_with(" ms (expected within 5 ms)"), "{reason}");

    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let report = run(&rig.station, "1.6", steps).await;
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
}

#[tokio::test]
async fn heartbeat_callerror_matches_and_the_reply_cursor_is_independent() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    rig.csms.inject(Fault::call_error("Heartbeat").times(2));
    let steps = r#"
[[steps]]
action = "heartbeat"
expect = { error = true }
[[steps]]
action = "expect_call"
call = "Heartbeat"
match = {}
[[steps]]
action = "expect_reply"
call = "Heartbeat"
timeout_ms = 150
"#;
    let report = run(
        &rig.station,
        "1.6",
        &format!("{steps}\nerror = true\nerror_code = \"InternalError\""),
    )
    .await;
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");

    let report = run(&rig.station, "1.6", steps).await;
    assert_eq!(
        failure(&report),
        "no answer to Heartbeat matched within 150 ms; last answer: CALLERROR InternalError: injected CALLERROR"
    );
    let detail = &report.steps[2].detail;
    assert_eq!(detail.expected, Some(json!({})));
    assert_eq!(
        detail.actual,
        Some(
            json!({"error": {
                "code": "InternalError", "description": "injected CALLERROR"
            }})
            .to_string()
        )
    );
}

#[tokio::test]
async fn reply_match_skips_wrong_answers_and_consumes_them_with_the_match() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    rig.csms.inject(Fault::call_error("Heartbeat"));
    let report = run(
        &rig.station,
        "1.6",
        r#"
[[steps]]
action = "heartbeat"
expect = { error = true }
[[steps]]
action = "heartbeat"
[[steps]]
action = "expect_reply"
call = "Heartbeat"
[[steps]]
action = "expect_reply"
call = "Heartbeat"
error = true
timeout_ms = 30
"#,
    )
    .await;
    assert_eq!(report.steps[2].status, StepStatus::Passed, "{report:#?}");
    assert_eq!(failure(&report), "no answer to Heartbeat within 30 ms");
    assert_eq!(report.steps[3].detail.actual, None);
}

#[tokio::test]
async fn reply_wait_fails_if_station_events_were_lost() {
    let rig = Rig::start().await;
    let (events, subscription) = tokio::sync::broadcast::channel(1);
    events.send(Event::StateChanged).unwrap();
    events.send(Event::StateChanged).unwrap();
    let scenario = load(
        "1.6",
        "[[steps]]\naction = \"expect_reply\"\ncall = \"Heartbeat\"",
    );
    let report = timeout(
        Duration::from_secs(5),
        run_scenario_with_events(
            &rig.station,
            &scenario,
            &CancelToken::new(),
            None,
            subscription,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        failure(&report),
        "the scenario runner fell behind and 1 station events were dropped; answers may have been missed, so `expect_reply` cannot be trusted"
    );
}

#[tokio::test]
async fn malformed_boot_answer_fails_response_schema_validation() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    rig.csms.inject(Fault::invalid_payload(
        "BootNotification",
        json!({
            "status": "Accepted", "currentTime": "2026-11-29T00:00:00Z"
        }),
    ));
    let report = run(
        &rig.station,
        "1.6",
        r#"
[[steps]]
action = "boot"
expect = { error = true }
[[steps]]
action = "expect_reply"
call = "BootNotification"
error = false
"#,
    )
    .await;
    let reason = failure(&report);
    assert!(
        reason.starts_with("the answer to BootNotification violates its response schema: "),
        "{reason}"
    );
    assert!(reason.contains("interval"), "{reason}");
    assert_eq!(
        report.steps[1].detail.expected,
        Some(json!({"error": false}))
    );
}

#[tokio::test]
async fn v201_transaction_and_automatic_status_answers_are_observed() {
    let csms = crate::station2_support::v201_csms().await;
    csms.respond("TransactionEvent", |_| {
        Reply::Result(json!({"idTokenInfo": {"status": "Accepted"}}))
    });
    let mut config = StationConfig::new(csms.url()).without_persistence();
    config.protocol = Protocol::V201;
    config.ws_subprotocol = "ocpp2.0.1".to_owned();
    let (station, task) = Station2::spawn(config, Arc::new(ManualClock::new(chrono::Utc::now())));
    let report = run(
        &station,
        "2.0.1",
        r#"
[[steps]]
action = "connect"
[[steps]]
action = "wait_for"
condition = { kind = "registration", status = "Accepted" }
[[steps]]
action = "expect_reply"
call = "StatusNotification"
match = {}
[[steps]]
action = "plug"
evse = 1
[[steps]]
action = "start_tx"
evse = 1
id_token = "TAG"
[[steps]]
action = "expect_reply"
call = "TransactionEvent"
match = { idTokenInfo = { status = "Accepted" } }
"#,
    )
    .await;
    task.abort();
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
}

#[tokio::test]
async fn call_and_raw_payload_expectations_share_match_operators() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let report = run(
        &rig.station,
        "1.6",
        r#"
[[steps]]
action = "send_raw"
call = "DataTransfer"
payload = { vendorId = "acme" }
expect = { payload = { status = { "$in" = ["Accepted", "UnknownVendorId"] } } }
[[steps]]
action = "expect_call"
call = "DataTransfer"
match = { vendorId = { "$type" = "string" }, data = { "$exists" = false } }
"#,
    )
    .await;
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
}

async fn status_reply_requests(
    station: &impl ScenarioTarget,
    version: &str,
    fields: &str,
    status_key: &str,
) {
    let vars = "[vars]\nexpected_status = \"Unavailable\"\n";
    let available = format!(
        r#"
[[steps]]
action = "send_raw"
call = "StatusNotification"
payload = {{ {fields}, {status_key} = "Available" }}
expect = {{ error = true }}
"#,
    );
    let filter = format!(
        r#"
[[steps]]
action = "expect_reply"
call = "StatusNotification"
request = {{ {status_key} = "${{expected_status}}" }}
timeout_ms = 100
"#,
    );
    let timeout_steps = format!("{vars}{available}{filter}error = true\n");
    let report = run(station, version, &timeout_steps).await;
    assert_eq!(report.steps[0].status, StepStatus::Passed, "{report:#?}");
    assert_eq!(report.status, RunStatus::Failed, "{report:#?}");
    assert!(failure(&report).contains("within 100 ms"), "{report:#?}");
    assert_eq!(
        report.steps[1].detail.expected,
        Some(json!({"request": {(status_key): "Unavailable"}, "error": true}))
    );
    let steps = format!(
        r#"{vars}{available}
[[steps]]
action = "send_raw"
call = "StatusNotification"
payload = {{ {fields}, {status_key} = "Unavailable" }}
{filter}
[[steps]]
action = "expect_reply"
call = "StatusNotification"
error = true
error_code = "InternalError"
timeout_ms = 100
"#,
    );
    let report = run(station, version, &steps).await;
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
}

#[tokio::test]
async fn reply_request_pattern_selects_status_notification_v16() {
    let mut rig = Rig::start().await;
    rig.csms.respond("StatusNotification", |p| {
        if p["status"] == "Available" && p["info"] == "scenario request" {
            Reply::Error(ErrorCode::InternalError, "available".into())
        } else {
            Reply::Result(json!({}))
        }
    });
    rig.connect_booted().await;
    status_reply_requests(
        &rig.station,
        "1.6",
        r#"connectorId = 1, errorCode = "NoError", info = "scenario request""#,
        "status",
    )
    .await;
    rig.shutdown().await;
}

#[tokio::test]
async fn reply_request_pattern_selects_status_notification_v201() {
    let csms = crate::station2_support::v201_csms().await;
    csms.respond("StatusNotification", |p| {
        if p["connectorStatus"] == "Available" && p["timestamp"] == "2026-11-29T00:00:00Z" {
            Reply::Error(ErrorCode::InternalError, "available".into())
        } else {
            Reply::Result(json!({}))
        }
    });
    let mut config = StationConfig::new(csms.url()).without_persistence();
    config.protocol = Protocol::V201;
    config.ws_subprotocol = "ocpp2.0.1".to_owned();
    let (station, task) = Station2::spawn(config, Arc::new(ManualClock::new(chrono::Utc::now())));
    station.connect().await.unwrap();
    crate::station2_support::wait_booted(&station).await;
    status_reply_requests(
        &station,
        "2.0.1",
        r#"timestamp = "2026-11-29T00:00:00Z", evseId = 1, connectorId = 1"#,
        "connectorStatus",
    )
    .await;
    station.shutdown().await.unwrap();
    timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn reply_numeric_operand_placeholders_are_validated_after_substitution() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let invalid_operand = Some("`$gt` needs a number or an RFC 3339 timestamp");
    for (interval, operand, reason) in [
        (6, "5", None),
        (
            5,
            "5",
            Some("no answer to BootNotification matched within 100 ms"),
        ),
        (6, r#""5""#, invalid_operand),
        (6, r#""${other}""#, invalid_operand),
    ] {
        rig.csms.respond("BootNotification", move |_| {
            Reply::Result(json!({
                "status": "Accepted", "interval": interval, "currentTime": "2026-11-29T00:00:00Z"
            }))
        });
        let report = run(
            &rig.station,
            "1.6",
            &format!(
                r#"
[vars]
min_interval = {operand}
[[steps]]
action = "boot"
[[steps]]
action = "expect_reply"
call = "BootNotification"
match = {{ interval = {{ "$gt" = "${{min_interval}}" }} }}
timeout_ms = 100
"#,
            ),
        )
        .await;
        if let Some(reason) = reason {
            if reason.starts_with('`') {
                assert_eq!(failure(&report), reason);
            } else {
                assert!(failure(&report).starts_with(reason), "{report:#?}");
            }
        } else {
            assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
        }
    }
    rig.shutdown().await;
}
