//! `kirby-csms ctl`: the real binary as a client of the real `kirby-csms` HTTP API, with real
//! `kirby-ocpp-core` stations behind it, a small fake API where the answer must be wrong, and
//! a test CA for TLS.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use kirby_ocpp_core::station::Snapshot;
use kirby_ocpp_core::{Station, StationConfig, StationHandle, SystemClock};
use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

const WAIT: Duration = Duration::from_secs(30);

fn scrub(command: &mut Command) {
    for (name, _) in std::env::vars() {
        if name.starts_with("KIRBY_CSMS_") {
            command.env_remove(name);
        }
    }
}

fn csms_command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
    scrub(&mut command);
    command.args(args);
    command
}

/// Kills the child when the test ends, however it ends.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A running `kirby-csms` with the API on.
struct Csms {
    guard: Guard,
    _lines: Receiver<String>,
    station_addr: String,
    api_url: String,
}

impl Csms {
    fn start(args: &[&str]) -> Self {
        let mut all = vec![
            "--listen",
            "127.0.0.1:0",
            "--api-listen",
            "127.0.0.1:0",
            "--json",
        ];
        all.extend_from_slice(args);
        let mut child = csms_command(&all)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let guard = Guard(child);
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut station_addr = None;
        let mut api_url = None;
        while station_addr.is_none() || api_url.is_none() {
            let line = lines.recv_timeout(WAIT).expect("startup lines");
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match value["type"].as_str() {
                Some("listening") => station_addr = value["addr"].as_str().map(str::to_owned),
                Some("api_listening") => api_url = value["url"].as_str().map(str::to_owned),
                _ => {}
            }
        }
        Self {
            guard,
            _lines: lines,
            station_addr: station_addr.unwrap(),
            api_url: api_url.unwrap(),
        }
    }

    fn ctl(&self, args: &[&str]) -> Out {
        run_ctl(&["--url", &self.api_url], args, &[], None)
    }

    fn ctl_env(&self, env: &[(&str, &str)], args: &[&str]) -> Out {
        run_ctl(&["--url", &self.api_url], args, env, None)
    }
}

/// What a `ctl` run printed.
#[derive(Debug)]
struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}", self.stdout))
    }

    fn lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn ok(self) -> Self {
        assert_eq!(self.code, 0, "{self:?}");
        self
    }
}

/// Runs `kirby-csms ctl <global> <args>`; every wait has a deadline and the child dies with
/// the test.
fn run_ctl(global: &[&str], args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Out {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
    scrub(&mut command);
    command.arg("ctl").args(global).args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    let mut guard = Guard(
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    if let Some(text) = stdin {
        let mut pipe = guard.0.stdin.take().unwrap();
        pipe.write_all(text.as_bytes()).unwrap();
    }
    let mut stdout = guard.0.stdout.take().unwrap();
    let mut stderr = guard.0.stderr.take().unwrap();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = out_tx.send(bytes);
    });
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        let _ = err_tx.send(bytes);
    });
    let stdout = out_rx.recv_timeout(WAIT).expect("ctl did not finish");
    let stderr = err_rx.recv_timeout(WAIT).expect("ctl did not finish");
    let status = guard.0.wait().unwrap();
    Out {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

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

fn write(dir: &Path, file: &str, text: &str) -> String {
    let path = dir.join(file);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

/// A one-connection fake API: answers any request with `answer` and closes.
fn fake_api(answer: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if socket.read_exact(&mut byte).is_err() {
                    return;
                }
                head.push(byte[0]);
            }
            let _ = socket.write_all(&answer);
        }
    });
    url
}

