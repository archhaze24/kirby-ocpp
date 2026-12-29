//! The CSMS checks end to end: every scenario in `conformance/csms/` runs on a fresh station
//! against a plain `kirby-csms` (default answers, no script) and must pass with the default
//! variables. A CSMS with a rule that answers a blocked token `Accepted` must fail the
//! matching check, and a CSMS that sends another command than the one a `manual_action` asks
//! for must fail that check.
//!
//! `manual_action` steps are acted on through the stdin commands of `kirby-csms`: the test
//! sends the step's `example` as a CALL. The scenarios in `registration/` start on a station
//! whose first BootNotification is answered `Pending` (a one-time `invalid_payload` fault for
//! that station id); `TC_B_30_CSMS` also runs after a `Rejected` answer. Each scenario uses
//! its own station id, so stations never take over each other's session. A CSMS without the
//! registration gate cannot be started from the command line: the core test
//! `registration_gate.rs` covers that case.

use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kirby_ocpp_core::link_view::{LinkSnapshot, StationLike};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{
    Action, CancelToken, Scenario, ScenarioProgress, ScenarioReport, ScenarioTarget, Vars,
    WaitBoot, run_scenario_subscribed,
};
use kirby_ocpp_core::{Station, Station2, StationConfig, SystemClock};
use serde_json::{Value, json};
use tokio::sync::mpsc;

#[path = "common/coverage.rs"]
mod coverage;

use coverage::{Checked, Side};

/// The CSMS side of Part 6: `conformance/csms/` and `docs/csms-coverage.md`.
const CSMS: Side = Side {
    dir: "csms",
    suffix: "_CSMS",
    label: "CSMS",
    page: "csms-coverage.md",
    intro: "# CSMS check coverage\n\n\
         Every CSMS test case of OCPP Part 6 (OCPP 2.0.1 Edition 4 and OCPP 2.1 Edition 2), with the [CSMS check](scenarios.md#csms-checks) that follows it. \
         The requirements are the functional requirement ids of Part 2 that the test case names (the use cases when it names none). \
         A check that passes shows that the central system answered as the test case expects in that run; it is not a certification. \
         How each check differs from its test case is listed in the [OCPP 2.0.1 conformance notes](OCPP_2.0.1_CONFORMANCE.md#csms-checks).\n\n\
         This page is generated from [`conformance/csms/test-cases.toml`](../conformance/csms/test-cases.toml) (the test cases), \
         [`conformance/csms/coverage.toml`](../conformance/csms/coverage.toml) (why a case has no check) and the checks; \
         `crates/kirby-csms/tests/csms_checks.rs` fails when it is out of date.\n\n\
         ## Summary\n\n\
         | Block | 2.0.1 cases | 2.0.1 checked | 2.1 cases | 2.1 checked |\n\
         | --- | --- | --- | --- | --- |\n",
    update_env: "CSMS_COVERAGE_UPDATE",
    test_binary: "csms_checks",
};

/// Longest a station may take to connect and boot.
const BOOT_WAIT: Duration = Duration::from_secs(30);
/// Longest one scenario may run (each takes a few seconds at most against `kirby-csms`).
const RUN_WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(25);

static NEXT_STATION: AtomicUsize = AtomicUsize::new(1);

fn station_id() -> String {
    format!("CP-CHECK-{}", NEXT_STATION.fetch_add(1, Ordering::Relaxed))
}

fn checks_dir(set: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/csms")
        .join(set)
}

/// The `.toml` files of one set (its top level only), sorted by name.
fn files(set: &str) -> Vec<PathBuf> {
    let dir = checks_dir(set);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{} exists: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    files
}

/// The scenarios of one set in the order of their file names.
fn checks(set: &str) -> Vec<Scenario> {
    files(set)
        .iter()
        .map(|path| {
            Scenario::load(path).unwrap_or_else(|e| panic!("{} loads: {e}", path.display()))
        })
        .collect()
}

/// A running `kirby-csms` that is killed when dropped, with everything it printed.
struct Csms {
    child: Child,
    stdin: Mutex<ChildStdin>,
    output: Arc<Mutex<Vec<String>>>,
    next_tag: AtomicUsize,
}

