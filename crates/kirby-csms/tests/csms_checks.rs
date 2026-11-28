//! The CSMS checks end to end: every scenario in `conformance/csms/v16` and
//! `conformance/csms/v201` runs on a fresh station against a plain `kirby-csms` (default
//! answers, no script) and must pass with the default variables. A CSMS with a rule that
//! answers a blocked token `Accepted` must fail the matching check.
//!
//! Each scenario uses its own station id, so stations never take over each other's session.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{
    CancelToken, Scenario, ScenarioReport, Vars, run_scenario_subscribed,
};
use kirby_ocpp_core::station::Snapshot;
use kirby_ocpp_core::station2::Snapshot2;
use kirby_ocpp_core::{Station, Station2, StationConfig, SystemClock};
use serde_json::Value;

/// Longest a station may take to connect and boot.
const BOOT_WAIT: Duration = Duration::from_secs(30);
/// Longest one scenario may run (each takes well under a second against `kirby-csms`).
const RUN_WAIT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(25);

static NEXT_STATION: AtomicUsize = AtomicUsize::new(1);

fn station_id() -> String {
    format!("CP-CHECK-{}", NEXT_STATION.fetch_add(1, Ordering::Relaxed))
}

fn checks_dir(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/csms")
        .join(version)
}

/// The scenarios of one set in the order of their file names.
fn checks(version: &str) -> Vec<Scenario> {
    let dir = checks_dir(version);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{} exists: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| {
            Scenario::load(path).unwrap_or_else(|e| panic!("{} loads: {e}", path.display()))
        })
        .collect()
}

/// A running `kirby-csms` that is killed when dropped, with everything it printed.
struct Csms {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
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
    /// Starts the CSMS with the default answers (plus `extra` arguments) and waits for the
    /// address it listens on.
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
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("kirby-csms starts");
        let output = Arc::new(Mutex::new(Vec::new()));
        pump(child.stdout.take().expect("stdout"), &output);
        pump(child.stderr.take().expect("stderr"), &output);
        let mut csms = Self { child, output };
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

fn config(addr: &str, protocol: Protocol) -> StationConfig {
    let mut config =
        StationConfig::new(format!("ws://{addr}/ocpp")).with_charge_point_id(station_id());
    config.persist = false;
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config
}

/// Runs `scenario` on a fresh station of its protocol and returns the report.
async fn run(addr: &str, scenario: &Scenario) -> ScenarioReport {
    let name = &scenario.name;
    let cancel = CancelToken::new();
    let vars = Vars::default();
    match scenario.protocol() {
        Protocol::V16 => {
            let (handle, join) = Station::spawn(config(addr, Protocol::V16), Arc::new(SystemClock));
            let events = handle.subscribe();
            handle.connect().await.unwrap();
            tokio::time::timeout(
                BOOT_WAIT,
                handle.watch_snapshot().wait_for(Snapshot::booted),
            )
            .await
            .unwrap_or_else(|_| panic!("{name}: the station did not boot"))
            .unwrap();
            let report = tokio::time::timeout(
                RUN_WAIT,
                run_scenario_subscribed(&handle, scenario, &cancel, None, &vars, 1, events),
            )
            .await
            .unwrap_or_else(|_| panic!("{name}: stalled for {RUN_WAIT:?}"));
            handle.shutdown().await.ok();
            join.await.ok();
            report
        }
        Protocol::V201 => {
            let (handle, join) =
                Station2::spawn(config(addr, Protocol::V201), Arc::new(SystemClock));
            let events = handle.subscribe();
            handle.connect().await.unwrap();
            tokio::time::timeout(
                BOOT_WAIT,
                handle.watch_snapshot().wait_for(Snapshot2::booted),
            )
            .await
            .unwrap_or_else(|_| panic!("{name}: the station did not boot"))
            .unwrap();
            let report = tokio::time::timeout(
                RUN_WAIT,
                run_scenario_subscribed(&handle, scenario, &cancel, None, &vars, 1, events),
            )
            .await
            .unwrap_or_else(|_| panic!("{name}: stalled for {RUN_WAIT:?}"));
            handle.shutdown().await.ok();
            join.await.ok();
            report
        }
        other => panic!("{name}: no check set for {other:?}"),
    }
}

#[test]
fn every_check_is_tagged_named_and_written_for_its_set() {
    for (version, protocol, tag, prefix) in [
        ("v16", Protocol::V16, "ocpp1.6", "csms-"),
        ("v201", Protocol::V201, "ocpp2.0.1", "TC_"),
    ] {
        let scenarios = checks(version);
        assert!(scenarios.len() >= 7, "{version}: {}", scenarios.len());
        let mut names = std::collections::BTreeSet::new();
        for scenario in &scenarios {
            let name = &scenario.name;
            for wanted in ["csms-check", tag] {
                assert!(
                    scenario.tags.iter().any(|t| t == wanted),
                    "{name} lacks `{wanted}`"
                );
            }
            assert_eq!(scenario.protocol(), protocol, "{name}");
            assert!(
                name.starts_with(prefix) || name.starts_with("csms-"),
                "{name}"
            );
            if name.starts_with("TC_") {
                assert!(name.ends_with("_CSMS"), "{name} is a CSMS test case id");
            }
            assert!(!scenario.description.is_empty(), "{name} has a description");
            assert!(names.insert(name.clone()), "{name} twice");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_check_passes_against_kirby_csms() {
    let (csms, addr) = Csms::start(&[]);
    for version in ["v16", "v201"] {
        for scenario in checks(version) {
            let report = run(&addr, &scenario).await;
            assert!(
                report.passed,
                "{} failed: {report:#?}\n{}",
                scenario.name,
                csms.dump()
            );
        }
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
    let report = run(&addr, &scenario).await;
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