// ---- the routes ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_cover_stations_history_transactions_and_metrics() {
    let csms = Csms::start(&[]);
    // A space-free id with characters that need percent-encoding in a path.
    let _station = station(&csms.station_addr, "CP+я").await;

    let health = csms.ctl(&["health"]).ok().json();
    assert_eq!(health["ok"], true);
    assert_eq!(health["stations"], 1);
    assert!(csms.ctl(&["index"]).ok().json()["resources"].is_array());
    let stations = csms.ctl(&["stations"]).ok().json();
    assert_eq!(stations["stations"][0]["id"], "CP+я");
    let one = csms.ctl(&["station", "CP+я"]).ok().json();
    assert_eq!(one["id"], "CP+я");
    assert!(one["state"].is_object());

    let history = csms.ctl(&["history", "CP+я", "--kind", "call"]).ok().json();
    let frames = history["frames"].as_array().unwrap();
    assert_ne!(frames.len(), 0);
    assert!(frames.iter().all(|frame| frame["kind"] == "call"));
    // A 1.6 station has no 2.1 frames. Filtering for one must still reach the API.
    for kind in ["send", "result_error"] {
        let page = csms.ctl(&["history", "CP+я", "--kind", kind]).ok().json();
        assert_eq!(page["frames"], serde_json::json!([]));
        let rows = csms
            .ctl(&["export", "history", "CP+я", "--kind", kind])
            .ok();
        assert_eq!(rows.stdout.trim(), "");
    }
    let limited = csms.ctl(&["history", "CP+я", "--limit", "1"]).ok().json();
    assert_eq!(limited["frames"].as_array().unwrap().len(), 1);
    // The cursor of one answer continues the next.
    let cursor = history["next_cursor"].as_str().unwrap();
    let after = csms
        .ctl(&["history", "CP+я", "--since", cursor])
        .ok()
        .json();
    assert_eq!(after["gap"], false);
    let by_action = csms
        .ctl(&["history", "CP+я", "--action", "BootNotification"])
        .ok()
        .json();
    assert_ne!(by_action["frames"].as_array().unwrap().len(), 0);

    let transactions = csms.ctl(&["transactions"]).ok().json();
    assert_eq!(transactions["truncated"], false);
    assert!(transactions["transactions"].is_array());
    assert_eq!(
        csms.ctl(&["transactions", "--state", "stopped", "--station", "CP+я"])
            .ok()
            .json()["transactions"],
        serde_json::json!([])
    );

    let metrics = csms.ctl(&["metrics"]).ok();
    assert!(
        metrics.stdout.contains("kirby_csms_build_info"),
        "{metrics:?}"
    );
    assert!(
        csms.ctl(&["--pretty", "health"])
            .ok()
            .stdout
            .contains("\n  ")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_report_the_outcome_in_the_exit_code() {
    let csms = Csms::start(&[]);
    let _station = station(&csms.station_addr, "CP-1").await;

    let answered = csms
        .ctl(&["call", "CP-1", "GetConfiguration", "--timeout-ms", "20000"])
        .ok()
        .json();
    assert_eq!(answered["ok"], true);
    assert_eq!(answered["outcome"], "result");
    let payload = csms
        .ctl(&[
            "call",
            "CP-1",
            "ChangeConfiguration",
            "--payload",
            r#"{"key":"HeartbeatInterval","value":"60"}"#,
        ])
        .ok()
        .json();
    assert_eq!(payload["result"]["status"], "Accepted");
    // The payload can come from a file or from standard input.
    let from_stdin = run_ctl(
        &["--url", &csms.api_url],
        &["call", "CP-1", "ChangeConfiguration", "--payload-file", "-"],
        &[],
        Some(r#"{"key":"HeartbeatInterval","value":"61"}"#),
    )
    .ok()
    .json();
    assert_eq!(from_stdin["result"]["status"], "Accepted");

    // A CALLERROR from the station is an answer of the API, and exit code 4.
    let refused = csms.ctl(&["call", "CP-1", "NoSuchAction"]);
    assert_eq!(refused.code, 4, "{refused:?}");
    assert_eq!(refused.json()["ok"], false);

    // The API refuses the request: the error body is on stderr, exit code 1.
    let unknown = csms.ctl(&["call", "nobody", "Reset"]);
    assert_eq!(unknown.code, 1, "{unknown:?}");
    assert_eq!(unknown.stdout, "");
    let error: Value = serde_json::from_str(&unknown.stderr).unwrap();
    assert_eq!(error["error"]["code"], "unknown_station");

    let bulk = csms
        .ctl(&[
            "bulk",
            "CP-*",
            "GetConfiguration",
            "--only-protocol",
            "ocpp1.6",
        ])
        .ok()
        .json();
    assert_eq!(bulk["results"].as_array().unwrap().len(), 1);
    assert_eq!(bulk["results"][0]["station"], "CP-1");
    // A pattern that matches no station is exit code 4, so a typo does not pass in CI.
    let none = csms.ctl(&["bulk", "other-*", "Reset"]);
    assert_eq!(none.code, 4, "{none:?}");
    assert_eq!(none.json()["results"], serde_json::json!([]));
    assert!(
        none.stderr.contains("no station matched the pattern"),
        "{none:?}"
    );
    let mixed = csms.ctl(&["bulk", "CP-?", "NoSuchAction"]);
    assert_eq!(mixed.code, 4, "{mixed:?}");

    let forget = csms.ctl(&["forget", "CP-1"]);
    assert_eq!(forget.code, 1, "{forget:?}");
    let error: Value = serde_json::from_str(&forget.stderr).unwrap();
    assert_eq!(error["error"]["code"], "conflict");
}

#[test]
fn rules_round_trip() {
    let csms = Csms::start(&[]);
    let set = csms
        .ctl(&[
            "rules",
            "set",
            "Heartbeat",
            "--payload",
            r#"{"currentTime":"2030-01-01T00:00:00Z"}"#,
        ])
        .ok()
        .json();
    assert_eq!(set["set"], true);
    assert_eq!(
        csms.ctl(&["rules", "list"]).ok().json()["rules"][0],
        "Heartbeat"
    );
    let scoped = csms
        .ctl(&[
            "rules",
            "set",
            "Authorize",
            "--station",
            "CP 1",
            "--only-protocol",
            "ocpp1.6",
            "--payload",
            r#"{"idTagInfo":{"status":"Blocked"}}"#,
        ])
        .ok()
        .json();
    assert_eq!(scoped["station"], "CP 1");
    assert_eq!(scoped["protocol"], "ocpp1.6");
    let shown = csms
        .ctl(&["rules", "show", "Authorize", "--station", "CP 1"])
        .ok()
        .json();
    assert_eq!(shown["payload"]["idTagInfo"]["status"], "Blocked");
    let listed = csms
        .ctl(&["rules", "list", "--station", "CP 1"])
        .ok()
        .json();
    assert_eq!(listed["rules"].as_array().unwrap().len(), 1);
    let missing = csms.ctl(&["rules", "show", "Heartbeat", "--station", "CP 1"]);
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("unknown_rule"), "{missing:?}");
    assert_eq!(
        csms.ctl(&["rules", "clear", "Authorize", "--station", "CP 1"])
            .ok()
            .json()["cleared"],
        true
    );
    assert_eq!(
        csms.ctl(&["rules", "clear", "Heartbeat"]).ok().json()["cleared"],
        true
    );
    // A rule needs a payload; a bad action is the API's refusal.
    assert_eq!(csms.ctl(&["rules", "set", "Heartbeat"]).code, 2);
    let bad = csms.ctl(&["rules", "set", "NoSuchAction", "--payload", "{}"]);
    assert_eq!(bad.code, 1, "{bad:?}");
    assert!(bad.stderr.contains("unsupported_action"), "{bad:?}");
}

#[test]
fn faults_round_trip() {
    let csms = Csms::start(&[]);
    let added = csms
        .ctl(&[
            "faults",
            "add",
            "Heartbeat",
            "--kind",
            "call_error",
            "--times",
            "2",
        ])
        .ok()
        .json();
    assert_eq!(added["injected"], true);
    let id = added["id"].as_str().unwrap().to_owned();
    let station_fault = csms
        .ctl(&[
            "faults",
            "add",
            "StartTransaction",
            "--kind",
            "silence",
            "--station",
            "CP-1",
            "--only-protocol",
            "ocpp1.6",
        ])
        .ok()
        .json();
    assert_eq!(station_fault["remaining"], 3);
    let listed = csms.ctl(&["faults", "list"]).ok().json();
    assert_eq!(listed["faults"].as_array().unwrap().len(), 2);
    assert_eq!(listed["faults"][0]["id"], id.as_str());
    assert_eq!(
        csms.ctl(&["faults", "remove", &id]).ok().json()["removed"],
        true
    );
    assert_eq!(
        csms.ctl(&["faults", "remove", &id]).ok().json()["removed"],
        false
    );
    assert_eq!(csms.ctl(&["faults", "clear"]).ok().json()["remaining"], 0);
    let invalid = csms.ctl(&[
        "faults",
        "add",
        "Heartbeat",
        "--kind",
        "invalid_payload",
        "--payload",
        r#"{"currentTime":5}"#,
    ]);
    assert_eq!(invalid.code, 0, "{invalid:?}");
    assert_eq!(
        csms.ctl(&["faults", "add", "Heartbeat", "--kind", "invalid_payload"])
            .code,
        2
    );
    // A one-time regular answer, such as a boot answered `Pending`.
    let pending = r#"{"status":"Pending","interval":5,"currentTime":"2030-01-01T00:00:00Z"}"#;
    let added = csms.ctl(&[
        "faults",
        "add",
        "BootNotification",
        "--kind",
        "result",
        "--times",
        "1",
        "--payload",
        pending,
    ]);
    assert_eq!(added.code, 0, "{added:?}");
    let listed = csms.ctl(&["faults", "list"]).ok().json();
    let kinds: Vec<(&str, &str)> = listed["faults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["action"].as_str().unwrap(), f["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Heartbeat", "invalid_payload"),
            ("BootNotification", "result")
        ]
    );
    assert_eq!(
        csms.ctl(&["faults", "add", "Heartbeat", "--kind", "result"])
            .code,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exports_go_to_stdout_or_a_private_file() {
    let csms = Csms::start(&[]);
    let _station = station(&csms.station_addr, "CP-1").await;

    let ndjson = csms.ctl(&["export", "history", "CP-1"]).ok();
    let frames = ndjson.lines();
    assert_ne!(frames.len(), 0);
    assert!(frames.iter().all(|frame| frame["station"] == "CP-1"));
    let csv = csms
        .ctl(&["export", "history", "CP-1", "--as", "csv", "--kind", "call"])
        .ok();
    assert!(
        csv.stdout.starts_with(
            "cursor,ts,station,direction,kind,id,action,payload,code,description,details"
        ),
        "{csv:?}"
    );

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("history.csv");
    let file_text = file.to_str().unwrap();
    let written = csms
        .ctl(&[
            "export", "history", "CP-1", "--as", "csv", "--output", file_text,
        ])
        .ok();
    assert!(written.stdout.is_empty(), "{written:?}");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("cursor,ts,")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let json_file = dir.path().join("transactions.json");
    csms.ctl(&[
        "export",
        "transactions",
        "--as",
        "json",
        "--output",
        json_file.to_str().unwrap(),
    ])
    .ok();
    let value: Value = serde_json::from_slice(&std::fs::read(&json_file).unwrap()).unwrap();
    assert_eq!(value["truncated"], false);
    let csv = csms.ctl(&["export", "transactions"]).ok();
    assert!(csv.stdout.starts_with("station,id,connector,"), "{csv:?}");

    // A refused request leaves no file behind.
    let refused = dir.path().join("refused.csv");
    let out = csms.ctl(&[
        "export",
        "history",
        "nobody",
        "--output",
        refused.to_str().unwrap(),
    ]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(!refused.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_export_replaces_an_existing_file_with_a_private_one_and_refuses_a_symlink() {
    use std::os::unix::fs::PermissionsExt as _;
    let csms = Csms::start(&[]);
    let _station = station(&csms.station_addr, "CP-1").await;
    let dir = tempfile::tempdir().unwrap();

    let old = dir.path().join("old.csv");
    std::fs::write(&old, "old").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
    csms.ctl(&[
        "export",
        "history",
        "CP-1",
        "--as",
        "csv",
        "--output",
        old.to_str().unwrap(),
    ])
    .ok();
    assert!(
        std::fs::read_to_string(&old)
            .unwrap()
            .starts_with("cursor,ts,")
    );
    let mode = std::fs::metadata(&old).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(leftovers.len(), 1, "no temp file stays behind");

    let target = dir.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    let link = dir.path().join("link.csv");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = csms.ctl(&[
        "export",
        "history",
        "CP-1",
        "--output",
        link.to_str().unwrap(),
    ]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("symbolic link"), "{out:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

// ---- the token ---------------------------------------------------------------------------------

#[test]
fn the_token_comes_from_the_environment_or_a_file_and_is_never_printed() {
    let dir = tempfile::tempdir().unwrap();
    let server_token = write(dir.path(), "server.token", "s3cret-token\n");
    let csms = Csms::start(&["--api-token-file", &server_token]);

    let missing = csms.ctl(&["health"]);
    assert_eq!(missing.code, 1, "{missing:?}");
    assert!(missing.stderr.contains("unauthorized"));
    let wrong = csms.ctl_env(&[("KIRBY_CSMS_API_TOKEN", "wrong-token")], &["health"]);
    assert_eq!(wrong.code, 1, "{wrong:?}");
    assert!(!wrong.stdout.contains("wrong-token") && !wrong.stderr.contains("wrong-token"));

    let by_env = csms.ctl_env(&[("KIRBY_CSMS_API_TOKEN", "s3cret-token")], &["health"]);
    assert_eq!(by_env.code, 0, "{by_env:?}");
    // The file has a trailing newline; the environment variable for the file works too.
    assert_eq!(csms.ctl(&["--token-file", &server_token, "health"]).code, 0);
    let by_file_env = csms.ctl_env(&[("KIRBY_CSMS_API_TOKEN_FILE", &server_token)], &["health"]);
    assert_eq!(by_file_env.code, 0, "{by_file_env:?}");

    // Both sources together are a usage error.
    let both = csms.ctl_env(
        &[("KIRBY_CSMS_API_TOKEN", "s3cret-token")],
        &["--token-file", &server_token, "health"],
    );
    assert_eq!(both.code, 2, "{both:?}");
    assert!(!both.stderr.contains("s3cret-token"));
    // A token that could break the request head is refused before anything is sent.
    let bad = write(dir.path(), "bad.token", "abc\r\nX-Evil: 1\n");
    let out = csms.ctl(&["--token-file", &bad, "health"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(!out.stderr.contains("Evil"), "{out:?}");
    let spaced = csms.ctl_env(&[("KIRBY_CSMS_API_TOKEN", "two words")], &["health"]);
    assert_eq!(spaced.code, 2, "{spaced:?}");
    assert!(!spaced.stderr.contains("two words"));
    let empty = csms.ctl_env(&[("KIRBY_CSMS_API_TOKEN", "")], &["health"]);
    assert_eq!(empty.code, 2, "{empty:?}");
    let unreadable = csms.ctl(&["--token-file", "/nonexistent/token", "health"]);
    assert_eq!(unreadable.code, 2, "{unreadable:?}");
}

#[test]
fn the_url_comes_from_the_environment_and_never_holds_credentials() {
    let csms = Csms::start(&[]);
    let out = run_ctl(
        &[],
        &["health"],
        &[("KIRBY_CSMS_API_URL", &csms.api_url)],
        None,
    );
    assert_eq!(out.code, 0, "{out:?}");
    // Credentials in the URL are refused and never echoed.
    let out = run_ctl(
        &["--url", "http://user:hunter2@127.0.0.1:1"],
        &["health"],
        &[],
        None,
    );
    assert_eq!(out.code, 2, "{out:?}");
    assert!(!out.stderr.contains("hunter2"), "{out:?}");
}

// ---- usage and transport errors --------------------------------------------------------------

#[test]
fn usage_errors_exit_with_two() {
    let cases: &[&[&str]] = &[
        &[],
        &["nonsense"],
        &["--timeout", "0", "health"],
        &["--url", "ftp://x", "health"],
        &["--url", "http://127.0.0.1:1/?a=b", "health"],
        &["--client-cert", "c.pem", "health"],
        &[
            "rules",
            "clear",
            "Heartbeat",
            "--station",
            "A",
            "--only-protocol",
            "ocpp1.6",
        ],
        &["history", "CP-1", "--since", "42"],
        &["history", "CP-1", "--kind", "other"],
        &["transactions", "--limit", "10001"],
        &["call", "CP-1", "Reset", "--timeout-ms", "0"],
        &["call", "CP-1", "Reset", "--payload", "{not json"],
        &[
            "call",
            "CP-1",
            "Reset",
            "--payload",
            "{}",
            "--payload-file",
            "x",
        ],
        &[
            "call",
            "CP-1",
            "Reset",
            "--payload-file",
            "/nonexistent/payload.json",
        ],
        &["events", "--count", "0"],
    ];
    for args in cases {
        let out = run_ctl(&["--url", "http://127.0.0.1:9"], args, &[], None);
        assert_eq!(out.code, 2, "{args:?}: {out:?}");
        assert!(
            out.stdout.is_empty() || args.is_empty(),
            "{args:?}: {out:?}"
        );
    }
}

#[test]
fn ctl_must_be_the_first_argument_and_the_server_flags_do_not_apply_to_it() {
    let out = csms_command(&["--json", "ctl", "health"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("first argument"));
    // The server's token variable needs no --api-listen for the client.
    let csms = Csms::start(&[]);
    let out = run_ctl(
        &["--url", &csms.api_url],
        &["health"],
        &[("KIRBY_CSMS_API_TOKEN", "unused-by-an-open-api")],
        None,
    );
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn unreachable_and_foreign_servers_exit_with_three() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let out = run_ctl(&["--url", &closed], &["health"], &[], None);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("cannot connect"), "{out:?}");

    for answer in [
        &b"SSH-2.0-OpenSSH\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<html>",
        b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n{\"short\":",
        b"",
    ] {
        let url = fake_api(answer.to_vec());
        let out = run_ctl(&["--url", &url], &["health"], &[], None);
        assert_eq!(out.code, 3, "{answer:?}: {out:?}");
    }
    // An error status without a JSON body is still an API error.
    let url = fake_api(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec());
    let out = run_ctl(&["--url", &url], &["health"], &[], None);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("HTTP 400"), "{out:?}");
}

#[test]
fn text_from_the_api_cannot_reach_the_terminal_as_control_characters() {
    let body = "{\"note\":\"a\\u001b[2Jb\u{202e}c\u{85}d\"}";
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let url = fake_api(answer.into_bytes());
    let out = run_ctl(&["--url", &url], &["health"], &[], None).ok();
    assert!(!out.stdout.contains('\u{202e}') && !out.stdout.contains('\u{85}'));
    assert!(!out.stdout.contains('\u{1b}'));
    let value = out.json();
    assert_eq!(value["note"], "a\u{1b}[2Jb\u{202e}c\u{85}d");
    // The error body goes through the same escaping.
    let body = "{\"error\":{\"code\":\"x\",\"message\":\"m\u{202e}\"}}";
    let answer = format!(
        "HTTP/1.1 500 Oops\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let url = fake_api(answer.into_bytes());
    let out = run_ctl(&["--url", &url], &["health"], &[], None);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(!out.stderr.contains('\u{202e}'), "{out:?}");
    // A raw carriage return outside a string is JSON whitespace, but must not reach stderr
    // (it would let the server overwrite the start of the line); same for a non-JSON body.
    for body in ["{\"error\":{\"code\":\"x\"},\r\"a\":1}", "bad\rtext"] {
        let answer = format!(
            "HTTP/1.1 500 Oops\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let url = fake_api(answer.into_bytes());
        let out = run_ctl(&["--url", &url], &["health"], &[], None);
        assert_eq!(out.code, 1, "{out:?}");
        assert!(!out.stderr.contains('\r'), "{out:?}");
        assert!(
            out.stderr.contains("500") || out.stderr.contains("\"code\""),
            "{out:?}"
        );
    }
}

#[test]
fn an_event_tail_without_an_event_id_says_that_events_may_be_missed() {
    let body = "event: a\ndata: {}\n\n";
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
        body.len()
    );
    // The fake API serves one connection; the reconnects are refused until the budget ends.
    let url = fake_api(answer.into_bytes());
    let out = run_ctl(&["--url", &url], &["events"], &[], None);
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout.trim(), "{}");
    assert!(
        out.stderr.contains("reconnecting without an event id"),
        "{out:?}"
    );
}

#[test]
fn an_event_tail_refuses_an_answer_that_is_no_event_stream() {
    let body = "<html>hi</html>";
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let url = fake_api(answer.into_bytes());
    let out = run_ctl(&["--url", &url], &["events"], &[], None);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("event stream"), "{out:?}");
}

// ---- events ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_event_tail_replays_exactly_after_an_event_id() {
    let csms = Csms::start(&[]);
    // An id from before the ring is answered with a resync that names the newest event.
    let resync = csms
        .ctl(&[
            "events",
            "--last-event-id",
            "1",
            "--count",
            "1",
            "--with-id",
        ])
        .ok()
        .lines();
    assert_eq!(resync[0]["event"], "resync");
    assert_eq!(resync[0]["data"]["type"], "resync");
    let start = resync[0]["id"].as_str().unwrap().to_owned();
    assert!(start.bytes().all(|b| b.is_ascii_digit()));

    let _a = station(&csms.station_addr, "CP-A").await;
    let _b = station(&csms.station_addr, "CP-B").await;

    let all = csms
        .ctl(&[
            "events",
            "--last-event-id",
            &start,
            "--count",
            "6",
            "--with-id",
        ])
        .ok()
        .lines();
    assert_eq!(all.len(), 6);
    let ids: Vec<u64> = all
        .iter()
        .map(|event| event["id"].as_str().unwrap().parse().unwrap())
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    assert!(ids[0] > start.parse::<u64>().unwrap());
    assert_eq!(all[0]["event"], "connected");

    // The first three, then everything after the third: together the same six, once each.
    let first = csms
        .ctl(&[
            "events",
            "--last-event-id",
            &start,
            "--count",
            "3",
            "--with-id",
        ])
        .ok()
        .lines();
    assert_eq!(first, all[..3]);
    let third = ids[2].to_string();
    let rest = csms
        .ctl(&[
            "events",
            "--last-event-id",
            &third,
            "--count",
            "3",
            "--with-id",
        ])
        .ok()
        .lines();
    assert_eq!(rest, all[3..]);

    // Without --with-id the line is the event object itself.
    let bare = csms
        .ctl(&["events", "--last-event-id", &start, "--count", "1"])
        .ok()
        .lines();
    assert_eq!(bare[0], all[0]["data"]);

    // A station filter shows that station only.
    let only_a = csms
        .ctl(&[
            "events",
            "--station",
            "CP-A",
            "--last-event-id",
            &start,
            "--count",
            "3",
        ])
        .ok()
        .lines();
    assert!(
        only_a.iter().all(|event| event["station"] == "CP-A"),
        "{only_a:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_event_tail_follows_live_events_and_gives_up_when_the_server_is_gone() {
    let mut csms = Csms::start(&[]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
    scrub(&mut command);
    let mut tail = Guard(
        command
            .args(["ctl", "--url", &csms.api_url, "events"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stdout = tail.0.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    // The stream is open once the server counts it; only then does a station make events
    // that the tail must show from the first one.
    let deadline = std::time::Instant::now() + WAIT;
    while !csms
        .ctl(&["metrics"])
        .ok()
        .stdout
        .lines()
        .any(|line| line == "kirby_csms_event_streams 1")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the tail never connected"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let _station = station(&csms.station_addr, "CP-live").await;
    let first = lines.recv_timeout(WAIT).expect("a live event");
    let value: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(value["type"], "connected");
    assert_eq!(value["station"], "CP-live");
    // Stopping the server ends the stream; the tail retries and then gives up with code 3.
    csms.guard.0.kill().unwrap();
    loop {
        match lines.recv_timeout(WAIT) {
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the tail did not give up"),
        }
    }
    let status = tail.0.wait().unwrap();
    assert_eq!(status.code(), Some(3));
}

// ---- MCP -------------------------------------------------------------------------------------

struct Mcp {
    guard: Guard,
    lines: Receiver<String>,
    stderr: Receiver<String>,
}

impl Mcp {
    fn start(url: &str, token: Option<&str>) -> Self {
        Self::start_with_args(url, token, &[])
    }

    fn start_with_args(url: &str, token: Option<&str>, args: &[&str]) -> Self {
        let mut command = csms_command(&["ctl", "mcp", "--url", url, "--pretty"]);
        command.args(args);
        if let Some(token) = token {
            command.env("KIRBY_CSMS_API_TOKEN", token);
        }
        let mut guard = Guard(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = guard.0.stdout.take().unwrap();
        let mut errors = guard.0.stderr.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let (tx, stderr) = mpsc::channel();
        thread::spawn(move || {
            let mut text = String::new();
            errors.read_to_string(&mut text).unwrap();
            let _ = tx.send(text);
        });
        Self {
            guard,
            lines,
            stderr,
        }
    }

    fn raw(&mut self, text: &str) {
        writeln!(self.guard.0.stdin.as_mut().unwrap(), "{text}").unwrap();
    }

    fn send(&mut self, request: &Value) {
        self.raw(&request.to_string());
    }

    fn receive(&self) -> Value {
        self.receive_with_timeout(WAIT)
    }

    fn receive_with_timeout(&self, timeout: Duration) -> Value {
        serde_json::from_str(&self.lines.recv_timeout(timeout).expect("MCP reply")).unwrap()
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.send(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
        let reply = self.receive();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 1);
        reply
    }

    fn send_tool(&mut self, id: u32, name: &str, arguments: &Value) {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }));
    }

    fn cancel(&mut self, id: u32) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}
        }));
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Value {
        self.request("tools/call", &json!({"name": name, "arguments": arguments}))
    }

    fn tool(&mut self, name: &str, arguments: &Value) -> Value {
        let reply = self.call(name, arguments);
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        assert_eq!(result["content"][0]["type"], "text");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["structuredContent"].to_string(), text);
        result["structuredContent"].clone()
    }

    fn close_stdin(&mut self) {
        drop(self.guard.0.stdin.take());
    }

    fn finish(self) -> String {
        self.finish_with_timeout(WAIT)
    }

    fn finish_with_timeout(mut self, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        self.close_stdin();
        assert_eq!(
            self.lines.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let stderr = self
            .stderr
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("MCP stderr EOF");
        loop {
            if let Some(status) = self.guard.0.try_wait().unwrap() {
                assert_eq!(status.code(), Some(0), "{stderr}");
                return stderr;
            }
            assert!(Instant::now() < deadline, "MCP did not exit");
            thread::yield_now();
        }
    }
}

#[test]
fn mcp_falls_back_from_batch_protocol() {
    let mut mcp = Mcp::start("http://127.0.0.1:1", None);
    let reply = mcp.request("initialize", &json!({"protocolVersion": "2025-03-26"}));
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    mcp.finish();
}

#[test]
fn mcp_preserves_request_id_containing_token() {
    let token = "test-token";
    let mut mcp = Mcp::start("http://127.0.0.1:1", Some(token));
    let id = format!("ping-{token}");
    mcp.send(&json!({"jsonrpc": "2.0", "id": id, "method": "ping"}));
    assert_eq!(
        mcp.receive(),
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    );
    mcp.finish();
}

#[test]
fn mcp_protocol_and_tool_schemas() {
    let csms = Csms::start(&[]);
    let mut mcp = Mcp::start(&csms.api_url, None);
    let init = mcp.request("initialize", &json!({"protocolVersion": "2024-11-05"}));
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "kirby-csms");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        init["result"]["capabilities"],
        json!({"tools": {"listChanged": false}})
    );
    for params in [json!({}), json!({"protocolVersion": "1900-01-01"})] {
        assert_eq!(
            mcp.request("initialize", &params)["result"]["protocolVersion"],
            "2025-06-18"
        );
    }
    for method in ["notifications/initialized", "unknown_notification"] {
        mcp.send(&json!({"jsonrpc": "2.0", "method": method}));
    }
    assert_eq!(mcp.request("ping", &json!({}))["result"], json!({}));
    let reply = mcp.request("tools/list", &json!({}));
    let tools = reply["result"]["tools"].as_array().unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "list_stations",
            "get_station",
            "get_history",
            "list_transactions",
            "list_actions",
            "send_call",
            "send_call_to_many",
            "list_rules",
            "set_rule",
            "clear_rule",
            "list_faults",
            "add_fault",
            "remove_fault",
            "clear_faults",
            "forget_station",
            "wait_for_event"
        ]
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let name = tool["name"].as_str().unwrap();
        let read_only =
            name.starts_with("list_") || name.starts_with("get_") || name == "wait_for_event";
        assert_eq!(tool["annotations"]["readOnlyHint"], read_only, "{name}");
        assert_eq!(
            tool["annotations"]["destructiveHint"],
            matches!(name, "forget_station" | "clear_faults"),
            "{name}"
        );
    }
    assert_eq!(
        mcp.request("bogus", &json!({}))["error"],
        json!({"code": -32601, "message": "method not found: bogus"})
    );
    for (raw, code, message) in [
        ("[]", -32600, "batches are not supported"),
        ("{", -32700, "parse error"),
    ] {
        mcp.raw(raw);
        assert_eq!(
            mcp.receive()["error"],
            json!({"code": code, "message": message})
        );
    }
    mcp.raw(&" ".repeat(16 * 1024 * 1024 + 1));
    assert_eq!(
        mcp.receive()["error"],
        json!({"code": -32700, "message": "message too large"})
    );
    for (tool, arguments) in [
        ("unknown", json!({})),
        ("list_stations", json!({"extra": true})),
        ("get_station", json!({})),
        ("get_station", json!({"station_id": 7})),
        ("get_history", json!({"station_id": "A", "limit": 0})),
        ("wait_for_event", json!({"types": []})),
    ] {
        assert_eq!(
            mcp.call(tool, &arguments)["error"]["code"],
            -32602,
            "{tool}"
        );
    }
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_calls_a_connected_station_and_reads_its_history() {
    let csms = Csms::start(&[]);
    let _station = station(&csms.station_addr, "CP+я").await;
    let mut mcp = Mcp::start(&csms.api_url, None);
    assert_eq!(
        mcp.tool("list_stations", &json!({}))["stations"][0]["id"],
        "CP+я"
    );
    assert_eq!(
        mcp.tool("list_actions", &json!({"protocol": "ocpp1.6"}))["protocol"],
        "ocpp1.6"
    );
    let reply = mcp.tool(
        "send_call",
        &json!({
            "station_id": "CP+я", "action": "Reset", "payload": {"type": "Soft"}
        }),
    );
    assert_eq!(reply["result"]["status"], "Accepted", "{reply}");
    let history = mcp.tool(
        "get_history",
        &json!({
            "station_id": "CP+я", "action": "Reset", "kind": "call", "direction": "out", "limit": 1
        }),
    );
    assert_eq!(history["frames"][0]["action"], "Reset");
    assert_eq!(history["frames"][0]["payload"]["type"], "Soft");
    mcp.finish();
}

#[test]
fn mcp_waits_for_every_event_type_of_the_event_stream() {
    let csms = Csms::start(&[]);
    let mut mcp = Mcp::start(&csms.api_url, None);
    let reply = mcp.request("tools/list", &json!({}));
    let wait = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "wait_for_event")
        .unwrap()
        .clone();
    // The event types of `GET /v1/events` (docs/api.md).
    let event_types = [
        "connected",
        "disconnected",
        "frame",
        "state",
        "malformed",
        "forgotten",
        "auth_failed",
        "upstream_failed",
        "signing_refused",
    ];
    assert_eq!(
        wait["inputSchema"]["properties"]["types"]["items"]["enum"],
        json!(event_types)
    );
    let description = wait["description"].as_str().unwrap();
    for name in event_types {
        assert!(description.contains(name), "{name}: {description}");
    }
    mcp.finish();
}

#[test]
fn mcp_manages_rules_and_faults() {
    let csms = Csms::start(&[]);
    let mut mcp = Mcp::start(&csms.api_url, None);
    let rule = json!({
        "action": "Heartbeat", "payload": {"currentTime": "2030-01-01T00:00:00Z"}
    });
    assert_eq!(mcp.tool("set_rule", &rule)["set"], true);
    assert_eq!(
        mcp.tool("list_rules", &json!({}))["rules"],
        json!(["Heartbeat"])
    );
    assert_eq!(
        mcp.tool("clear_rule", &json!({"action": "Heartbeat"}))["cleared"],
        true
    );
    assert_eq!(mcp.tool("list_rules", &json!({}))["rules"], json!([]));
    let invalid = mcp.call(
        "clear_rule",
        &json!({
            "action": "Heartbeat", "station_id": "A", "only_protocol": "ocpp1.6"
        }),
    );
    assert_eq!(
        invalid["error"],
        json!({
            "code": -32602, "message": "invalid params: only_protocol cannot be combined with station_id"
        })
    );
    let invalid = mcp.call(
        "add_fault",
        &json!({"action": "Heartbeat", "kind": "invalid_payload"}),
    );
    assert_eq!(
        invalid["error"],
        json!({
            "code": -32602, "message": "invalid params: payload is required for kind invalid_payload"
        })
    );
    let added = mcp.tool("add_fault", &json!({
        "action": "Heartbeat", "kind": "invalid_payload", "payload": {"currentTime": 42}, "times": 3
    }));
    let faults = mcp.tool("list_faults", &json!({}));
    assert_eq!(faults["faults"][0]["id"], added["id"]);
    assert_eq!(faults["faults"][0]["remaining"], 3);
    assert_eq!(
        mcp.tool("remove_fault", &json!({"fault_id": added["id"]}))["removed"],
        true
    );
    mcp.tool(
        "add_fault",
        &json!({"action": "Heartbeat", "kind": "silence"}),
    );
    mcp.tool("clear_faults", &json!({}));
    assert_eq!(mcp.tool("list_faults", &json!({}))["faults"], json!([]));
    mcp.finish();
}

fn wait_for_streams(csms: &Csms, count: u32) {
    let deadline = std::time::Instant::now() + WAIT;
    let metric = format!("kirby_csms_event_streams {count}");
    while !csms
        .ctl(&["metrics"])
        .ok()
        .stdout
        .lines()
        .any(|line| line == metric)
    {
        assert!(std::time::Instant::now() < deadline, "expected {metric}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_waits_for_live_events_without_blocking_ping() {
    let csms = Csms::start(&[]);
    let _early = station(&csms.station_addr, "early").await;
    let mut mcp = Mcp::start(&csms.api_url, None);
    mcp.send_tool(
        2,
        "wait_for_event",
        &json!({
            "types": ["connected"], "station_id": "live", "timeout_ms": 20_000
        }),
    );
    wait_for_streams(&csms, 1);
    assert_eq!(mcp.request("ping", &json!({}))["result"], json!({}));
    let _other = station(&csms.station_addr, "other").await;
    let _live = station(&csms.station_addr, "live").await;
    let event = mcp.receive();
    assert_eq!(event["id"], 2);
    assert_eq!(event["result"]["structuredContent"]["event"], "connected");
    assert_eq!(
        event["result"]["structuredContent"]["data"]["station"],
        "live"
    );
    wait_for_streams(&csms, 0);

    mcp.send_tool(
        3,
        "wait_for_event",
        &json!({"types": ["connected"], "timeout_ms": 20_000}),
    );
    wait_for_streams(&csms, 1);
    mcp.cancel(3);
    wait_for_streams(&csms, 0);
    assert_eq!(
        mcp.tool("wait_for_event", &json!({"timeout_ms": 50})),
        json!({"timed_out": true})
    );

    mcp.finish();
}

async fn mcp_api_request(listener: &tokio::net::TcpListener, path: &str) -> tokio::net::TcpStream {
    tokio::time::timeout(WAIT, async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio::io::BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                return socket.into_inner();
            }
        }
    })
    .await
    .expect("MCP API request")
}

async fn mcp_api_write(socket: &mut tokio::net::TcpStream, answer: &[u8]) {
    tokio::time::timeout(WAIT, socket.write_all(answer))
        .await
        .expect("MCP API response")
        .unwrap();
}

async fn mcp_api_disconnected(socket: &mut tokio::net::TcpStream) {
    let read = tokio::time::timeout(Duration::from_secs(2), socket.read(&mut [0; 1]))
        .await
        .expect("MCP did not close the API connection");
    match read {
        Ok(bytes) => assert_eq!(bytes, 0),
        // A client that closes before reading the response head can reset the socket.
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
}

const MCP_SSE_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
const MCP_JSON_ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";

#[tokio::test]
async fn mcp_slow_call_allows_ping_and_wait_cancellation() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut mcp = Mcp::start(&format!("http://{}", listener.local_addr().unwrap()), None);
    mcp.send_tool(2, "wait_for_event", &json!({"timeout_ms": 300_000}));
    let mut events = mcp_api_request(&listener, "/v1/events").await;
    mcp_api_write(&mut events, MCP_SSE_HEAD).await;

    mcp.send_tool(3, "list_stations", &json!({}));
    let mut stations = mcp_api_request(&listener, "/v1/stations").await;
    mcp.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    mcp.cancel(2);
    assert_eq!(
        mcp.receive_with_timeout(Duration::from_secs(2)),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}})
    );
    mcp_api_disconnected(&mut events).await;

    mcp_api_write(&mut stations, MCP_JSON_ANSWER).await;
    let reply = mcp.receive();
    assert_eq!(reply["id"], 3);
    assert_eq!(reply["result"]["structuredContent"], json!({}));
    mcp.finish();
}

