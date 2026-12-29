//! Suite mode of `--script` (a directory or several paths) and `--on-manual-action`: the real
//! `kirby-csms` binary, real `kirby-ocpp-core` stations as clients.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use kirby_ocpp_core::ids::IdTag;
use kirby_ocpp_core::scenario::ScenarioReport;
use kirby_ocpp_core::station::{Command as StationCommand, Snapshot};
use kirby_ocpp_core::suite_report::{Outcome, Row, summary_json};
use kirby_ocpp_core::{Station, StationConfig, StationHandle, SystemClock};
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(30);

/// Variables that would change the runs below (`GITHUB_STEP_SUMMARY` is set where a test wants
/// it).
const ENV_VARS: &[&str] = &[
    "KIRBY_CSMS_LISTEN",
    "KIRBY_CSMS_SCRIPT",
    "KIRBY_CSMS_JSON",
    "KIRBY_CSMS_LOG_FILE",
    "KIRBY_CSMS_STDIN",
    "KIRBY_CSMS_NO_TUI",
    "KIRBY_CSMS_CONFIG",
    "KIRBY_CSMS_PROFILE",
    "KIRBY_CSMS_SECURITY_PROFILE",
    "KIRBY_CSMS_SUBPROTOCOL",
    "KIRBY_CSMS_VALIDATE_INBOUND",
    "GITHUB_STEP_SUMMARY",
];

/// The top-level keys of the `kirby-ocpp suite` report (its golden test pins the same list).
const SUITE_KEYS: &[&str] = &[
    "counts",
    "duration_ms",
    "error_names",
    "failed",
    "failed_names",
    "flaky_names",
    "ocpp_version",
    "passed",
    "passed_count",
    "retries",
    "scenarios",
    "schema",
    "skipped",
    "started_at",
    "status",
    "tool_version",
    "total",
    "type",
];

/// The keys of one `scenarios` entry of a `kirby-ocpp suite` report that ran.
const ENTRY_KEYS: &[&str] = &[
    "attempt_results",
    "attempts",
    "duration_ms",
    "flaky",
    "name",
    "ocpp_version",
    "report",
    "scenario",
    "source",
    "started_at",
    "station",
    "status",
];

/// The keys of the `kirby-ocpp` `manual_action` prompt, which the hook gets on stdin.
#[cfg(unix)]
const PROMPT_KEYS: &[&str] = &[
    "call",
    "example",
    "scenario",
    "schema",
    "station",
    "step",
    "text",
    "timeout_ms",
    "type",
];

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
    for var in ENV_VARS {
        command.env_remove(var);
    }
    command.args(args);
    command
}

