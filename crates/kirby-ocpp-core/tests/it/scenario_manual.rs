//! `manual_action` steps and the `wait_boot` header key.

use std::time::Duration;

use kirby_ocpp_core::scenario::{
    Action, CancelToken, RunStatus, Scenario, ScenarioProgress, StepStatus, Vars, WaitBoot,
    run_scenario_with_events, run_scenario_with_vars,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::station_support::Rig;

const LIMIT: Duration = Duration::from_secs(10);

fn load(version: &str, body: &str) -> Result<Scenario, String> {
    Scenario::from_toml(&format!(
        "name = \"manual\"\nocpp_version = \"{version}\"\n{body}"
    ))
    .map_err(|e| e.to_string())
}

fn step(version: &str, fields: &str) -> Result<Scenario, String> {
    load(
        version,
        &format!("[[steps]]\naction = \"manual_action\"\ntext = \"Do it.\"\n{fields}"),
    )
}

#[test]
fn manual_action_loads_with_defaults_and_a_canonical_call() {
    for (version, call) in [("1.6", "reset"), ("2.0.1", "reset"), ("2.1", "RESET")] {
        let scenario = step(version, &format!("call = \"{call}\"")).unwrap();
        let Action::ManualAction {
            call,
            timeout_ms,
            example,
            matches,
            ..
        } = &scenario.steps[0].action
        else {
            panic!("{:?}", scenario.steps[0].action);
        };
        assert_eq!(call, "Reset", "{version}");
        assert_eq!(*timeout_ms, 300_000);
        assert!(example.is_none() && matches.is_none());
        assert_eq!(scenario.steps[0].stable_label(), "manual_action Reset");
        assert!(scenario.waits_for_operator());
    }
    let plain = load("1.6", "[[steps]]\naction = \"heartbeat\"").unwrap();
    assert!(!plain.waits_for_operator());
}

#[test]
fn manual_action_bad_shapes_are_load_errors() {
    for version in ["1.6", "2.0.1", "2.1"] {
        for (fields, message) in [
            (
                "call = \"BootNotification\"",
                "action `manual_action`: `BootNotification` is sent by the station; a `manual_action` waits for a command the CSMS sends (e.g. Reset)",
            ),
            ("call = \"Bogus\"", "Bogus"),
            (
                "call = \"Reset\"\ntimeout_ms = 0",
                "`timeout_ms` must be positive",
            ),
            (
                "call = \"Reset\"\ntimeout_ms = 86400001",
                "`timeout_ms` must be at most 86400000 (one day)",
            ),
            (
                "call = \"Reset\"\nexample = 1",
                "`example` must be a table (the CALL payload)",
            ),
            (
                "call = \"Reset\"\nexample = { bogus = 1 }",
                "`example` is not a valid Reset request",
            ),
            (
                "call = \"Reset\"\nmatch = { \"$bogus\" = 1 }",
                "unknown match operator `$bogus`",
            ),
            ("call = \"Reset\"\nexpect = { status = \"x\" }", "expect"),
            ("call = \"Reset\"\nunknown = 1", "unknown field `unknown`"),
        ] {
            let error = step(version, fields).unwrap_err();
            assert!(error.contains(message), "{version} {fields}: {error}");
        }
        for text in ["", &"x".repeat(1001)] {
            let error = load(
                version,
                &format!(
                    "[[steps]]\naction = \"manual_action\"\ncall = \"Reset\"\ntext = \"{text}\""
                ),
            )
            .unwrap_err();
            assert!(
                error.contains("`text` must be 1 to 1000 characters"),
                "{error}"
            );
        }
    }
    // The example is a request of the file's protocol and must satisfy `match`.
    let error = step(
        "1.6",
        "call = \"Reset\"\nmatch = { type = \"Hard\" }\nexample = { type = \"Soft\" }",
    )
    .unwrap_err();
    assert!(
        error.contains("`example` does not satisfy `match`"),
        "{error}"
    );
    step(
        "2.0.1",
        "call = \"Reset\"\nmatch = { type = \"OnIdle\", evseId = { \"$exists\" = false } }\nexample = { type = \"OnIdle\" }",
    )
    .unwrap();
    let error = step("2.0.1", "call = \"Reset\"\nexample = { type = \"Soft\" }").unwrap_err();
    assert!(error.contains("not a valid Reset request"), "{error}");
    // Placeholders are checked when the step runs; `capture` is allowed.
    step(
        "2.0.1",
        "call = \"${command}\"\nexample = { type = \"${kind}\" }\ncapture = { kind = \"/type\" }",
    )
    .unwrap();
    // 2.1-only commands need a 2.1 file.
    step("2.1", "call = \"SetDefaultTariff\"").unwrap();
    assert!(
        step("2.0.1", "call = \"SetDefaultTariff\"")
            .unwrap_err()
            .contains("unknown OCPP 2.0.1 action `SetDefaultTariff`")
    );
}

#[test]
fn manual_batch_checks_the_field_sizes_match_and_unsplit_example() {
    let batch = r#"batch = { field = "key", sizes = [4, 1] }"#;
    let pattern = r#"match = { key = { "$type" = "array" } }"#;
    let parse = |fields: &str| step("1.6", &format!("call = 'GetConfiguration'\n{fields}"));
    for (fields, message) in [
        (batch.to_owned(), "`match`"),
        (format!("{batch}\nmatch = {{ other = [] }}"), "`match`"),
        (
            format!("{batch}\nmatch = {{ key = [], other = [] }}"),
            "`match`",
        ),
        (
            format!("{batch}\n{pattern}\nexample = {{ key = ['A'] }}"),
            "`example`",
        ),
        (format!("{batch}\n{pattern}\nexample = {{}}"), "`example`"),
        (
            format!("{batch}\n{pattern}\nexample = {{ key = ['${{key}}'] }}"),
            "`example`",
        ),
    ] {
        let error = parse(&fields).unwrap_err();
        assert!(error.contains(message), "{fields}: {error}");
    }
    for invalid in [
        "field = '', sizes = [4, 1]",
        "field = 'key${n}', sizes = [4, 1]",
        "field = 'key', sizes = [1]",
        "field = 'key', sizes = [0, 1]",
        "field = 'key', sizes = [1024, 1]",
        "field = 'key', sizes = [9223372036854775807, 9223372036854775807, 4]",
        "field = 'key', sizes = [1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1]",
        "field = 'key', sizes = [4, 1], order = true",
    ] {
        let fields = format!("{pattern}\nbatch = {{ {invalid} }}");
        assert!(parse(&fields).is_err(), "{fields}");
    }
    parse(&format!(
        "{pattern}\nbatch = {{ field = 'key', sizes = [512, 512] }}"
    ))
    .unwrap();
    assert!(
        load(
            "1.6",
            &format!(
                "[[steps]]\naction = 'expect_call'\ncall = 'GetConfiguration'\n{batch}\n{pattern}"
            )
        )
        .is_err()
    );
    for version in ["2.0.1", "2.1"] {
        step(
            version,
            r#"
call = "GetVariables"
batch = { field = "getVariableData", sizes = [1, 1] }
match = { getVariableData = { "$contains" = [{ variable = { name = "A" } }, { variable = { name = "B" } }] } }
example = { getVariableData = [
    { component = { name = "X" }, variable = { name = "A" } },
    { component = { name = "X" }, variable = { name = "B" } },
] }
"#,
        )
        .unwrap();
    }
}

const BATCH: &str = r#"
call = "GetConfiguration"
batch = { field = "key", sizes = [4, 1] }
match = { key = { "$contains" = ["A", "B", "C", "D", "E"] } }
example = { key = ["A", "B", "C", "D", "E"] }
timeout_ms = 2000
"#;

#[tokio::test]
async fn manual_batch_prompts_once_captures_in_order_and_selects_the_last_reply() {
    for (first, last) in [
        (json!(["E"]), json!(["B", "A", "D", "C"])),
        (json!(["E", "B", "A", "D"]), json!(["C"])),
    ] {
        let mut rig = Rig::start().await;
        rig.connect_booted().await;
        let scenario = step(
            "1.6",
            &format!(
                r#"{BATCH}
capture = {{ keys = "/key" }}

[[steps]]
action = "expect_reply"
call = "GetConfiguration"
for_last_call = true
request = {{ key = {last} }}
match = {{ unknownKey = {last} }}

[[steps]]
action = "expect_call"
call = "GetConfiguration"
match = {{ key = "${{keys}}" }}
"#
            ),
        )
        .unwrap();
        let events = rig.station.subscribe();
        let (tx, mut rx) = mpsc::unbounded_channel();
        for keys in [first, last, json!(["E", "B", "A", "D", "C"])] {
            rig.csms
                .send_call("GetConfiguration", json!({"key": keys}))
                .await
                .unwrap();
        }
        let report = timeout(
            LIMIT,
            run_scenario_with_events(
                &rig.station,
                &scenario,
                &CancelToken::new(),
                Some(&tx),
                events,
            ),
        )
        .await
        .unwrap();
        assert!(report.passed, "{report:#?}");
        let mut prompts = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let ScenarioProgress::ManualAction { example, .. } = event {
                prompts.push(example.unwrap());
            }
        }
        assert_eq!(prompts, [json!({"key": ["A", "B", "C", "D", "E"]})]);
        rig.shutdown().await;
    }
}