impl Drop for Csms {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pump<R: std::io::Read + Send + 'static>(pipe: R, sink: &Arc<Mutex<Vec<String>>>) {
    let sink = Arc::clone(sink);
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if let Ok(mut lines) = sink.lock() {
                lines.push(line);
            }
        }
    });
}

impl Csms {
    /// Starts the CSMS with the default answers (plus `extra` arguments) and stdin commands,
    /// and waits for the address it listens on.
    fn start(extra: &[&std::ffi::OsStr]) -> (Self, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
        for (key, _) in std::env::vars() {
            if key.starts_with("KIRBY_CSMS_") {
                command.env_remove(key);
            }
        }
        command
            .args(["--listen", "127.0.0.1:0", "--json", "--no-tui"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("kirby-csms starts");
        let output = Arc::new(Mutex::new(Vec::new()));
        pump(child.stdout.take().expect("stdout"), &output);
        pump(child.stderr.take().expect("stderr"), &output);
        let stdin = Mutex::new(child.stdin.take().expect("stdin"));
        let mut csms = Self {
            child,
            stdin,
            output,
            next_tag: AtomicUsize::new(1),
        };
        let deadline = Instant::now() + BOOT_WAIT;
        let addr = loop {
            let found = csms.output.lock().unwrap().iter().find_map(|line| {
                let v: Value = serde_json::from_str(line).ok()?;
                (v["type"] == "listening").then(|| v["addr"].as_str().map(str::to_owned))?
            });
            if let Some(addr) = found {
                break addr;
            }
            if let Some(status) = csms.child.try_wait().expect("try_wait") {
                panic!("kirby-csms exited ({status})\n{}", csms.dump());
            }
            assert!(
                Instant::now() < deadline,
                "kirby-csms did not report its address\n{}",
                csms.dump()
            );
            thread::sleep(POLL);
        };
        (csms, addr)
    }

    /// Writes one stdin command; returns its tag.
    fn send(&self, mut command: Value) -> String {
        let tag = format!("t{}", self.next_tag.fetch_add(1, Ordering::Relaxed));
        command["id"] = Value::String(tag.clone());
        let mut stdin = self.stdin.lock().unwrap();
        writeln!(stdin, "{command}").expect("stdin line");
        stdin.flush().expect("stdin flush");
        tag
    }

    /// Writes a stdin command and waits for its answer line.
    fn command(&self, command: Value) -> Value {
        let tag = self.send(command);
        let deadline = Instant::now() + BOOT_WAIT;
        loop {
            let answer = self.output.lock().unwrap().iter().find_map(|line| {
                let v: Value = serde_json::from_str(line).ok()?;
                (v["id"] == tag.as_str()).then_some(v)
            });
            if let Some(answer) = answer {
                return answer;
            }
            assert!(
                Instant::now() < deadline,
                "no answer to {tag}\n{}",
                self.dump()
            );
            thread::sleep(POLL);
        }
    }

    fn dump(&self) -> String {
        let lines = self.output.lock().unwrap();
        let start = lines.len().saturating_sub(40);
        lines[start..]
            .iter()
            .map(|l| l.chars().take(300).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn config(addr: &str, protocol: Protocol, id: &str) -> StationConfig {
    let mut config = StationConfig::new(format!("ws://{addr}/ocpp")).with_charge_point_id(id);
    config.persist = false;
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config
}

/// How the first BootNotification of a `registration/` scenario is answered.
fn first_boot_answer(scenario: &Scenario) -> Option<&'static str> {
    (scenario.wait_boot == WaitBoot::Answered).then_some("Pending")
}

/// The interval of the forced first answer: short where the scenario waits for the station to
/// boot again by itself.
fn first_boot_interval(scenario: &Scenario) -> u64 {
    if matches!(scenario.name.as_str(), "TC_B_02_CSMS" | "csms-boot-pending") {
        1
    } else {
        300
    }
}

/// Runs `scenario` on a fresh station of its protocol against `csms` and returns the report.
/// The `example` of every `manual_action` is sent as the CSMS command.
async fn run(csms: &Csms, addr: &str, scenario: &Scenario) -> ScenarioReport {
    run_answered(csms, addr, scenario, first_boot_answer(scenario)).await
}

/// [`run`] with the first BootNotification answered `first_boot` (`None`: the default answer).
async fn run_answered(
    csms: &Csms,
    addr: &str,
    scenario: &Scenario,
    first_boot: Option<&str>,
) -> ScenarioReport {
    let id = station_id();
    let protocol = scenario.protocol();
    if let Some(status) = first_boot {
        let token = protocol.token();
        let payload = json!({
            "status": status,
            "interval": first_boot_interval(scenario),
            "currentTime": "2026-12-01T00:00:00Z",
        });
        let answer = csms.command(json!({
            "cmd": "faults", "op": "inject", "action": "BootNotification",
            "kind": "invalid_payload", "times": 1, "station": id, "protocol": token,
            "payload": payload,
        }));
        assert_eq!(answer["injected"], true, "{answer}\n{}", csms.dump());
    }
    let mut config = config(addr, protocol, &id);
    config.hardware.evse_reset = scenario.tags.iter().any(|tag| tag == "evse-reset");
    config.hardware.detachable_cable = scenario.tags.iter().any(|tag| tag == "detachable-cable");
    match protocol {
        Protocol::V16 => {
            let (handle, join) = Station::spawn(config, Arc::new(SystemClock));
            let report = run_on(csms, &handle, scenario).await;
            join.await.ok();
            report
        }
        Protocol::V201 | Protocol::V21 => {
            let (handle, join) = Station2::spawn(config, Arc::new(SystemClock));
            let report = run_on(csms, &handle, scenario).await;
            join.await.ok();
            report
        }
        other => panic!("{}: no check set for {other:?}", scenario.name),
    }
}

async fn run_on<H: StationLike + ScenarioTarget>(
    csms: &Csms,
    handle: &H,
    scenario: &Scenario,
) -> ScenarioReport {
    let name = &scenario.name;
    let id = handle.config().charge_point_id.clone();
    let cancel = CancelToken::new();
    let vars = Vars::default();
    let events = StationLike::subscribe(handle);
    handle.connect().await.unwrap();
    tokio::time::timeout(
        BOOT_WAIT,
        handle
            .watch_snapshot()
            .wait_for(|s| s.boot_reached(scenario.wait_boot)),
    )
    .await
    .unwrap_or_else(|_| panic!("{name}: the station did not boot"))
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let operator = async {
        while let Some(event) = rx.recv().await {
            if let ScenarioProgress::ManualAction {
                call,
                example: Some(example),
                ..
            } = event
            {
                csms.send(json!({"station": id, "action": call, "payload": example}));
            }
        }
    };
    let run = async {
        let report =
            run_scenario_subscribed(handle, scenario, &cancel, Some(&tx), &vars, 1, events).await;
        drop(tx);
        report
    };
    let (report, ()) = tokio::time::timeout(RUN_WAIT, async { tokio::join!(run, operator) })
        .await
        .unwrap_or_else(|_| panic!("{name}: stalled for {RUN_WAIT:?}"));
    handle.shutdown().await.ok();
    report
}

/// Runs every scenario of `set` against one plain `kirby-csms`.
async fn every_check_of(set: &str) {
    let (csms, addr) = Csms::start(&[]);
    let mut failed = Vec::new();
    for scenario in checks(set) {
        let report = run(&csms, &addr, &scenario).await;
        if !report.passed {
            failed.push(format!("{} failed: {report:#?}", scenario.name));
        }
    }
    assert!(failed.is_empty(), "{}\n{}", failed.join("\n"), csms.dump());
}

/// The sets, their protocol, protocol tag, name prefix and the extra tag of their files.
const SETS: [(&str, Protocol, &str, &str, Option<&str>); 9] = [
    ("v16", Protocol::V16, "ocpp1.6", "csms-", None),
    (
        "v16/manual",
        Protocol::V16,
        "ocpp1.6",
        "csms-",
        Some("manual"),
    ),
    (
        "v16/registration",
        Protocol::V16,
        "ocpp1.6",
        "csms-",
        Some("registration"),
    ),
    ("v201", Protocol::V201, "ocpp2.0.1", "TC_", None),
    (
        "v201/manual",
        Protocol::V201,
        "ocpp2.0.1",
        "TC_",
        Some("manual"),
    ),
    (
        "v201/registration",
        Protocol::V201,
        "ocpp2.0.1",
        "TC_",
        Some("registration"),
    ),
    ("v21", Protocol::V21, "ocpp2.1", "TC_", None),
    (
        "v21/manual",
        Protocol::V21,
        "ocpp2.1",
        "TC_",
        Some("manual"),
    ),
    (
        "v21/registration",
        Protocol::V21,
        "ocpp2.1",
        "TC_",
        Some("registration"),
    ),
];

#[test]
fn every_check_is_tagged_named_and_written_for_its_set() {
    let mut names = std::collections::BTreeSet::new();
    for (set, protocol, tag, prefix, extra) in SETS {
        let scenarios = checks(set);
        assert!(!scenarios.is_empty(), "{set} is empty");
        for scenario in &scenarios {
            let name = &scenario.name;
            for wanted in ["csms-check", tag].into_iter().chain(extra) {
                assert!(
                    scenario.tags.iter().any(|t| t == wanted),
                    "{set}: {name} lacks `{wanted}`"
                );
            }
            assert_eq!(scenario.protocol(), protocol, "{name}");
            assert!(
                name.starts_with(prefix) || name.starts_with("csms-"),
                "{name}"
            );
            if name.starts_with("TC_") {
                assert!(name.contains("_CSMS"), "{name} is a CSMS test case id");
            }
            assert!(!scenario.description.is_empty(), "{name} has a description");
            assert!(
                names.insert((protocol.ocpp_version(), name.clone())),
                "{name} twice"
            );
            // Operator steps are exactly the ones of `manual/`, and each can be automated.
            assert_eq!(
                scenario.waits_for_operator(),
                extra == Some("manual") || name.starts_with("TC_B_31"),
                "{set}: {name}"
            );
            for flat in scenario.expanded_steps() {
                if let Action::ManualAction { example, .. } = &flat.step.action {
                    assert!(example.is_some(), "{name}: {} has no example", flat.name);
                }
            }
            assert_eq!(
                scenario.wait_boot == WaitBoot::Answered,
                extra == Some("registration"),
                "{set}: {name}"
            );
        }
    }
}

/// Every 2.1 file is its 2.0.1 twin with the version and the protocol tag swapped (and
/// `csms-v21-` for `csms-v201-` in a name), except the checks of test cases that only 2.1
/// defines.
#[test]
fn the_2_1_set_mirrors_the_2_0_1_set() {
    let only_2_1: std::collections::BTreeSet<String> = coverage::test_cases(&CSMS)
        .into_iter()
        .filter(|case| case.editions == ["2.1"])
        .map(|case| format!("{}.toml", case.id))
        .collect();
    for (v201, v21) in [
        ("v201", "v21"),
        ("v201/manual", "v21/manual"),
        ("v201/registration", "v21/registration"),
    ] {
        let names = |set: &str| -> Vec<String> {
            files(set)
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        let shared: Vec<String> = names(v21)
            .into_iter()
            .filter(|name| !only_2_1.contains(name))
            .collect();
        assert_eq!(names(v201), shared, "{v21} has the files of {v201}");
        for file in names(v201) {
            let read = |set: &str| std::fs::read_to_string(checks_dir(set).join(&file)).unwrap();
            let twin = read(v21)
                .replacen("ocpp_version = \"2.1\"", "ocpp_version = \"2.0.1\"", 1)
                .replacen("\"ocpp2.1\"", "\"ocpp2.0.1\"", 1)
                .replacen("name = \"csms-v21-", "name = \"csms-v201-", 1);
            assert_eq!(
                read(v201).trim_end(),
                twin.trim_end(),
                "{v21}/{file} drifted from {v201}/{file}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_1_6_checks_pass_against_kirby_csms() {
    for set in ["v16", "v16/manual", "v16/registration"] {
        every_check_of(set).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_2_0_1_checks_pass_against_kirby_csms() {
    every_check_of("v201").await;
    every_check_of("v201/registration").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_2_0_1_manual_checks_pass_against_kirby_csms() {
    every_check_of("v201/manual").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_2_1_checks_pass_against_kirby_csms() {
    every_check_of("v21").await;
    every_check_of("v21/registration").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_2_1_manual_checks_pass_against_kirby_csms() {
    every_check_of("v21/manual").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_security_error_check_passes_after_a_rejected_boot() {
    let (csms, addr) = Csms::start(&[]);
    for set in ["v201/registration", "v21/registration"] {
        let mut scenario = checks(set)
            .into_iter()
            .find(|s| s.name == "TC_B_30_CSMS")
            .expect("TC_B_30_CSMS exists");
        // The check takes Pending or Rejected; this run must see the Rejected answer.
        let Some(Action::ExpectReply { matches, .. }) =
            scenario.steps.first_mut().map(|step| &mut step.action)
        else {
            panic!("TC_B_30_CSMS starts with expect_reply");
        };
        *matches = Some(json!({"status": "Rejected"}));
        let report = run_answered(&csms, &addr, &scenario, Some("Rejected")).await;
        assert!(report.passed, "{set}: {report:#?}\n{}", csms.dump());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_csms_that_accepts_a_blocked_token_fails_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("csms.toml");
    std::fs::write(
        &config,
        r#"[[rule]]
action = "Authorize"
behavior = "respond"
payload = '{"idTokenInfo":{"status":"Accepted"}}'
protocol = "ocpp2.0.1"
"#,
    )
    .unwrap();
    let (csms, addr) = Csms::start(&["--config".as_ref(), config.as_os_str()]);
    let scenario = checks("v201")
        .into_iter()
        .find(|s| s.name == "TC_C_06_CSMS")
        .expect("TC_C_06_CSMS exists");
    let report = run(&csms, &addr, &scenario).await;
    assert!(!report.passed, "{report:#?}\n{}", csms.dump());
    // The failure evidence names the expected statuses and the answer the CSMS gave.
    let json = serde_json::to_string(&report).unwrap();
    assert!(
        json.contains(r#""status":"failed""#)
            && json.contains("$in")
            && json.contains(r#"\"status\":\"Accepted\""#),
        "{json}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_csms_that_sends_the_wrong_reset_fails_the_check() {
    let (csms, addr) = Csms::start(&[]);
    let mut scenario = checks("v201/manual")
        .into_iter()
        .find(|s| s.name == "TC_B_20_CSMS")
        .expect("TC_B_20_CSMS exists");
    // The CSMS resets with type Immediate where the operator asked for OnIdle.
    for step in &mut scenario.steps {
        if let Action::ManualAction {
            example,
            timeout_ms,
            ..
        } = &mut step.action
        {
            *example = Some(json!({"type": "Immediate"}));
            *timeout_ms = 2_000;
        }
    }
    let report = run(&csms, &addr, &scenario).await;
    assert!(!report.passed, "{report:#?}");
    let json = serde_json::to_string(&report).unwrap();
    assert!(
        json.contains("timed out after 2000 ms waiting for a Reset CALL")
            && json.contains("Immediate"),
        "{json}"
    );
}

/// Test case id -> the check files that follow it, per version (`2.0.1`, `2.1`).
fn checked_cases() -> Checked {
    let mut checked = Checked::new();
    for (set, version) in [
        ("v201", "2.0.1"),
        ("v201/manual", "2.0.1"),
        ("v201/registration", "2.0.1"),
        ("v21", "2.1"),
        ("v21/manual", "2.1"),
        ("v21/registration", "2.1"),
    ] {
        for (path, scenario) in files(set).iter().zip(checks(set)) {
            if scenario.name.starts_with("TC_") {
                let file = path.file_name().unwrap().to_string_lossy();
                checked
                    .entry(scenario.name.clone())
                    .or_default()
                    .push((version, format!("{set}/{file}")));
            }
        }
    }
    checked
}

/// `docs/csms-coverage.md` lists every Part 6 CSMS test case with its check or the reason
/// it has none, and matches the checks, the test case list and `coverage.toml`.
/// `CSMS_COVERAGE_UPDATE=1 cargo test -p kirby-csms --test csms_checks coverage` rewrites
/// the page.
#[test]
fn the_coverage_page_matches_the_checks() {
    let cases = coverage::test_cases(&CSMS);
    let checked = checked_cases();
    let reasons = coverage::not_checked(&CSMS);
    coverage::check_consistency(&CSMS, &cases, &checked, &reasons, |file| {
        Scenario::load(&checks_dir(file)).unwrap().description
    });
    let page = coverage::coverage_page(&CSMS, &cases, &checked, &reasons);
    coverage::compare_page(&CSMS, &page);
}