#[tokio::test]
async fn mcp_call_queue_is_bounded_fifo_and_cancellable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut mcp = Mcp::start(&format!("http://{}", listener.local_addr().unwrap()), None);
    mcp.send_tool(2, "list_stations", &json!({}));
    let mut running = mcp_api_request(&listener, "/v1/stations").await;
    for id in 3..=35 {
        mcp.send_tool(id, "get_station", &json!({"station_id": id.to_string()}));
    }
    assert_eq!(
        mcp.receive_with_timeout(Duration::from_secs(2)),
        json!({
            "jsonrpc": "2.0", "id": 35,
            "error": {"code": -32603, "message": "too many pending tool calls"}
        })
    );

    for id in 4..34 {
        mcp.cancel(id);
    }
    mcp.cancel(2);
    mcp.close_stdin();
    mcp_api_disconnected(&mut running).await;
    for id in [3, 34] {
        let mut station = mcp_api_request(&listener, &format!("/v1/stations/{id}")).await;
        mcp_api_write(&mut station, MCP_JSON_ANSWER).await;
        let reply = mcp.receive();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["structuredContent"], json!({}));
    }
    mcp.finish();
}

#[tokio::test]
async fn mcp_eof_aborts_pending_event_wait() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut mcp = Mcp::start(&format!("http://{}", listener.local_addr().unwrap()), None);
    mcp.send_tool(2, "wait_for_event", &json!({"timeout_ms": 300_000}));
    let mut events = mcp_api_request(&listener, "/v1/events").await;
    mcp_api_write(&mut events, MCP_SSE_HEAD).await;
    mcp.finish_with_timeout(Duration::from_secs(2));
}

