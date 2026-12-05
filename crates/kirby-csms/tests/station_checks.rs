//! The station checks end to end. A station check in `conformance/station/` is a `kirby-csms`
//! script that tests a charging station against a Part 6 charging-station test case; here the
//! real `kirby-csms` binary runs the checks against an in-process OCPP 2.0.1 or 2.1 station.
//!
//! - One test per Part 6 block: the block's checks run in file order and then in reverse order
//!   on one long-lived station, in one `kirby-csms` process (a 2.x station that reconnects to
//!   a new process sends no new BootNotification). A check that leaves the station changed,
//!   or that passes only after another check, fails one of the two orders. A block whose
//!   operator checks (`manual/`) wait long runs them in a few more tests at the same time.
//! - A `manual_action` prompt is acted on by running the step's `example` on the station.
//! - Negative runs show that the checks can fail: a station that reports another value, an
//!   answer or a CALL that breaks the schema, and a CALL that an `expect_no_call` forbids.
//! - A structure lint and the coverage page need no network.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{CancelToken, StepStatus, parse_json_step, run_attached_step};
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Station2, Station2Handle, StationConfig, SystemClock};
use serde_json::{Value, json};

#[path = "common/coverage.rs"]
mod coverage;

use coverage::{Checked, Side};

/// The charging-station side of Part 6: `conformance/station/` and
/// `docs/station-coverage.md`.
const STATION: Side = Side {
    dir: "station",
    suffix: "_CS",
    label: "charging-station",
    page: "station-coverage.md",
    intro: "# Station check coverage\n\n\
         Every charging-station test case of OCPP Part 6 (OCPP 2.0.1 Edition 4 and OCPP 2.1 Edition 2), with the station check that follows it. \
         A station check is a [CSMS script](scenarios.md#csms-scripts) that `kirby-csms` runs against a charging station. \
         The requirements are the functional requirement ids of Part 2 that the test case names (the use cases when it names none). \
         A check that passes shows that the charging station answered as the test case expects in that run; it is not a certification.\n\n\
         This page is generated from [`conformance/station/test-cases.toml`](../conformance/station/test-cases.toml) (the test cases), \
         [`conformance/station/coverage.toml`](../conformance/station/coverage.toml) (why a case has no check) and the checks; \
         `crates/kirby-csms/tests/station_checks.rs` fails when it is out of date.\n\n\
         ## Summary\n\n\
         | Block | 2.0.1 cases | 2.0.1 checked | 2.1 cases | 2.1 checked |\n\
         | --- | --- | --- | --- | --- |\n",
    update_env: "STATION_COVERAGE_UPDATE",
    test_binary: "station_checks",
};

/// The sets: directory under `conformance/station/`, protocol, Part 6 edition and whether
/// the set holds the checks that need an action at the station.
const SETS: [(&str, Protocol, &str, bool); 4] = [
    ("v201", Protocol::V201, "2.0.1", false),
    ("v201/manual", Protocol::V201, "2.0.1", true),
    ("v21", Protocol::V21, "2.1", false),
    ("v21/manual", Protocol::V21, "2.1", true),
];