/// Runs `kirby-csms --listen 127.0.0.1:0 ARGS` to the end with no station.
fn run_to_end(args: &[&str]) -> (i32, String, String) {
    let mut all = vec!["--listen", "127.0.0.1:0"];
    all.extend_from_slice(args);
    let output = command(&all).stdin(Stdio::null()).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// A script that passes without a station.
fn passing(name: &str, tags: &[&str]) -> String {
    let tags: Vec<String> = tags.iter().map(|tag| format!("\"{tag}\"")).collect();
    format!(
        "name = \"{name}\"\ntags = [{}]\n[[steps]]\nname = \"pause\"\naction = \"sleep\"\nms = 1\n",
        tags.join(", ")
    )
}

/// A script that fails without a station: it expects a fault nobody injected.
fn failing(name: &str) -> String {
    format!(
        "name = \"{name}\"\n[[steps]]\nname = \"one fault stored\"\naction = \"faults\"\nexpect_count = 1\n[[steps]]\nname = \"after\"\naction = \"sleep\"\nms = 1\n"
    )
}

/// The row names of a suite report, in order.
fn names(summary: &Value) -> Vec<String> {
    summary["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect()
}

fn sorted_keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort_unstable();
    keys
}

/// A suite run with `--report`: exit code, stderr and the report.
fn suite_report(args: &[&str]) -> (i32, String, Value) {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("suite.json");
    let mut all = args.to_vec();
    all.extend(["--report", report.to_str().unwrap()]);
    let (code, _, stderr) = run_to_end(&all);
    let text = std::fs::read_to_string(&report)
        .unwrap_or_else(|error| panic!("no report ({error}): {stderr}"));
    (code, stderr, serde_json::from_str(&text).unwrap())
}

#[test]
fn a_directory_runs_its_scripts_in_order_and_selection_flags_pick_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checks");
    write(&root, "b.toml", &passing("beta", &["smoke", "slow"]));
    write(&root, "a.toml", &passing("alpha", &["smoke"]));
    write(&root, "c.toml", &passing("gamma", &[]));
    write(&root, "d.toml", &passing("wip-delta", &["smoke"]));
    write(&root, "notes.txt", "not a script");
    // Not entered unless named, and not valid: loading it would fail the run.
    write(&root, "manual/m.toml", "name = \"broken\"\n");
    let root = root.to_str().unwrap();

    let (code, stderr, summary) = suite_report(&["--script", root]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(names(&summary), ["alpha", "beta", "gamma", "wip-delta"]);

    let (code, stderr, summary) = suite_report(&[
        "--script",
        root,
        "--tag",
        "smoke",
        "--skip-tag",
        "slow",
        "--skip",
        "wip-*",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(names(&summary), ["alpha"]);
    assert_eq!(summary["total"], 1);

    let (code, stderr, summary) =
        suite_report(&["--script", root, "--filter", "?amma", "--filter", "beta"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(names(&summary), ["beta", "gamma"]);

    // A file and its directory run once; the order of the paths is kept.
    let gamma = format!("{root}/c.toml");
    let (code, stderr, summary) = suite_report(&["--script", &gamma, "--script", root]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(names(&summary), ["gamma", "alpha", "beta", "wip-delta"]);
}

#[test]
fn an_unused_var_is_a_warning_in_a_suite_and_silent_for_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let uses = write(
        dir.path(),
        "uses.toml",
        "name = \"uses\"\n[[cleanup]]\naction = \"faults\"\nstation = \"${station}\"\n[[steps]]\naction = \"sleep\"\nms = 1\n",
    );
    let other = write(dir.path(), "other.toml", &passing("other", &[]));
    let (code, _, stderr) = run_to_end(&[
        "--script",
        &uses,
        "--script",
        &other,
        "--var",
        "station=CP-9",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains(
            "warning: script `other` does not use the variable `station` (--var ignored)"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("script `uses`"), "{stderr}");
    let (code, _, stderr) = run_to_end(&["--script", &other, "--var", "station=CP-9"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
}

#[test]
fn an_empty_selection_and_a_bad_file_exit_2_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checks");
    write(&root, "a.toml", &passing("alpha", &["smoke"]));
    write(&root, "b.toml", &passing("beta", &[]));
    let root_text = root.to_str().unwrap();
    let report = dir.path().join("suite.json");
    let (code, stdout, stderr) = run_to_end(&[
        "--script",
        root_text,
        "--tag",
        "nightly",
        "--report",
        report.to_str().unwrap(),
    ]);
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(
        stderr.contains(
            "the selection (--filter, --skip, --tag, --skip-tag) matches none of the 2 scripts"
        ),
        "{stderr}"
    );
    assert!(!stdout.contains("listening"), "{stdout}");
    assert!(!report.exists());

    write(
        &root,
        "c.toml",
        "name = \"gamma\"\n\n[[steps]]\naction = \"no_such_action\"\n",
    );
    let (code, stdout, stderr) = run_to_end(&["--script", root_text]);
    assert_eq!(code, 2, "{stdout}{stderr}");
    let at = stderr.find("c.toml:").expect("names the file");
    let rest = stderr.get(at + "c.toml:".len()..).unwrap_or_default();
    assert!(
        rest.starts_with(|c: char| c.is_ascii_digit()) && rest.contains("invalid script"),
        "{stderr}"
    );
    assert!(!stdout.contains("listening"), "{stdout}");
    std::fs::remove_file(root.join("c.toml")).unwrap();

    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let (code, _, stderr) = run_to_end(&["--script", empty.to_str().unwrap()]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("no `*.toml` script files"), "{stderr}");

    let (code, _, stderr) = run_to_end(&["--script", root_text, "--json", "--github-annotations"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--github-annotations"), "{stderr}");

    let script = format!("{root_text}/a.toml");
    let (code, _, stderr) = run_to_end(&["--script", root_text, "--report", &script]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("is a script of this suite"), "{stderr}");

    // The suite flags need --script.
    for flag in [
        &["--filter", "x"][..],
        &["--fail-fast"],
        &["--summary-md", "s.md"],
        &["--on-manual-action", "true"],
    ] {
        let (code, _, stderr) = run_to_end(flag);
        assert_eq!(code, 2, "{flag:?}: {stderr}");
        assert!(stderr.contains("--script"), "{flag:?}: {stderr}");
    }
}

/// A failing and a passing script: exit 1, both rows; the report has exactly the key set of
/// `kirby-ocpp suite`, which comes from the same core function.
#[test]
fn a_failed_script_fails_the_suite_and_the_report_has_the_kirby_ocpp_shape() {
    let dir = tempfile::tempdir().unwrap();
    let first = write(dir.path(), "first.toml", &failing("broken"));
    let second = write(dir.path(), "second.toml", &passing("fine", &[]));
    let (code, stderr, summary) = suite_report(&["--script", &first, "--script", &second]);
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(names(&summary), ["broken", "fine"]);
    assert_eq!(summary["type"], "suite_report");
    assert_eq!(summary["status"], "failed");
    assert_eq!(summary["passed"], false);
    assert_eq!(summary["failed"], serde_json::json!(["broken"]));
    assert_eq!(summary["counts"]["passed"], 1);
    assert_eq!(summary["counts"]["failed"], 1);
    assert_eq!(summary["scenarios"][0]["status"], "failed");
    assert_eq!(summary["scenarios"][1]["status"], "passed");
    assert_eq!(summary["scenarios"][0]["source"], first.as_str());
    // The rows carry the per-script report unchanged.
    let report = &summary["scenarios"][0]["report"];
    assert_eq!(report["scenario"], "broken");
    assert_eq!(report["steps"][0]["status"], "failed");
    assert_eq!(report["steps"][1]["status"], "skipped");

    assert_eq!(sorted_keys(&summary), SUITE_KEYS);
    assert_eq!(sorted_keys(&summary["scenarios"][1]), ENTRY_KEYS);
    // The same keys as the core function produces for a row that ran.
    let row = Row {
        name: "x".to_owned(),
        source: Some("x.toml".to_owned()),
        outcome: Outcome::Done(ScenarioReport::new(
            "x".to_owned(),
            true,
            false,
            Vec::new(),
            1,
        )),
        started_at: None,
        duration_ms: 1,
        earlier: Vec::new(),
    };
    let golden = summary_json(&[row], "1.6", 1, "2026-01-01T00:00:00Z", 0);
    assert_eq!(sorted_keys(&summary), sorted_keys(&golden));
    assert_eq!(
        sorted_keys(&summary["scenarios"][1]),
        sorted_keys(&golden["scenarios"][0])
    );
    assert_eq!(
        sorted_keys(&summary["counts"]),
        sorted_keys(&golden["counts"])
    );
}

#[test]
fn junit_has_one_suite_per_script_named_by_version_and_steps() {
    let dir = tempfile::tempdir().unwrap();
    let v201 = write(
        dir.path(),
        "g18.toml",
        "name = \"TC_G_18_CS\"\nocpp_version = \"2.0.1\"\n[[steps]]\nname = \"pause first\"\naction = \"sleep\"\nms = 1\n[[steps]]\nname = \"pause again\"\naction = \"sleep\"\nms = 1\n",
    );
    let v16 = write(dir.path(), "old.toml", &failing("legacy"));
    let junit = dir.path().join("junit.xml");
    let (code, _, stderr) = run_to_end(&[
        "--script",
        &v201,
        "--script",
        &v16,
        "--junit",
        junit.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    let xml = std::fs::read_to_string(&junit).unwrap();
    assert_eq!(xml.matches("<testsuite ").count(), 2, "{xml}");
    for case in [
        "classname=\"ocpp2.0.1.TC_G_18_CS\" name=\"pause first\"",
        "classname=\"ocpp2.0.1.TC_G_18_CS\" name=\"pause again\"",
        "classname=\"ocpp1.6.legacy\" name=\"one fault stored\"",
    ] {
        assert!(xml.contains(case), "{case}: {xml}");
    }
    assert!(xml.contains("<failure"), "{xml}");
}

#[test]
fn fail_fast_skips_the_scripts_after_the_first_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checks");
    write(&root, "1.toml", &passing("one", &[]));
    write(&root, "2.toml", &failing("two"));
    write(&root, "3.toml", &passing("three", &[]));
    let junit = dir.path().join("junit.xml");
    let (code, stderr, summary) = suite_report(&[
        "--script",
        root.to_str().unwrap(),
        "--fail-fast",
        "--junit",
        junit.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    let statuses: Vec<&str> = summary["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["passed", "failed", "skipped"]);
    assert_eq!(summary["skipped"], serde_json::json!(["three"]));
    // Skipped scripts are left out of the JUnit file.
    let xml = std::fs::read_to_string(&junit).unwrap();
    assert_eq!(xml.matches("<testsuite ").count(), 2, "{xml}");
}

#[test]
fn station_check_failure_names_the_requirement_and_inline_step() {
    let dir = tempfile::tempdir().unwrap();
    let bad = write(
        dir.path(),
        "station.toml",
        r#"name = "TC_B_06_CS"
ocpp_version = "2.0.1"
tags = ["station-check"]
steps = [
  {action = "faults", expect_count = 1},
]
"#,
    );
    let ok = write(dir.path(), "ok.toml", &passing("fine", &[]));
    let json = dir.path().join("report.json");
    let xml = dir.path().join("output.xml");
    let (code, out, err) = run_to_end(&[
        "--script",
        &bad,
        "--script",
        &ok,
        "--github-annotations",
        "--report",
        json.to_str().unwrap(),
        "--junit",
        xml.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{out} {err}");
    let annotation = out
        .lines()
        .find(|line| line.starts_with("::error "))
        .unwrap();
    for part in [
        "line=5,",
        "TC_B_06_CS",
        "B06.FR.01",
        "expected 1",
        "actual 0",
    ] {
        assert!(annotation.contains(part), "{part} missing: {annotation}");
    }
    let summary: Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let case = &summary["scenarios"][0]["report"]["test_case"];
    assert_eq!(case["use_cases"][0], "B06");
    assert_eq!(case["requirements"][0], "B06.FR.01");
    assert!(
        std::fs::read_to_string(xml)
            .unwrap()
            .contains("case: TC_B_06_CS (B06.FR.01")
    );
}

#[test]
fn ci_outputs_annotate_failures_and_write_the_markdown_summary() {
    let dir = tempfile::tempdir().unwrap();
    let ok = write(dir.path(), "ok.toml", &passing("fine", &[]));
    let bad = write(dir.path(), "bad.toml", &failing("broken"));
    let summary = dir.path().join("summary.md");
    let step_summary = dir.path().join("step-summary.md");
    let output = command(&[
        "--listen",
        "127.0.0.1:0",
        "--script",
        &ok,
        "--script",
        &bad,
        "--github-annotations",
        "--summary-md",
        summary.to_str().unwrap(),
    ])
    .env("GITHUB_STEP_SUMMARY", &step_summary)
    .stdin(Stdio::null())
    .output()
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    let annotation = stdout
        .lines()
        .find(|line| line.starts_with("::error "))
        .unwrap_or_else(|| panic!("no annotation: {stdout}"));
    assert!(
        annotation.contains("bad.toml") && annotation.contains("title=broken::"),
        "{annotation}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line == "suite: 1/2 scripts passed, FAILED: broken"),
        "{stdout}"
    );
    let markdown = std::fs::read_to_string(&summary).unwrap();
    assert!(markdown.starts_with("## kirby-csms suite"), "{markdown}");
    assert!(
        markdown.contains("1 of 2 scripts passed, 1 failed"),
        "{markdown}"
    );
    assert!(markdown.contains("| Script |"), "{markdown}");
    let appended = std::fs::read_to_string(&step_summary).unwrap();
    assert!(appended.contains(&markdown), "{appended}");
}

// ---- runs with a station ---------------------------------------------------------------

/// A running `kirby-csms --json`: stdout lines arrive on a channel.
struct Csms {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
    stderr: Arc<Mutex<String>>,
    stderr_reader: Option<thread::JoinHandle<()>>,
    addr: String,
}

impl Csms {
    fn start(args: &[&str]) -> Self {
        let mut all = vec!["--listen", "127.0.0.1:0", "--json"];
        all.extend_from_slice(args);
        let mut cmd = command(&all);
        if args.contains(&"--on-manual-action") {
            // A hook must not inherit the replacement reserved for the password test.
            cmd.env(
                "KIRBY_CSMS_NEXT_AUTH_KEY",
                format!("CP-1={}", uuid::Uuid::new_v4().simple()),
            );
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let pipe = child.stderr.take().unwrap();
        let stderr_reader = thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if let Ok(mut text) = sink.lock() {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        });
        let mut csms = Self {
            child,
            lines,
            seen: Vec::new(),
            stderr,
            stderr_reader: Some(stderr_reader),
            addr: String::new(),
        };
        let listening = csms.wait(|v| v["type"] == "listening");
        listening["addr"]
            .as_str()
            .unwrap()
            .clone_into(&mut csms.addr);
        csms
    }

    /// The next JSON line that satisfies `pred`.
    fn wait(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        loop {
            match self.lines.recv_timeout(WAIT) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if let Ok(value) = serde_json::from_str::<Value>(&line)
                        && pred(&value)
                    {
                        return value;
                    }
                }
                Err(error) => panic!(
                    "no matching line ({error:?}); output so far: {:#?}\nstderr: {}",
                    self.seen,
                    self.stderr.lock().unwrap()
                ),
            }
        }
    }

    /// Waits for the process to end and returns its exit code, its stdout lines and stderr.
    fn finish(mut self) -> (i32, Vec<String>, String) {
        loop {
            match self.lines.recv_timeout(WAIT) {
                Ok(line) => self.seen.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("process did not exit: {:#?}", self.seen),
            }
        }
        let status = self.child.wait().unwrap();
        if let Some(reader) = self.stderr_reader.take() {
            reader.join().unwrap();
        }
        let stderr = self.stderr.lock().unwrap().clone();
        (status.code().unwrap_or(-1), self.seen.clone(), stderr)
    }
}

impl Drop for Csms {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A 1.6 station connected to `addr` and booted.
async fn station(addr: &str, id: &str) -> StationHandle {
    let mut config = StationConfig::new(format!("ws://{addr}/ocpp")).with_charge_point_id(id);
    config.persist = false;
    let (handle, _join) = Station::spawn(config, Arc::new(SystemClock));
    handle.connect().await.unwrap();
    let mut snapshots = handle.watch_snapshot();
    tokio::time::timeout(WAIT, snapshots.wait_for(Snapshot::booted))
        .await
        .expect("station did not boot")
        .unwrap();
    handle
}

/// Sets a response rule in every scope (station, protocol, server-wide) and a fault.
const SETS_RULES: &str = r#"
name = "set"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
action = "respond"
call = "Heartbeat"
station = "CP-1"
protocol = "ocpp1.6"
payload = { currentTime = "2031-01-01T00:00:00Z" }
[[steps]]
action = "respond"
call = "Authorize"
protocol = "ocpp1.6"
payload = { idTagInfo = { status = "Blocked" } }
[[steps]]
action = "respond"
call = "DataTransfer"
payload = { status = "Rejected" }
[[steps]]
action = "inject_fault"
call = "StatusNotification"
kind = "call_error"
times = 5
station = "CP-1"
[[steps]]
action = "rules"
expect_actions = ["Authorize", "Heartbeat"]
[[steps]]
action = "faults"
expect_count = 1
"#;

/// Finds no rules and no faults, then waits for a DataTransfer the test sends.
const CHECKS_RULES: &str = r#"
name = "check"
[[steps]]
name = "no rules left"
action = "rules"
expect_actions = []
[[steps]]
name = "no faults left"
action = "faults"
expect_count = 0
[[steps]]
name = "data sent"
action = "manual_action"
station = "CP-1"
text = "Send a DataTransfer."
call = "DataTransfer"
timeout_ms = 20000
"#;

const CONFIRM: &str = r#"
name = "confirm"
[[steps]]
action = "manual_action"
text = "Connect the EV."
confirm = true
timeout_ms = 10000
"#;

#[test]
fn manual_confirmation_needs_its_own_input_and_detects_eof() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let script = write(dir.path(), "confirm.toml", CONFIRM);
    for scripts in [script.as_str(), dir.path().to_str().unwrap()] {
        let (code, out, err) = run_to_end(&["--script", scripts, "--stdin"]);
        assert_eq!(code, 2, "{out} {err}");
        assert!(!out.contains("listening"), "{out}");
        assert!(err.contains("--on-manual-action"), "{err}");
    }
    let (code, out, err) = run_to_end(&["--script", &script]);
    assert_eq!(code, 1, "{out} {err}");
    assert!(
        format!("{out}{err}").contains("stdin closed"),
        "{out} {err}"
    );
    let mut csms = Csms::start(&["--script", &script]);
    let prompt = csms.wait(|v| v["type"] == "manual_action");
    assert_eq!(prompt["call"], "");
    writeln!(csms.child.stdin.as_mut().unwrap()).unwrap();
    let (code, lines, err) = csms.finish();
    assert_eq!(code, 0, "{lines:?} {err}");
}

#[test]
fn closing_stdin_after_typing_n_declines_the_confirmation() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let script = write(dir.path(), "confirm.toml", CONFIRM);
    let mut csms = Csms::start(&["--script", &script]);
    csms.wait(|v| v["type"] == "manual_action");
    csms.child.stdin.take().unwrap().write_all(b"n").unwrap();
    let (code, lines, err) = csms.finish();
    assert_eq!(code, 1, "{lines:?} {err}");
    assert!(
        lines
            .join("\n")
            .contains("operator did not confirm the action"),
        "{lines:?} {err}"
    );
}

#[test]
fn declining_a_confirmation_fails_that_script_and_continues_the_suite() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let first = write(dir.path(), "first.toml", CONFIRM);
    let next = write(
        dir.path(),
        "next.toml",
        &CONFIRM.replace("name = \"confirm\"", "name = \"next\""),
    );
    let mut csms = Csms::start(&["--script", &first, "--script", &next]);
    let prompt = csms.wait(|v| v["type"] == "manual_action");
    assert_eq!(prompt["scenario"], "confirm");
    writeln!(csms.child.stdin.as_mut().unwrap(), "n").unwrap();
    let prompt = csms.wait(|v| v["type"] == "manual_action");
    assert_eq!(prompt["scenario"], "next");
    writeln!(csms.child.stdin.as_mut().unwrap()).unwrap();
    let (code, lines, err) = csms.finish();
    assert_eq!(code, 1, "{lines:?} {err}");
    let joined = lines.join("\n");
    assert!(
        joined.contains("operator did not confirm the action"),
        "{joined}"
    );
    assert!(!joined.contains("timed out"), "{joined}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_input_does_not_confirm_a_later_manual_action() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let script = write(
        dir.path(),
        "confirm.toml",
        &CONFIRM.replace(
            "[[steps]]",
            "[[steps]]\naction = \"wait_call\"\nstation = \"CP-1\"\ncall = \"DataTransfer\"\ntimeout_ms = 30000\n[[steps]]",
        ),
    );
    let mut csms = Csms::start(&["--script", &script]);
    csms.child
        .stdin
        .take()
        .unwrap()
        .write_all(b"\n\n\n")
        .unwrap();
    let station = station(&csms.addr.clone(), "CP-1").await;
    // The station must observe the boot answer before EOF can end the script.
    // The DataTransfer answer can race the server's shutdown.
    let _ = station
        .send(StationCommand::DataTransfer {
            vendor_id: "suite".to_owned(),
            message_id: None,
            data: None,
        })
        .await;
    csms.wait(|v| v["type"] == "manual_action");
    let (code, lines, err) = csms.finish();
    station.shutdown().await.ok();
    assert_eq!(code, 1, "{lines:?} {err}");
    assert!(lines.join("\n").contains("stdin closed"), "{lines:?} {err}");
}

/// Waits for a BootNotification, which only an earlier script could have seen.
const STALE_BOOT: &str = r#"
name = "stale"
[[steps]]
name = "boot of script 1"
action = "wait_call"
call = "BootNotification"
timeout_ms = 300
"#;

/// Script 1 sets rules and a fault in every scope; script 2 sees none of them, gets the
/// built-in DataTransfer answer, and script 3 cannot match the BootNotification script 1 saw.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_script_starts_clean_rules_faults_and_calls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checks");
    write(&root, "1-set.toml", SETS_RULES);
    write(&root, "2-check.toml", CHECKS_RULES);
    write(&root, "3-stale.toml", STALE_BOOT);
    let report = dir.path().join("suite.json");
    let mut csms = Csms::start(&[
        "--script",
        root.to_str().unwrap(),
        "--report",
        report.to_str().unwrap(),
        "--timeout",
        "30",
    ]);
    let station = station(&csms.addr.clone(), "CP-1").await;
    csms.wait(|v| v["type"] == "manual_action" && v["scenario"] == "check");
    station
        .send(StationCommand::DataTransfer {
            vendor_id: "suite".to_owned(),
            message_id: None,
            data: None,
        })
        .await
        .unwrap();
    let call = csms
        .wait(|v| v["type"] == "frame" && v["direction"] == "in" && v["action"] == "DataTransfer");
    let answer =
        csms.wait(|v| v["type"] == "frame" && v["direction"] == "out" && v["id"] == call["id"]);
    assert_eq!(answer["kind"], "result", "{answer}");
    assert_ne!(answer["payload"]["status"], "Rejected", "{answer}");
    let (code, lines, stderr) = csms.finish();
    assert_eq!(code, 1, "{lines:#?}\n{stderr}");
    let summary = read_json(&report);
    let statuses: Vec<&str> = summary["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["passed", "passed", "failed"], "{summary:#}");
    let reason = summary["scenarios"][2]["report"]["steps"][0]["reason"]
        .as_str()
        .unwrap_or_default();
    assert!(reason.contains("BootNotification"), "{reason}");
    let _ = station.shutdown().await;
}

/// The hook gets the prompt as JSON on stdin (the emulator's key set) and in the environment;
/// the station acts while it runs and the step passes.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_manual_action_hook_gets_the_prompt_on_stdin_and_in_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let script = write(
        dir.path(),
        "card.toml",
        r#"
name = "card"
[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
[[steps]]
name = "card presented"
action = "manual_action"
station = "CP-1"
text = "Present card TAG1 at the reader."
call = "Authorize"
payload_contains = { idTag = "TAG1" }
example = { action = "authorize", id_tag = "TAG1" }
timeout_ms = 20000
"#,
    );
    let out = dir.path().join("hook");
    std::fs::create_dir_all(&out).unwrap();
    let out_text = out.to_str().unwrap();
    let hook = format!(
        "test -z \"$KIRBY_CSMS_NEXT_AUTH_KEY\" && cat > '{out_text}/stdin.json' && printf '%s\\n' \"$KIRBY_CSMS_ACTION_SCENARIO\" \"$KIRBY_CSMS_ACTION_STATION\" \"$KIRBY_CSMS_ACTION_STEP\" \"$KIRBY_CSMS_ACTION_CALL\" \"$KIRBY_CSMS_ACTION_EXAMPLE\" \"$KIRBY_CSMS_ACTION_TEXT\" > '{out_text}/env.txt'"
    );
    let mut csms = Csms::start(&["--script", &script, "--on-manual-action", &hook]);
    let station = station(&csms.addr.clone(), "CP-1").await;
    csms.wait(|v| v["type"] == "manual_action");
    station
        .authorize(IdTag::new("TAG1").unwrap())
        .await
        .unwrap();
    let printed = csms.wait(|v| v["type"] == "report");
    assert_eq!(printed["passed"], true, "{printed}");
    let (code, _, stderr) = csms.finish();
    assert_eq!(code, 0, "{stderr}");
    let prompt = read_json(&out.join("stdin.json"));
    assert_eq!(sorted_keys(&prompt), PROMPT_KEYS);
    assert_eq!(prompt["type"], "manual_action");
    assert_eq!(prompt["scenario"], "card");
    assert_eq!(prompt["station"], "CP-1");
    assert_eq!(prompt["step"], 2);
    assert_eq!(prompt["call"], "Authorize");
    assert_eq!(prompt["example"]["id_tag"], "TAG1");
    assert_eq!(prompt["timeout_ms"], 20000);
    let env = std::fs::read_to_string(out.join("env.txt")).unwrap();
    let env: Vec<&str> = env.lines().collect();
    assert_eq!(
        env,
        [
            "card",
            "CP-1",
            "2",
            "Authorize",
            r#"{"action":"authorize","id_tag":"TAG1"}"#,
            "Present card TAG1 at the reader."
        ]
    );
    let _ = station.shutdown().await;
}

/// A hook that exits non-zero fails its step at once, in a single run and in a suite (through
/// `cmd /C` on Windows).
#[test]
fn a_failing_hook_fails_the_step() {
    let hook = if cfg!(windows) {
        "echo hook ran& exit /b 3"
    } else {
        "echo hook ran; exit 3"
    };
    let dir = tempfile::tempdir().unwrap();
    let script = write(
        dir.path(),
        "card.toml",
        r#"
name = "card"
[[steps]]
name = "card presented"
action = "manual_action"
station = "CP-1"
text = "Present card TAG1 at the reader."
call = "Authorize"
timeout_ms = 60000
[[steps]]
name = "after"
action = "sleep"
ms = 1
"#,
    );
    let report = dir.path().join("report.json");
    let (code, stdout, stderr) = run_to_end(&[
        "--json",
        "--script",
        &script,
        "--on-manual-action",
        hook,
        "--report",
        report.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    // The hook's output goes to stderr, never into the JSON stream.
    assert!(stderr.contains("hook ran"), "{stderr}");
    assert!(!stdout.contains("hook ran"), "{stdout}");
    let check = |saved: &Value| {
        let reason = saved["steps"][0]["reason"].as_str().unwrap_or_default();
        assert!(
            reason.contains("the manual action was not done")
                && reason.contains("--on-manual-action command exited with status 3"),
            "{reason}"
        );
        assert_eq!(saved["steps"][1]["status"], "skipped");
    };
    check(&read_json(&report));

    let other = write(dir.path(), "other.toml", &passing("other", &[]));
    let (code, stderr, summary) = suite_report(&[
        "--script",
        &script,
        "--script",
        &other,
        "--on-manual-action",
        hook,
    ]);
    assert_eq!(code, 1, "{stderr}");
    check(&summary["scenarios"][0]["report"]);
    assert_eq!(summary["scenarios"][1]["status"], "passed");
}
