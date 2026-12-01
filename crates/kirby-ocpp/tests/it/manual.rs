//! Operator prompts of `manual_action` steps and the `wait_boot` header key, through the real
//! binary and the testkit mock CSMS.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::support::{ChildGuard, finish, output};

const DEADLINE: Duration = Duration::from_secs(15);

async fn v201_csms() -> MockCsms {
    MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap()
}

fn command(url: &str, rest: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-ocpp"));
    for (key, _) in std::env::vars() {
        if key.starts_with("OCPP_") || key.starts_with("KIRBY_OCPP_") {
            command.env_remove(key);
        }
    }
    command
        .args([
            "--url",
            url,
            "--id",
            "CP-M",
            "--protocol",
            "ocpp2.0.1",
            "--no-persist",
            "--no-tui",
        ])
        .args(rest)
        .stdin(Stdio::null());
    command
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn manual(name: &str, timeout_ms: u64) -> String {
    format!(
        r#"name = "{name}"
ocpp_version = "2.0.1"

[[steps]]
name = "the CSMS clears the cache"
action = "manual_action"
text = "At the CSMS, clear the authorization cache of ${{station_id}}."
call = "ClearCache"
example = {{}}
timeout_ms = {timeout_ms}
"#
    )
}

/// Spawns the binary with piped stdout and returns its stdout lines as they come.
fn spawn_lines(mut command: Command) -> (ChildGuard, mpsc::UnboundedReceiver<String>) {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = ChildGuard::spawn(&mut command);
    let stdout = child.take_stdout();
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    (child, rx)
}

async fn next_line(
    lines: &mut mpsc::UnboundedReceiver<String>,
    wanted: impl Fn(&str) -> bool,
) -> String {
    timeout(DEADLINE, async {
        loop {
            let line = lines.recv().await.expect("stdout open");
            if wanted(&line) {
                return line;
            }
        }
    })
    .await
    .expect("the line comes in time")
}

#[tokio::test(flavor = "multi_thread")]
async fn suite_prompts_under_quiet_and_pauses_the_timeout_while_the_operator_acts() {
    let csms = v201_csms().await;
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "manual.toml", &manual("manual", 20_000));
    // Room for process start, connect and boot on a slow runner before the prompt pauses the
    // timer; the operator below takes longer than all of it.
    let limit = Duration::from_secs(4);
    let (child, mut lines) = spawn_lines(command(
        csms.url(),
        &["-q", "suite", &file, "--timeout", "4"],
    ));
    let prompt = next_line(&mut lines, |line| line.starts_with("ACTION")).await;
    let prompted = tokio::time::Instant::now();
    assert_eq!(
        prompt,
        "ACTION manual [CP-M]: At the CSMS, clear the authorization cache of CP-M. Waiting up to 20 s for ClearCache."
    );
    // The wait is the point of the test: the timer started before the prompt, so without the
    // pause the whole `--timeout` has run out by the time the operator acts.
    tokio::time::sleep_until(prompted + limit + Duration::from_millis(500)).await;
    csms.send_call("ClearCache", json!({})).await.unwrap();
    let out = finish(child).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    csms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn run_prints_the_json_prompt_line_with_its_key_set() {
    let csms = v201_csms().await;
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "manual.toml", &manual("manual-json", 20_000));
    let (child, mut lines) =
        spawn_lines(command(csms.url(), &["--json", "run", "--scenario", &file]));
    let line = next_line(&mut lines, |line| line.contains("\"manual_action\"")).await;
    let prompt: Value = serde_json::from_str(&line).unwrap();
    let mut keys: Vec<&str> = prompt
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "call",
            "example",
            "scenario",
            "schema",
            "station",
            "step",
            "text",
            "timeout_ms",
            "type"
        ]
    );
    assert_eq!(
        prompt,
        json!({
            "type": "manual_action",
            "schema": 1,
            "scenario": "manual-json",
            "station": "CP-M",
            "step": 1,
            "text": "At the CSMS, clear the authorization cache of CP-M.",
            "call": "ClearCache",
            "example": {},
            "timeout_ms": 20000,
        })
    );
    csms.send_call("ClearCache", json!({})).await.unwrap();
    let out = finish(child).await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    csms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_jobs_warn_when_scenarios_wait_for_an_operator() {
    let csms = v201_csms().await;
    let dir = tempfile::tempdir().unwrap();
    let one = write(dir.path(), "one.toml", &manual("one", 100));
    let two = write(dir.path(), "two.toml", &manual("two", 100));
    let url = csms.url().to_owned();
    let out = tokio::task::spawn_blocking(move || {
        output(command(&url, &["-q", "suite", &one, &two, "--jobs", "2"]))
    })
    .await
    .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "warning: 2 scenarios wait for an operator; --jobs 1 keeps their prompts apart"
        ),
        "{stderr}"
    );
    // Nobody acted: both fail at their own timeout.
    assert!(!out.status.success());
    csms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_boot_answered_starts_the_scenario_on_a_pending_boot() {
    let csms = v201_csms().await;
    csms.respond("BootNotification", |_| {
        Reply::Result(json!({
            "status": "Pending",
            "interval": 300,
            "currentTime": "2026-12-01T00:00:00Z"
        }))
    });
    let dir = tempfile::tempdir().unwrap();
    let steps = r#"
[[steps]]
action = "expect_reply"
call = "BootNotification"
match = { status = "Pending" }
"#;
    let answered = write(
        dir.path(),
        "answered.toml",
        &format!(
            "name = \"answered\"\nocpp_version = \"2.0.1\"\nwait_boot = \"answered\"\n{steps}"
        ),
    );
    let accepted = write(
        dir.path(),
        "accepted.toml",
        &format!("name = \"accepted\"\nocpp_version = \"2.0.1\"\n{steps}"),
    );
    let url = csms.url().to_owned();
    let out = tokio::task::spawn_blocking(move || {
        output(command(
            &url,
            &["suite", &answered, &accepted, "--timeout", "2"],
        ))
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("PASS answered"), "{stdout}");
    assert!(
        stdout.contains("timed out waiting for the central system to accept the BootNotification"),
        "{stdout}"
    );
    csms.shutdown().await;
}