#[tokio::test]
async fn manual_batch_rejects_bad_splits_and_duplicate_items_without_skipping_calls() {
    let scenario = step("1.6", BATCH).unwrap();
    for (chunks, reason) in [
        (vec![json!(["A", "B", "C", "D", "E"])], "sizes"),
        (vec![json!(["A", "B", "C"]), json!(["D", "E"])], "sizes"),
        (
            vec![json!(["A"]), json!(["A"]), json!(["B", "C", "D", "E"])],
            "sizes",
        ),
        (vec![json!(["A", "B", "C", "D"]), json!(["D"])], "match"),
    ] {
        let mut rig = Rig::start().await;
        rig.connect_booted().await;
        let events = rig.station.subscribe();
        for keys in chunks {
            rig.csms
                .send_call("GetConfiguration", json!({"key": keys}))
                .await
                .unwrap();
        }
        let report = timeout(
            LIMIT,
            run_scenario_with_events(&rig.station, &scenario, &CancelToken::new(), None, events),
        )
        .await
        .unwrap();
        let failed = &report.steps[0];
        assert!(
            matches!(&failed.status, StepStatus::Failed(message) if message.contains(reason)),
            "{report:#?}"
        );
        let expected = failed.detail.expected.as_ref().unwrap();
        assert_eq!(expected["batch"]["sizes"], json!([4, 1]));
        assert_eq!(
            expected["match"]["key"]["$contains"],
            json!(["A", "B", "C", "D", "E"])
        );
        if reason == "match" {
            assert_eq!(
                failed.detail.actual.as_deref(),
                Some(r#"{"key":["A","B","C","D","D"]}"#)
            );
        }
        rig.shutdown().await;
    }
}

#[test]
fn wait_boot_is_a_header_key() {
    let scenario = |extra: &str| {
        Scenario::from_toml(&format!(
            "name = \"w\"\nocpp_version = \"2.0.1\"\n{extra}\n[[steps]]\naction = \"heartbeat\""
        ))
    };
    assert_eq!(scenario("").unwrap().wait_boot, WaitBoot::Accepted);
    assert_eq!(
        scenario("wait_boot = \"accepted\"").unwrap().wait_boot,
        WaitBoot::Accepted
    );
    assert_eq!(
        scenario("wait_boot = \"answered\"").unwrap().wait_boot,
        WaitBoot::Answered
    );
    let error = scenario("wait_boot = \"booted\"").unwrap_err().to_string();
    assert!(
        error.contains("`wait_boot` must be \"accepted\" or \"answered\", not `booted`"),
        "{error}"
    );
    assert!(scenario("wait_boot = 1").is_err());
}

#[tokio::test]
async fn manual_action_prompts_with_substituted_text_and_waits_for_the_command() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let scenario = load(
        "1.6",
        r#"
[vars]
key = "HeartbeatInterval"

[[steps]]
name = "the CSMS asks for the key"
action = "manual_action"
text = "Ask station ${station_id} for ${key}."
call = "GetConfiguration"
match = { key = ["${key}"] }
example = { key = ["${key}"] }
timeout_ms = 5000
capture = { asked = "/key/0" }

[[steps]]
action = "expect_call"
call = "GetConfiguration"
direction = "in"
match = { key = ["${asked}"] }
timeout_ms = 200
"#,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = rig.station.config().charge_point_id.clone();
    let csms = &rig.csms;
    let operator = async {
        loop {
            match rx.recv().await {
                Some(ScenarioProgress::ManualAction {
                    index,
                    name,
                    text,
                    call,
                    example,
                    timeout_ms,
                }) => {
                    let example = example.expect("example");
                    csms.send_call(&call, example.clone()).await.unwrap();
                    return (index, name, text, call, example, timeout_ms);
                }
                Some(_) => {}
                None => panic!("no prompt"),
            }
        }
    };
    let cancel = CancelToken::new();
    let no_vars = Vars::new();
    let (report, prompt) = timeout(LIMIT, async {
        tokio::join!(
            run_scenario_with_vars(&rig.station, &scenario, &cancel, Some(&tx), &no_vars, 1),
            operator
        )
    })
    .await
    .expect("scenario ends");
    assert_eq!(
        prompt,
        (
            0,
            "the CSMS asks for the key".to_owned(),
            format!("Ask station {id} for HeartbeatInterval."),
            "GetConfiguration".to_owned(),
            json!({"key": ["HeartbeatInterval"]}),
            5000
        )
    );
    // The step consumed the CALL like an `expect_call` would: the next one does not see it.
    assert_eq!(report.status, RunStatus::Failed, "{report:#?}");
    assert_eq!(report.steps[0].status, StepStatus::Passed, "{report:#?}");
    let StepStatus::Failed(reason) = &report.steps[1].status else {
        panic!("{report:#?}");
    };
    assert!(reason.contains("timed out after 200 ms waiting for a GetConfiguration CALL"));
    rig.shutdown().await;
}

#[tokio::test]
async fn manual_action_counts_a_command_that_arrived_before_it_and_shares_the_cursor() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let events = rig.station.subscribe();
    for key in ["A", "B"] {
        rig.csms
            .send_call("GetConfiguration", json!({"key": [key]}))
            .await
            .unwrap();
    }
    let scenario = load(
        "1.6",
        r#"
[[steps]]
action = "manual_action"
text = "Ask for B."
call = "GetConfiguration"
match = { key = ["B"] }
timeout_ms = 2000

[[steps]]
action = "expect_call"
call = "GetConfiguration"
direction = "in"
timeout_ms = 200
"#,
    )
    .unwrap();
    // No progress channel: the step runs as the `expect_call` it is.
    let report = timeout(
        LIMIT,
        kirby_ocpp_core::scenario::run_scenario_subscribed(
            &rig.station,
            &scenario,
            &CancelToken::new(),
            None,
            &Vars::new(),
            1,
            events,
        ),
    )
    .await
    .expect("scenario ends");
    assert_eq!(report.steps[0].status, StepStatus::Passed, "{report:#?}");
    // `A` came before `B` and was consumed with it.
    assert!(
        matches!(&report.steps[1].status, StepStatus::Failed(reason) if reason.contains("timed out")),
        "{report:#?}"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn a_failed_cancel_token_fails_the_waiting_step_with_its_reason() {
    let mut rig = Rig::start().await;
    rig.connect_booted().await;
    let scenario = load(
        "1.6",
        r#"
[[steps]]
action = "manual_action"
text = "Clear the cache."
call = "ClearCache"
timeout_ms = 60000

[[steps]]
action = "heartbeat"
"#,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = CancelToken::new();
    let driver = async {
        loop {
            match rx.recv().await {
                Some(ScenarioProgress::ManualAction { .. }) => {
                    cancel.fail("the driver failed");
                    // A later reason or a plain cancel does not replace the first one.
                    cancel.fail("another reason");
                    cancel.cancel();
                    return;
                }
                Some(_) => {}
                None => panic!("no prompt"),
            }
        }
    };
    let no_vars = Vars::new();
    let (report, ()) = timeout(LIMIT, async {
        tokio::join!(
            run_scenario_with_vars(&rig.station, &scenario, &cancel, Some(&tx), &no_vars, 1),
            driver
        )
    })
    .await
    .expect("the step fails long before its timeout");
    assert_eq!(report.status, RunStatus::Failed, "{report:#?}");
    assert!(
        !report.cancelled,
        "a reason is a failure, not a cancelled run"
    );
    assert_eq!(
        report.steps[0].status,
        StepStatus::Failed("the driver failed".to_owned()),
        "{report:#?}"
    );
    assert_eq!(report.steps[1].status, StepStatus::Skipped, "{report:#?}");
    // Without a reason the token keeps "cancelled".
    let plain = CancelToken::new();
    plain.cancel();
    plain.fail("too late");
    assert_eq!(plain.reason(), None);
    rig.shutdown().await;
}