#[tokio::test]
async fn mcp_wait_for_event_uses_request_timeout_for_head() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut mcp = Mcp::start_with_args(&url, None, &["--timeout", "1"]);
    mcp.send_tool(2, "wait_for_event", &json!({"timeout_ms": 300_000}));
    let _events = mcp_api_request(&listener, "/v1/events").await;
    let reply = mcp.receive_with_timeout(Duration::from_secs(5));
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["result"]["isError"], true);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let error: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        error,
        json!({"error": {
            "code": "transport",
            "message": format!("no complete answer from {url} within 1 s (raise --timeout)")
        }})
    );
    mcp.finish();
}

#[test]
fn mcp_preserves_api_errors_and_keeps_the_token_private() {
    fn api_error(reply: &Value, code: &str) {
        let result = &reply["result"];
        assert_eq!(result["isError"], true, "{reply}");
        assert!(result.get("structuredContent").is_none());
        let error: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(error["error"]["code"], code);
        assert!(error["error"]["message"].is_string());
    }

    let csms = Csms::start(&[]);
    let mut mcp = Mcp::start(&csms.api_url, None);
    let reply = mcp.call("get_station", &json!({"station_id": "nobody"}));
    api_error(&reply, "unknown_station");
    mcp.finish();

    let dir = tempfile::tempdir().unwrap();
    let token_file = write(dir.path(), "server.token", "test-server-token");
    let csms = Csms::start(&["--api-token-file", &token_file]);
    let token = "test-wrong-token";
    let mut mcp = Mcp::start(&csms.api_url, Some(token));
    let reply = mcp.call("list_stations", &json!({}));
    api_error(&reply, "unauthorized");
    assert!(!reply.to_string().contains(token));
    assert!(!mcp.finish().contains(token));

    // A foreign API can reflect the header it received, even in a successful answer.
    let body = json!([{"echo": token}]).to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let url = fake_api(response.into_bytes());
    let mut mcp = Mcp::start(&url, Some(token));
    let reply = mcp.call("list_stations", &json!({}));
    assert_eq!(reply["result"]["isError"], false);
    let items = &reply["result"]["structuredContent"]["items"];
    assert!(items.is_array());
    assert_eq!(reply["result"]["content"][0]["text"], items.to_string());
    assert!(!reply.to_string().contains(token));
    assert!(!mcp.finish().contains(token));

    let url = fake_api(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<html>".to_vec());
    let mut mcp = Mcp::start(&url, None);
    api_error(&mcp.call("list_stations", &json!({})), "transport");
    mcp.finish();
}

// ---- TLS -------------------------------------------------------------------------------------

struct Ca {
    pem: String,
    issuer: rcgen::Issuer<'static, KeyPair>,
}

fn name(cn: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    dn
}

fn ca(cn: &str) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name = name(cn);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let cert = params.self_signed(&key).unwrap();
    Ca {
        pem: cert.pem(),
        issuer: rcgen::Issuer::new(params, key),
    }
}