/// The blocks that have a test below that runs their checks. A check of another block fails
/// the lint until its block gets a test.
const BLOCK_TESTS: [char; 11] = ['B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'M', 'P'];

/// Longest `kirby-csms` may take to start listening.
const START_WAIT: Duration = Duration::from_secs(30);
/// Longest one block may run in one order and back (each check takes a few seconds against
/// the emulator; `--timeout` bounds every check).
const BLOCK_WAIT: Duration = Duration::from_secs(600);
/// Longest one check may run on its own.
const CHECK_WAIT: Duration = Duration::from_secs(120);
/// Longest a station step (an armed reply, a manual action) may take.
const STEP_WAIT: Duration = Duration::from_secs(30);
/// `--timeout` for every check, in seconds.
const CHECK_TIMEOUT: &str = "120";
/// The station's MessageTimeout, in milliseconds.
const CALL_TIMEOUT_MS: u64 = 5_000;
/// `retry_window_ms` of the retry checks: the MessageTimeout plus the attempt interval of 1 s,
/// with a margin.
const RETRY_WINDOW_MS: u64 = CALL_TIMEOUT_MS + 3_000;
const POLL: Duration = Duration::from_millis(25);

fn checks_dir(set: &str) -> PathBuf {
    STATION.path(set)
}

/// The `.toml` files of one set (its top level only), sorted by name; none when the set does
/// not exist yet.
fn files(set: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(checks_dir(set)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    files
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .expect("a file name")
        .to_string_lossy()
        .into_owned()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .expect("a file name")
        .to_string_lossy()
        .into_owned()
}

fn read_table(path: &Path) -> toml::Table {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .parse()
        .unwrap_or_else(|e| panic!("{} parses: {e}", path.display()))
}

/// The checks of `set` whose file names start with `TC_<block>_`.
fn block_files(set: &str, block: char) -> Vec<PathBuf> {
    let prefix = format!("TC_{block}_");
    files(set)
        .into_iter()
        .filter(|path| stem(path).starts_with(&prefix))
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
    /// Starts `kirby-csms` with JSON output and `args`, and waits for the address it listens
    /// on.
    async fn start(args: &[OsString]) -> (Self, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
        for (key, _) in std::env::vars() {
            if key.starts_with("KIRBY_CSMS_") {
                command.env_remove(key);
            }
        }
        command
            .args(["--listen", "127.0.0.1:0", "--json", "--no-tui"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("kirby-csms starts");
        let output = Arc::new(Mutex::new(Vec::new()));
        pump(child.stdout.take().expect("stdout"), &output);
        pump(child.stderr.take().expect("stderr"), &output);
        let mut csms = Self { child, output };
        let deadline = Instant::now() + START_WAIT;
        let addr = loop {
            let found = csms.lines(0).iter().find_map(|line| {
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
            tokio::time::sleep(POLL).await;
        };
        (csms, addr)
    }

    /// The lines printed so far, from line `from` on.
    fn lines(&self, from: usize) -> Vec<String> {
        let lines = self.output.lock().unwrap();
        lines
            .get(from..)
            .map(<[String]>::to_vec)
            .unwrap_or_default()
    }

    fn dump(&self) -> String {
        let lines = self.lines(0);
        let start = lines.len().saturating_sub(60);
        lines[start..]
            .iter()
            .map(|l| l.chars().take(400).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn config(addr: &str, protocol: Protocol, id: &str) -> StationConfig {
    // A short MessageTimeout keeps the retry checks (TC_E_41, TC_E_42) quick; their window
    // after the last transmission is `RETRY_WINDOW_MS`.
    let mut config = StationConfig::new(format!("ws://{addr}/ocpp"))
        .with_charge_point_id(id)
        .with_call_timeout_ms(CALL_TIMEOUT_MS);
    config.persist = false;
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config
}

/// Runs one emulator step (JSON, as a `manual_action` example or a `reply`) on the station.
async fn station_step(
    handle: &Station2Handle,
    protocol: Protocol,
    step: &Value,
    cancel: &CancelToken,
) -> Result<(), String> {
    let parsed = parse_json_step(step, protocol)?;
    let done = run_attached_step(handle, parsed, cancel, STEP_WAIT)
        .await
        .ok_or_else(|| format!("{step}: no step report"))?;
    match done.report.status {
        StepStatus::Passed => Ok(()),
        StepStatus::Failed(reason) => Err(format!("{step}: {reason}")),
        StepStatus::Skipped => Err(format!("{step}: skipped")),
    }
}

/// What the station is given or does besides the checks.
enum Prep {
    /// An emulator step in its JSON form, such as a `reply`, run before the station connects.
    Step(Value),
    /// The next answer to `call`, armed before the station connects as it is: unlike a
    /// `reply` step it may break the schema.
    Answer { call: &'static str, payload: Value },
    /// An emulator step run once the station is booted, such as a `send_raw`.
    Booted(Value),
}

async fn prepare(
    handle: &Station2Handle,
    protocol: Protocol,
    prep: &Prep,
    cancel: &CancelToken,
) -> Result<(), String> {
    match prep {
        Prep::Step(step) | Prep::Booted(step) => station_step(handle, protocol, step, cancel).await,
        Prep::Answer { call, payload } => {
            let reply = ScriptedReply {
                tag: 0,
                action: (*call).to_owned(),
                answer: ScriptedAnswer::Result {
                    payload: payload.clone(),
                },
                remaining: 1,
                delay_ms: 0,
            };
            handle
                .send(Command2::ArmScriptedReply { reply })
                .await
                .map(drop)
                .map_err(|error| format!("arming a {call} answer: {error}"))
        }
    }
}

/// The `example` of a `manual_action` prompt line of `kirby-csms --json` for station `id`.
fn manual_example(line: &str, id: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "manual_action" || !(v["station"].is_null() || v["station"] == id) {
        return None;
    }
    v.get("example")
        .filter(|example| example.is_object())
        .cloned()
}

/// What one `kirby-csms` run left behind.
struct Run {
    status: ExitStatus,
    /// The `--report` JSON (null when the file was not written).
    report: Value,
    /// The last lines `kirby-csms` printed.
    output: String,
    /// The station's last log lines and the frames it sent or received, for a failure.
    station_log: String,
    elapsed: Duration,
}

impl Run {
    fn describe(&self) -> String {
        format!(
            "exit {:?} after {:?}\nreport: {}\n{}\nstation:\n{}",
            self.status.code(),
            self.elapsed,
            failures(&self.report),
            self.output,
            self.station_log
        )
    }
}

/// Most station lines kept; a failure message shows the first [`STATION_LOG_HEAD`] and the
/// last [`STATION_LOG_TAIL`] of them.
const STATION_LOG_LINES: usize = 4000;
const STATION_LOG_HEAD: usize = 200;
const STATION_LOG_TAIL: usize = 60;

/// Collects the station's log lines and a one-line summary of each frame, the newest
/// [`STATION_LOG_LINES`] of them.
fn collect_station_log(
    mut events: tokio::sync::broadcast::Receiver<kirby_ocpp_core::station::Event>,
) -> (
    Arc<Mutex<std::collections::VecDeque<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use kirby_ocpp_core::station::Event;
    use tokio::sync::broadcast::error::RecvError;
    let lines = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let sink = Arc::clone(&lines);
    let task = tokio::spawn(async move {
        loop {
            let line = match events.recv().await {
                Ok(Event::Log(record)) => format!(
                    "{} {:?} {}",
                    record.ts.format("%H:%M:%S%.3f"),
                    record.level,
                    record.text
                ),
                Ok(Event::Frame(frame)) => format!(
                    "{} {:?} {} {}",
                    frame.ts.format("%H:%M:%S%.3f"),
                    frame.direction,
                    frame.action.as_deref().unwrap_or("-"),
                    frame
                        .frame
                        .to_string()
                        .chars()
                        .take(160)
                        .collect::<String>()
                ),
                Ok(Event::StateChanged) => continue,
                Err(RecvError::Lagged(lost)) => format!("({lost} events lost)"),
                Err(RecvError::Closed) => break,
            };
            let mut lines = sink.lock().unwrap();
            if lines.len() == STATION_LOG_LINES {
                lines.pop_front();
            }
            lines.push_back(line);
        }
    });
    (lines, task)
}

/// Starts `kirby-csms` with `args` (and `--var station=<id> --report <report>`), prepares a
/// fresh station of `protocol` with `before`, connects it, acts on every `manual_action`
/// prompt and waits until `kirby-csms` exits.
async fn run_checks(
    protocol: Protocol,
    id: &str,
    report: &Path,
    args: &[OsString],
    before: &[Prep],
    limit: Duration,
) -> Run {
    let mut all: Vec<OsString> = vec![
        "--var".into(),
        format!("station={id}").into(),
        "--timeout".into(),
        CHECK_TIMEOUT.into(),
        "--report".into(),
        report.as_os_str().to_owned(),
    ];
    all.extend(args.iter().cloned());
    let (mut csms, addr) = Csms::start(&all).await;
    let (handle, join) = Station2::spawn(config(&addr, protocol, id), Arc::new(SystemClock));
    let (station_lines, station_task) = collect_station_log(handle.subscribe());
    let cancel = CancelToken::new();
    let (booted, early): (Vec<&Prep>, Vec<&Prep>) = before
        .iter()
        .partition(|prep| matches!(prep, Prep::Booted(_)));
    for prep in early {
        if let Err(error) = prepare(&handle, protocol, prep, &cancel).await {
            panic!("{error}\n{}", csms.dump());
        }
    }
    handle.connect().await.expect("the station connects");
    if !booted.is_empty() {
        tokio::time::timeout(
            START_WAIT,
            handle.watch_snapshot().wait_for(LinkSnapshot::booted),
        )
        .await
        .unwrap_or_else(|_| panic!("the station did not boot\n{}", csms.dump()))
        .expect("the station runs");
        for prep in booted {
            if let Err(error) = prepare(&handle, protocol, prep, &cancel).await {
                eprintln!("{error}");
            }
        }
    }
    let started = Instant::now();
    let mut seen = 0;
    let status = loop {
        let lines = csms.lines(seen);
        seen += lines.len();
        for example in lines.iter().filter_map(|line| manual_example(line, id)) {
            if let Err(error) = station_step(&handle, protocol, &example, &cancel).await {
                eprintln!("manual action failed: {error}");
            }
        }
        if let Some(status) = csms.child.try_wait().expect("try_wait") {
            break status;
        }
        assert!(
            started.elapsed() < limit,
            "kirby-csms still runs after {limit:?}\n{}",
            csms.dump()
        );
        tokio::time::sleep(POLL).await;
    };
    let elapsed = started.elapsed();
    handle.shutdown().await.ok();
    join.await.ok();
    station_task.abort();
    let station_log = {
        let lines = station_lines.lock().unwrap();
        let head = lines.iter().take(STATION_LOG_HEAD);
        let skipped = lines
            .len()
            .saturating_sub(STATION_LOG_HEAD + STATION_LOG_TAIL);
        let tail = lines
            .iter()
            .skip(STATION_LOG_HEAD.max(lines.len().saturating_sub(STATION_LOG_TAIL)));
        let gap = (skipped > 0).then(|| format!("... {skipped} lines left out ..."));
        head.cloned()
            .chain(gap)
            .chain(tail.cloned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let report = std::fs::read_to_string(report)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    Run {
        status,
        report,
        output: csms.dump(),
        station_log,
        elapsed,
    }
}

/// The steps that did not pass in a script report: `name: status (reason)`.
fn failed_steps(report: &Value) -> Vec<String> {
    report["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| step["status"] != "passed")
        .map(|step| {
            format!(
                "{}: {} ({})",
                step["name"].as_str().unwrap_or("?"),
                step["status"].as_str().unwrap_or("?"),
                step["reason"].as_str().unwrap_or("")
            )
        })
        .collect()
}

/// A short account of what failed in a script or suite report.
fn failures(report: &Value) -> String {
    match report["scenarios"].as_array() {
        Some(rows) => rows
            .iter()
            .filter(|row| row["status"] != "passed")
            .map(|row| {
                format!(
                    "{} {}: {} {}",
                    row["name"].as_str().unwrap_or("?"),
                    row["status"].as_str().unwrap_or("?"),
                    row["error"].as_str().unwrap_or(""),
                    failed_steps(&row["report"]).join("; ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        None => failed_steps(report).join("; "),
    }
}

/// Which checks of a block one test runs.
#[derive(Clone, Copy, Debug)]
enum Part {
    /// The checks of the set and of its `manual/` directory.
    All,
    /// Only the checks of the set.
    Unattended,
    /// Every `of`-th check of the set's `manual/` directory, from the `nth` (0-based): a block
    /// whose operator checks wait long runs them in several tests at the same time.
    Manual { nth: usize, of: usize },
}

impl Part {
    /// The checks of `block` in `set` that this part runs, in file order.
    fn files(self, set: &str, block: char) -> Vec<PathBuf> {
        let manual = || block_files(&format!("{set}/manual"), block);
        match self {
            Self::All => block_files(set, block)
                .into_iter()
                .chain(manual())
                .collect(),
            Self::Unattended => block_files(set, block),
            Self::Manual { nth, of } => manual().into_iter().skip(nth).step_by(of).collect(),
        }
    }

    /// A short label for the station id.
    fn label(self) -> String {
        match self {
            Self::All => "all".to_owned(),
            Self::Unattended => "unattended".to_owned(),
            Self::Manual { nth, of } => format!("manual{}of{of}", nth + 1),
        }
    }
}

/// Runs the checks of `block` in `set` that `part` names in file order and then in reverse
/// order against one station in one `kirby-csms` process. Returns how long the run took, or
/// why it failed.
async fn block_run(
    set: &str,
    protocol: Protocol,
    block: char,
    part: Part,
) -> Result<Duration, String> {
    let forward = part.files(set, block);
    if forward.is_empty() {
        return Ok(Duration::ZERO);
    }
    let dir = tempfile::tempdir().unwrap();
    // A file named twice runs once: the reverse order runs from copies.
    let reverse_dir = dir.path().join("reverse");
    std::fs::create_dir(&reverse_dir).unwrap();
    let mut args: Vec<OsString> = Vec::new();
    for path in &forward {
        args.extend(["--script".into(), path.clone().into_os_string()]);
    }
    // A string default stays a string: SetVariables gets "1", and TC_J_01 runs in seconds.
    args.extend(["--var".into(), "aligned_interval=1".into()]);
    // TC_J_06 waits the interval plus 2 s for clock-aligned values that must not come.
    args.extend(["--var".into(), "aligned_window_ms=3000".into()]);
    args.extend([
        "--var".into(),
        format!("retry_window_ms={RETRY_WINDOW_MS}").into(),
    ]);
    for path in forward.iter().rev() {
        let copy = reverse_dir.join(file_name(path));
        std::fs::copy(path, &copy).unwrap();
        args.extend(["--script".into(), copy.into_os_string()]);
    }
    let expected: Vec<String> = forward
        .iter()
        .map(|path| stem(path))
        .chain(forward.iter().rev().map(|path| stem(path)))
        .collect();
    let id = format!("CP-{block}-{}-{}", set.replace('v', ""), part.label());
    let report = dir.path().join("report.json");
    let run = run_checks(protocol, &id, &report, &args, &[], BLOCK_WAIT).await;
    let rows: Vec<(String, String)> = run.report["scenarios"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            // The reverse run repeats every name, so the suite appends the file: `NAME (PATH)`.
            let name = row["name"].as_str().unwrap_or("?");
            let name = name.split_once(" (").map_or(name, |(name, _)| name);
            (
                name.to_owned(),
                row["status"].as_str().unwrap_or("?").to_owned(),
            )
        })
        .collect();
    let names: Vec<&String> = rows.iter().map(|(name, _)| name).collect();
    let all_passed = rows.iter().all(|(_, status)| status == "passed");
    if run.status.code() == Some(0)
        && run.report["status"] == "passed"
        && names.iter().copied().eq(expected.iter())
        && all_passed
    {
        Ok(run.elapsed)
    } else {
        Err(format!(
            "{set} block {block} ({part:?}): expected {expected:?} to pass, ran {names:?}\n{}",
            run.describe()
        ))
    }
}

/// Runs `block` for 2.0.1 and 2.1 at the same time and fails with both outcomes.
async fn block_test(block: char) {
    block_part_test(block, Part::All).await;
}

/// Runs `part` of `block` for 2.0.1 and 2.1 at the same time and fails with both outcomes.
async fn block_part_test(block: char, part: Part) {
    let (older, newer) = tokio::join!(
        block_run("v201", Protocol::V201, block, part),
        block_run("v21", Protocol::V21, block, part)
    );
    eprintln!("block {block} ({part:?}): 2.0.1 {older:?}, 2.1 {newer:?}");
    assert!(older.is_ok() && newer.is_ok(), "{older:?}\n{newer:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_b_checks_pass_in_both_orders() {
    block_test('B').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_c_checks_pass_in_both_orders() {
    block_part_test('C', Part::Unattended).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_c_operator_checks_pass_in_both_orders() {
    block_part_test('C', Part::Manual { nth: 0, of: 3 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_second_c_operator_checks_pass_in_both_orders() {
    block_part_test('C', Part::Manual { nth: 1, of: 3 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_third_c_operator_checks_pass_in_both_orders() {
    block_part_test('C', Part::Manual { nth: 2, of: 3 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_d_checks_pass_in_both_orders() {
    block_test('D').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_e_checks_pass_in_both_orders() {
    block_part_test('E', Part::Unattended).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_e_operator_checks_pass_in_both_orders() {
    block_part_test('E', Part::Manual { nth: 0, of: 2 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_second_e_operator_checks_pass_in_both_orders() {
    block_part_test('E', Part::Manual { nth: 1, of: 2 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_g_checks_pass_in_both_orders() {
    block_test('G').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_j_checks_pass_in_both_orders() {
    block_test('J').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_p_checks_pass_in_both_orders() {
    block_test('P').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_f_checks_pass_in_both_orders() {
    block_test('F').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_h_checks_pass_in_both_orders() {
    block_test('H').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_k_checks_pass_in_both_orders() {
    block_test('K').await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_m_checks_pass_in_both_orders() {
    block_test('M').await;
}

/// Runs one script file on its own against a fresh 2.0.1 station prepared with `before`.
async fn single_run(script: &Path, id: &str, before: &[Prep]) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("report.json");
    let args: Vec<OsString> = vec!["--script".into(), script.as_os_str().to_owned()];
    run_checks(Protocol::V201, id, &report, &args, before, CHECK_WAIT).await
}

/// The first step of a script report that did not pass: (name, reason).
fn first_failure(report: &Value) -> (String, String) {
    let step = report["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|step| step["status"] == "failed")
        .unwrap_or(&Value::Null);
    (
        step["name"].as_str().unwrap_or_default().to_owned(),
        step["reason"].as_str().unwrap_or_default().to_owned(),
    )
}

/// An OCPPCommCtrlr.OfflineThreshold answer to a GetVariables request.
fn offline_threshold_answer(value: &Value) -> Value {
    json!({"getVariableResult": [{
        "attributeStatus": "Accepted",
        "attributeType": "Actual",
        "attributeValue": value,
        "component": {"name": "OCPPCommCtrlr"},
        "variable": {"name": "OfflineThreshold"},
    }]})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_station_that_reports_another_value_fails_tc_b_06() {
    // The station answers both GetVariables of the check with 301, whatever it holds.
    let reply = Prep::Step(json!({
        "action": "reply", "call": "GetVariables", "times": 2,
        "result": offline_threshold_answer(&json!("301")),
    }));
    let script = checks_dir("v201").join("TC_B_06_CS.toml");
    let run = single_run(&script, "CP-WRONG-VALUE", &[reply]).await;
    assert_eq!(run.status.code(), Some(1), "{}", run.describe());
    assert_eq!(run.report["status"], "failed", "{}", run.describe());
    let (step, _) = first_failure(&run.report);
    assert_eq!(step, "OfflineThreshold read as 300", "{}", run.describe());
    assert!(
        run.report.to_string().contains("301"),
        "the evidence names the value: {}",
        run.describe()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_that_breaks_the_schema_fails_the_check() {
    // `attributeValue` is a number: the answer matches the check's payload pattern but not
    // the GetVariablesResponse schema.
    let reply = Prep::Answer {
        call: "GetVariables",
        payload: offline_threshold_answer(&json!(300)),
    };
    let script = checks_dir("v201").join("TC_B_06_CS.toml");
    let run = single_run(&script, "CP-BAD-SCHEMA", &[reply]).await;
    assert_eq!(run.status.code(), Some(1), "{}", run.describe());
    let (step, reason) = first_failure(&run.report);
    assert_eq!(
        step,
        "OfflineThreshold read before the check",
        "{}",
        run.describe()
    );
    assert!(reason.contains("attributeValue"), "{}", run.describe());
}

/// A script that waits for a DataTransfer from the station.
fn data_transfer_script(check_schemas: bool) -> String {
    format!(
        r#"name = "data-transfer"
ocpp_version = "2.0.1"
check_schemas = {check_schemas}

[vars]
station = "CP-1"

[[steps]]
name = "station connected and booted"
action = "wait_station"
station = "${{station}}"
booted = true

[[steps]]
name = "data transfer received"
action = "wait_call"
station = "${{station}}"
call = "DataTransfer"
timeout_ms = 30000
"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invalid_station_call_fails_under_check_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("data-transfer.toml");
    // A DataTransfer without the required `vendorId`.
    let invalid = || {
        Prep::Booted(json!({
            "action": "send_raw", "call": "DataTransfer",
            "payload": {"data": "no vendor"}, "validate": false,
        }))
    };
    // Without `check_schemas` the CALL satisfies the step.
    std::fs::write(&script, data_transfer_script(false)).unwrap();
    let run = single_run(&script, "CP-INVALID-CALL", &[invalid()]).await;
    assert_eq!(run.status.code(), Some(0), "{}", run.describe());
    std::fs::write(&script, data_transfer_script(true)).unwrap();
    let run = single_run(&script, "CP-INVALID-CALL", &[invalid()]).await;
    assert_eq!(run.status.code(), Some(1), "{}", run.describe());
    // A violation fails the step that is running when it arrives: the CALL may come while
    // the first step still waits for the boot.
    let (step, reason) = first_failure(&run.report);
    assert!(
        ["station connected and booted", "data transfer received"].contains(&step.as_str()),
        "{}",
        run.describe()
    );
    assert!(
        reason.contains("schema") && reason.contains("DataTransfer"),
        "{}",
        run.describe()
    );
}

/// The prompt of a `manual_action` is acted on through its `example`, as for the checks in
/// `manual/`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manual_action_is_acted_on_through_its_example() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("manual.toml");
    std::fs::write(
        &script,
        r#"name = "manual"
ocpp_version = "2.0.1"
check_schemas = true

[vars]
station = "CP-1"

[[steps]]
name = "station connected and booted"
action = "wait_station"
station = "${station}"
booted = true

[[steps]]
name = "data transfer sent"
action = "manual_action"
station = "${station}"
text = "Send a DataTransfer from the station."
call = "DataTransfer"
payload_contains = { vendorId = "org.example.manual" }
example = { action = "data_transfer", vendor_id = "org.example.manual" }
timeout_ms = 30000
"#,
    )
    .unwrap();
    let run = single_run(&script, "CP-MANUAL", &[]).await;
    assert_eq!(run.status.code(), Some(0), "{}", run.describe());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forbidden_call_fails_expect_no_call() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("forbidden-heartbeat.toml");
    std::fs::write(
        &script,
        r#"name = "forbidden-heartbeat"
ocpp_version = "2.0.1"
check_schemas = true

[vars]
station = "CP-1"

[[steps]]
name = "station connected and booted"
action = "wait_station"
station = "${station}"
booted = true

[[steps]]
name = "heartbeat triggered"
action = "call"
station = "${station}"
call = "TriggerMessage"
payload = { requestedMessage = "Heartbeat" }
expect_payload = { status = "Accepted" }

[[steps]]
name = "no heartbeat"
action = "expect_no_call"
station = "${station}"
call = "Heartbeat"
after = "heartbeat triggered"
within_ms = 60000
"#,
    )
    .unwrap();
    let run = single_run(&script, "CP-FORBIDDEN", &[]).await;
    assert_eq!(run.status.code(), Some(1), "{}", run.describe());
    let (step, reason) = first_failure(&run.report);
    assert_eq!(step, "no heartbeat", "{}", run.describe());
    assert!(reason.contains("Heartbeat"), "{}", run.describe());
}

/// The test cases of `test-cases.toml` by id.
fn cases_by_id() -> BTreeMap<String, coverage::TestCase> {
    coverage::test_cases(&STATION)
        .into_iter()
        .map(|case| (case.id.clone(), case))
        .collect()
}

fn str_of<'a>(table: &'a toml::Table, key: &str) -> Option<&'a str> {
    table.get(key).and_then(toml::Value::as_str)
}

fn steps_of<'a>(table: &'a toml::Table, key: &str) -> Vec<&'a toml::Table> {
    table
        .get(key)
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
        .collect()
}

/// `call` of a step as a list (a name or an array of names).
fn calls_of(step: &toml::Table) -> Vec<&str> {
    match step.get("call") {
        Some(toml::Value::String(call)) => vec![call.as_str()],
        Some(toml::Value::Array(calls)) => calls.iter().filter_map(toml::Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Whether a main step checks something the station does.
fn asserts(step: &toml::Table) -> bool {
    match str_of(step, "action") {
        Some("call") => ["expect_payload", "expect_status", "expect_error"]
            .iter()
            .any(|key| step.contains_key(*key)),
        Some("wait_call" | "expect_no_call" | "manual_action") => true,
        _ => false,
    }
}

/// Checks one station check file; returns what is wrong with it.
fn lint(
    path: &Path,
    version: &str,
    manual: bool,
    cases: &BTreeMap<String, coverage::TestCase>,
) -> Vec<String> {
    let mut wrong = Vec::new();
    let table = read_table(path);
    let file_stem = stem(path);
    let name = str_of(&table, "name").unwrap_or_default();
    if name != file_stem {
        wrong.push(format!("`name` is {name:?}, the file is {file_stem}"));
    }
    match cases.get(name) {
        None => wrong.push(format!("{name} is not a Part 6 charging-station test case")),
        Some(case) => {
            if !case.editions.iter().any(|e| e == version) {
                wrong.push(format!("{name} is not in the {version} Part 6"));
            }
            if str_of(&table, "description") != Some(case.title.as_str()) {
                wrong.push(format!("`description` is not the title {:?}", case.title));
            }
        }
    }
    if str_of(&table, "ocpp_version") != Some(version) {
        wrong.push(format!("`ocpp_version` is not {version:?}"));
    }
    let tags: BTreeSet<&str> = table
        .get("tags")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .collect();
    let protocol_tag = format!("ocpp{version}");
    for wanted in ["station-check", protocol_tag.as_str()]
        .into_iter()
        .chain(manual.then_some("manual"))
    {
        if !tags.contains(wanted) {
            wrong.push(format!("the tags lack `{wanted}`"));
        }
    }
    if table.get("check_schemas").and_then(toml::Value::as_bool) != Some(true) {
        wrong.push("`check_schemas` is not true".to_owned());
    }
    let block = file_stem.chars().nth(3).unwrap_or('?');
    if !BLOCK_TESTS.contains(&block) {
        wrong.push(format!(
            "block {block} has no test that runs it: add it to BLOCK_TESTS and a test like the_b_checks_pass_in_both_orders"
        ));
    }
    let steps = steps_of(&table, "steps");
    let cleanup = steps_of(&table, "cleanup");
    let first = steps.first();
    if first.and_then(|s| str_of(s, "action")) != Some("wait_station")
        || first
            .and_then(|s| s.get("booted"))
            .and_then(toml::Value::as_bool)
            != Some(true)
    {
        wrong.push("the first step is not `wait_station` with `booted = true`".to_owned());
    }
    if !steps.iter().any(|step| asserts(step)) {
        wrong.push("no main step checks the station".to_owned());
    }
    let all: Vec<&toml::Table> = steps.iter().chain(&cleanup).copied().collect();
    for step in &all {
        if str_of(step, "action") == Some("manual_action") {
            if !manual {
                wrong.push("a `manual_action` outside `manual/`".to_owned());
            }
            if !step.contains_key("example") {
                wrong.push("a `manual_action` without `example`".to_owned());
            }
        }
    }
    if manual
        && !all
            .iter()
            .any(|s| str_of(s, "action") == Some("manual_action"))
    {
        wrong.push("a check in `manual/` without `manual_action`".to_owned());
    }
    wrong.extend(reset_barriers(&all));
    wrong
}

/// After a Reset the station is still known as booted: the next command must wait for the
/// BootNotification that follows that Reset. A Reset the check expects to be refused
/// (`status` other than Accepted or Scheduled) reboots nothing and needs no barrier.
fn reset_barriers(all: &[&toml::Table]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (at, step) in all.iter().enumerate() {
        if str_of(step, "action") != Some("call") || calls_of(step) != ["Reset"] {
            continue;
        }
        let refused = step
            .get("expect_payload")
            .and_then(|payload| payload.get("status"))
            .and_then(|status| status.as_str())
            .is_some_and(|status| status != "Accepted" && status != "Scheduled");
        if refused {
            continue;
        }
        let reset = str_of(step, "name").unwrap_or_default();
        let barrier = all.iter().skip(at + 1).any(|later| {
            str_of(later, "action") == Some("wait_call")
                && calls_of(later).contains(&"BootNotification")
                && !reset.is_empty()
                && str_of(later, "after") == Some(reset)
        });
        if !barrier {
            wrong.push(format!(
                "the Reset step {reset:?} has no later `wait_call` BootNotification with `after = {reset:?}`"
            ));
        }
    }
    wrong
}

/// Every check is named after its Part 6 test case, carries its title and tags, and has the
/// shape the self-test relies on.
#[test]
fn every_check_is_named_tagged_and_shaped() {
    let cases = cases_by_id();
    let mut problems = Vec::new();
    for (set, _, version, manual) in SETS {
        for path in files(set) {
            for problem in lint(&path, version, manual, &cases) {
                problems.push(format!("{set}/{}: {problem}", file_name(&path)));
            }
        }
    }
    assert!(!files("v201").is_empty() && !files("v21").is_empty());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Every 2.1 file is its 2.0.1 twin with the version and the protocol tag swapped, except
/// the checks of test cases that only 2.1 defines.
#[test]
fn the_2_1_set_mirrors_the_2_0_1_set() {
    let only_2_1: BTreeSet<String> = coverage::test_cases(&STATION)
        .into_iter()
        .filter(|case| case.editions == ["2.1"])
        .map(|case| format!("{}.toml", case.id))
        .collect();
    for (v201, v21) in [("v201", "v21"), ("v201/manual", "v21/manual")] {
        let names =
            |set: &str| -> Vec<String> { files(set).iter().map(|p| file_name(p)).collect() };
        let shared: Vec<String> = names(v21)
            .into_iter()
            .filter(|name| !only_2_1.contains(name))
            .collect();
        assert_eq!(names(v201), shared, "{v21} has the files of {v201}");
        for file in names(v201) {
            let read = |set: &str| std::fs::read_to_string(checks_dir(set).join(&file)).unwrap();
            let twin = read(v21)
                .replacen("ocpp_version = \"2.1\"", "ocpp_version = \"2.0.1\"", 1)
                .replacen("\"ocpp2.1\"", "\"ocpp2.0.1\"", 1);
            assert_eq!(
                read(v201).trim_end(),
                twin.trim_end(),
                "{v21}/{file} drifted from {v201}/{file}"
            );
        }
    }
}

/// Test case id -> the check files that follow it, per version (`2.0.1`, `2.1`).
fn checked_cases() -> Checked {
    let mut checked = Checked::new();
    for (set, _, version, _) in SETS {
        for path in files(set) {
            let name = str_of(&read_table(&path), "name")
                .unwrap_or_default()
                .to_owned();
            checked
                .entry(name)
                .or_default()
                .push((version, format!("{set}/{}", file_name(&path))));
        }
    }
    checked
}

/// `docs/station-coverage.md` lists every Part 6 charging-station test case with its check or
/// the reason it has none, and matches the checks, the test case list and `coverage.toml`.
/// `STATION_COVERAGE_UPDATE=1 cargo test -p kirby-csms --test station_checks coverage`
/// rewrites the page.
#[test]
fn the_coverage_page_matches_the_checks() {
    let cases = coverage::test_cases(&STATION);
    let checked = checked_cases();
    let reasons = coverage::not_checked(&STATION);
    coverage::check_consistency(&STATION, &cases, &checked, &reasons, |file| {
        str_of(&read_table(&checks_dir(file)), "description")
            .unwrap_or_default()
            .to_owned()
    });
    let page = coverage::coverage_page(&STATION, &cases, &checked, &reasons);
    coverage::compare_page(&STATION, &page);
}