fn leaf(ca: &Ca, cn: &str) -> (String, String) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
    params.distinguished_name = name(cn);
    let cert = params.signed_by(&key, &ca.issuer).unwrap();
    (cert.pem(), key.serialize_pem())
}

#[test]
fn https_needs_a_trusted_ca_and_mutual_tls_a_client_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let servers = ca("server ca");
    let clients = ca("client ca");
    let (server_cert, server_key) = leaf(&servers, "api");
    let (client_cert, client_key) = leaf(&clients, "ctl");
    let token = write(dir.path(), "token", "tls-token\n");
    let cert_file = write(dir.path(), "cert.pem", &server_cert);
    let key_file = write(dir.path(), "key.pem", &server_key);
    let ca_file = write(dir.path(), "ca.pem", &servers.pem);
    let client_ca_file = write(dir.path(), "client-ca.pem", &clients.pem);
    let client_cert_file = write(dir.path(), "client.pem", &client_cert);
    let client_key_file = write(dir.path(), "client.key", &client_key);
    let other_ca = write(dir.path(), "other-ca.pem", &ca("other").pem);

    let csms = Csms::start(&[
        "--api-tls-cert",
        &cert_file,
        "--api-tls-key",
        &key_file,
        "--api-token-file",
        &token,
    ]);
    assert!(csms.api_url.starts_with("https://"));
    let ok = csms.ctl(&["--ca-file", &ca_file, "--token-file", &token, "health"]);
    assert_eq!(ok.code, 0, "{ok:?}");
    // A CA that did not sign the certificate refuses it. (The system roots are not used here:
    // a host without any would fail earlier, with another message.)
    let out = csms.ctl(&["--ca-file", &other_ca, "--token-file", &token, "health"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("TLS"), "{out:?}");
    assert!(!out.stderr.contains("tls-token"));
    // A plain-HTTP client against the TLS port is a transport error.
    let plain = csms.api_url.replacen("https://", "http://", 1);
    let out = run_ctl(
        &["--url", &plain, "--token-file", &token],
        &["health"],
        &[],
        None,
    );
    assert_eq!(out.code, 3, "{out:?}");
    // The token still applies over TLS.
    let out = csms.ctl(&["--ca-file", &ca_file, "health"]);
    assert_eq!(out.code, 1, "{out:?}");

    let mutual = Csms::start(&[
        "--api-tls-cert",
        &cert_file,
        "--api-tls-key",
        &key_file,
        "--api-tls-client-ca",
        &client_ca_file,
    ]);
    let ok = mutual.ctl(&[
        "--ca-file",
        &ca_file,
        "--client-cert",
        &client_cert_file,
        "--client-key",
        &client_key_file,
        "health",
    ]);
    assert_eq!(ok.code, 0, "{ok:?}");
    let without = mutual.ctl(&["--ca-file", &ca_file, "health"]);
    assert_eq!(without.code, 3, "{without:?}");
    // An unreadable or wrong key file is a usage error.
    let bad = mutual.ctl(&[
        "--ca-file",
        &ca_file,
        "--client-cert",
        &client_cert_file,
        "--client-key",
        &ca_file,
        "health",
    ]);
    assert_eq!(bad.code, 2, "{bad:?}");
}
