//! `kirby-ocpp ctl`: the real binary as a client of the real emulator API, with a mock CSMS
//! behind the station, a small fake API where the answer must be wrong, and a test CA for TLS.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use kirby_ocpp_testkit::{Reply, refused_addr};
use serde_json::{Value, json};

use crate::api::{mock, start};
use crate::support::{ChildGuard, output};

const DEADLINE: Duration = Duration::from_secs(15);

/// `kirby-ocpp ctl` with none of the emulator or client variables of the test environment.
pub(crate) fn ctl_command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-ocpp"));
    for (name, _) in std::env::vars() {
        if name.starts_with("KIRBY_OCPP_") || name.starts_with("OCPP_") {
            command.env_remove(name);
        }
    }
    command.arg("ctl").args(args).stdin(Stdio::null());
    command
}

/// Runs `kirby-ocpp ctl <args>` to the end (killed after the child limit).
fn ctl(args: &[&str]) -> Output {
    output(ctl_command(args))
}

fn url(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

/// An API URL where nothing listens.
pub(crate) fn unreachable() -> String {
    url(refused_addr())
}

fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json_out(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", text(&output.stdout)))
}

/// A one-connection fake API: answers any request with `answer` and closes.
pub(crate) fn fake_api(answer: Vec<u8>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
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

/// Starts `ctl step CP-1` in the background with a step that runs until connector 1 is
/// Unavailable (see [`release_station`]).
fn background_step(api: &str) -> ChildGuard {
    let step = json!({
        "action": "wait_for",
        "condition": {"kind": "connector_status", "connector": 1, "status": "Unavailable"},
        "timeout_ms": 60000
    });
    ChildGuard::spawn(
        ctl_command(&[
            "--url",
            api,
            "step",
            "CP-1",
            &step.to_string(),
            "--timeout-ms",
            "60000",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped()),
    )
}

/// Holds station CP-1 with a background step until `refused` (another step on the station)
/// reports `station_busy`. A background step that lost the race to a probe is started again.
/// Fails at the deadline.
pub(crate) fn hold_station(api: &str, mut refused: impl FnMut() -> bool) -> ChildGuard {
    let deadline = std::time::Instant::now() + DEADLINE;
    let mut holder = background_step(api);
    loop {
        if refused() {
            return holder;
        }
        if holder.exited() {
            holder = background_step(api);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the background step never held the station"
        );
    }
}

/// Ends the step of [`hold_station`]: the CSMS makes connector 1 of the 1.6 station
/// Unavailable.
pub(crate) async fn release_station(csms: &kirby_ocpp_testkit::MockCsms) {
    let answer = csms
        .send_call(
            "ChangeAvailability",
            json!({"connectorId": 1, "type": "Inoperative"}),
        )
        .await
        .unwrap();
    assert!(format!("{answer:?}").contains("Accepted"), "{answer:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ctl_step_exit_codes_follow_the_outcome() {
    let csms = mock("ocpp1.6").await;
    csms.respond("Authorize", |payload| {
        let status = if payload["idTag"] == "INVALID" {
            "Invalid"
        } else {
            "Accepted"
        };
        Reply::Result(json!({"idTagInfo":{"status":status}}))
    });
    let (_child, addr) = start(&csms, &[]).await;
    let api = url(addr);

    let out = ctl(&[
        "--url",
        &api,
        "step",
        "CP-1",
        r#"{"action":"plug","connector":1}"#,
    ]);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    let report = json_out(&out);
    assert_eq!(report["ok"], true);
    assert_eq!(report["step"]["status"], "passed");

    // The step from a file and from standard input.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("authorize.json");
    std::fs::write(&file, r#"{"action":"authorize","id_tag":"VALID"}"#).unwrap();
    let out = ctl(&[
        "--url",
        &api,
        "step",
        "CP-1",
        "--step-file",
        file.to_str().unwrap(),
    ]);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    let mut piped = ctl_command(&["--url", &api, "step", "CP-1", "--step-file", "-"]);
    piped.stdin(Stdio::piped());
    piped.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = ChildGuard::spawn(&mut piped);
    child
        .stdin()
        .write_all(br#"{"action":"heartbeat"}"#)
        .unwrap();
    child.close_stdin();
    let out = crate::support::finish(child).await;
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));

    // A rejected token is a report with ok false: exit 4.
    let out = ctl(&[
        "--url",
        &api,
        "step",
        "CP-1",
        r#"{"action":"authorize","id_tag":"INVALID"}"#,
    ]);
    assert_eq!(code(&out), Some(4), "{}", text(&out.stderr));
    assert_eq!(json_out(&out)["ok"], false);

    // API errors: exit 1 with the error body on stderr.
    let out = ctl(&["--url", &api, "step", "NOBODY", r#"{"action":"heartbeat"}"#]);
    assert_eq!(code(&out), Some(1));
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"]["code"], "unknown_station");
    let out = ctl(&["--url", &api, "step", "CP-1", r#"{"action":"expect_call"}"#]);
    assert_eq!(code(&out), Some(1));
    assert!(text(&out.stderr).contains("unsupported_step"));
    let mut busy = None;
    let holder = hold_station(&api, || {
        let out = ctl(&["--url", &api, "step", "CP-1", r#"{"action":"heartbeat"}"#]);
        let refused = code(&out) == Some(1);
        busy = Some(out);
        refused
    });
    let busy = busy.unwrap();
    let error: Value = serde_json::from_slice(&busy.stderr).unwrap();
    assert_eq!(error["error"]["code"], "station_busy");
    // The held step passes once its condition holds.
    release_station(&csms).await;
    let out = crate::support::finish(holder).await;
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    assert_eq!(json_out(&out)["ok"], true);
}

#[test]
fn ctl_usage_and_transport_errors_exit_with_two_and_three() {
    // Usage errors: exit 2 before any request.
    let unreachable = unreachable();
    for args in [
        vec!["step", "CP-1"],
        vec!["step", "CP-1", "{}", "--step-file", "x.json"],
        vec!["step", "CP-1", "{"],
        vec!["step", "CP-1", "[]"],
        vec!["step", "CP-1", "--step-file", "/nonexistent/step.json"],
        vec!["step", "CP-1", "{}", "--timeout-ms", "0"],
        vec!["log", "CP-1", "--limit", "0"],
        vec!["steps", "ocpp1.5"],
    ] {
        let mut all = vec!["--url", unreachable.as_str()];
        all.extend(args.iter());
        let out = ctl(&all);
        assert_eq!(code(&out), Some(2), "{args:?}: {}", text(&out.stderr));
    }

    // Transport errors: exit 3.
    let out = ctl(&["--url", &unreachable, "health"]);
    assert_eq!(code(&out), Some(3), "{}", text(&out.stderr));
    let foreign = fake_api(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<html>".to_vec());
    let out = ctl(&["--url", &foreign, "health"]);
    assert_eq!(code(&out), Some(3), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("not JSON"),
        "{}",
        text(&out.stderr)
    );
}

/// A closed stderr drops the warning about a shared token file and the error line; the exit
/// code still says what happened.
#[cfg(unix)]
#[test]
fn ctl_survives_a_closed_stderr() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    std::fs::write(&token, "secret\n").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let unreachable = unreachable();
    let mut command = ctl_command(&[
        "--url",
        &unreachable,
        "--token-file",
        token.to_str().unwrap(),
        "health",
    ]);
    command.stdout(Stdio::piped()).stderr(writer);
    let out = ChildGuard::spawn(&mut command).finish(crate::support::CHILD_LIMIT);
    assert_eq!(code(&out), Some(3), "{:?}", out.status);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ctl_reads_stations_log_and_the_step_catalog() {
    let csms = mock("ocpp2.0.1").await;
    let (_child, addr) = start(&csms, &["--protocol", "ocpp2.0.1"]).await;
    let api = url(addr);
    for (args, key) in [
        (vec!["health"], "api_version"),
        (vec!["index"], "resources"),
        (vec!["stations"], "stations"),
        (vec!["station", "CP-1"], "state"),
        (vec!["log", "CP-1", "--limit", "2"], "latest"),
        (vec!["steps", "ocpp2.0.1"], "steps"),
    ] {
        let mut all = vec!["--url", api.as_str()];
        all.extend(args.iter());
        let out = ctl(&all);
        assert_eq!(code(&out), Some(0), "{args:?}: {}", text(&out.stderr));
        assert!(json_out(&out).get(key).is_some(), "{args:?}");
    }
    // `--limit` without `--since` shows the newest entries: the tail of the whole log.
    let all = json_out(&ctl(&["--url", &api, "log", "CP-1", "--limit", "1000"]));
    let log = json_out(&ctl(&["--url", &api, "log", "CP-1", "--limit", "1"]));
    let entries = all["entries"].as_array().unwrap();
    let id = |entry: &Value| entry["id"].as_str().unwrap().parse::<u64>().unwrap();
    let newest_then = id(entries.last().unwrap());
    let since = log["next_cursor"].as_str().unwrap();
    let newest_now: u64 = since.parse().unwrap();
    assert!(newest_now >= newest_then, "{log} vs {all}");
    assert!(entries.len() > 1, "{all}");
    assert_eq!(log["entries"].as_array().map(Vec::len), Some(1), "{log}");
    let out = ctl(&["--url", &api, "step", "CP-1", r#"{"action":"heartbeat"}"#]);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    let next = json_out(&ctl(&["--url", &api, "log", "CP-1", "--since", since]));
    let first = next["entries"][0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{next}"));
    assert!(
        first.parse::<u64>().unwrap() > since.parse().unwrap(),
        "{next}"
    );
    let pretty = ctl(&["--url", &api, "--pretty", "health"]);
    assert!(text(&pretty.stdout).contains("\n  \"ok\": true"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ctl_must_be_first_and_ignores_station_flags_and_config() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let api = url(addr);
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.toml");
    std::fs::write(&broken, "this is = = not toml").unwrap();
    let mut command = ctl_command(&["health"]);
    command
        .env("KIRBY_OCPP_CONFIG", &broken)
        .env("OCPP_API_TOKEN", "server-side-token")
        .env("OCPP_URL", "ws://127.0.0.1:1/ocpp")
        .env("KIRBY_OCPP_API_URL", &api);
    let out = output(command);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    assert_eq!(json_out(&out)["ok"], true);

    let mut late = crate::api::command();
    late.args(["--json", "ctl", "--url", &api, "health"]);
    let out = output(late);
    assert_eq!(code(&out), Some(2));
    assert!(
        text(&out.stderr).contains("first argument"),
        "{}",
        text(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ctl_events_resume_after_the_last_event_id() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let api = url(addr);
    let log = json_out(&ctl(&["--url", &api, "log", "CP-1"]));
    let latest = log["latest"].as_str().unwrap().to_owned();
    let out = ctl(&["--url", &api, "step", "CP-1", r#"{"action":"heartbeat"}"#]);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    // The station may still be finishing its boot (status notifications, state
    // changes) after `latest` was read: count the events up to the heartbeat
    // from the log, then expect exactly those from the resumed stream.
    let since = json_out(&ctl(&[
        "--url", &api, "log", "CP-1", "--since", &latest, "--limit", "1000",
    ]));
    let entries = since["entries"].as_array().unwrap();
    let is_heartbeat = |entry: &Value| {
        entry["event"] == "frame"
            && entry["data"]["action"] == "Heartbeat"
            && entry["data"]["direction"] == "out"
    };
    let upto = entries
        .iter()
        .position(is_heartbeat)
        .unwrap_or_else(|| panic!("no heartbeat in {entries:?}"))
        + 1;
    let count = upto.to_string();
    let out = ctl(&[
        "--url",
        &api,
        "events",
        "--station",
        "CP-1",
        "--last-event-id",
        &latest,
        "--count",
        &count,
        "--with-id",
    ]);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    let lines: Vec<Value> = text(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), upto);
    let first: u64 = lines[0]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(first, latest.parse::<u64>().unwrap() + 1, "{lines:?}");
    assert!(lines.last().is_some_and(is_heartbeat), "{lines:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ctl_speaks_https_with_a_private_ca_and_mutual_tls() {
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose, IsCa,
        KeyPair,
    };
    let issuer = || {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap()
    };
    let ca = issuer();
    let other = issuer();
    let server_key = KeyPair::generate().unwrap();
    let server_cert = CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .signed_by(&server_key, &ca)
        .unwrap();
    let client_key = KeyPair::generate().unwrap();
    let mut client_params = CertificateParams::default();
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let client_cert = client_params.signed_by(&client_key, &ca).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let write = |file: &str, pem: String| {
        let path = dir.path().join(file);
        std::fs::write(&path, pem).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let cert = write("cert.pem", server_cert.pem());
    let key = write("key.pem", server_key.serialize_pem());
    let ca_file = write("ca.pem", ca.pem());
    let other_ca = write("other.pem", other.pem());
    let client_cert_file = write("client.pem", client_cert.pem());
    let client_key_file = write("client.key", client_key.serialize_pem());
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(
        &csms,
        &[
            "--api-tls-cert",
            &cert,
            "--api-tls-key",
            &key,
            "--api-tls-client-ca",
            &ca_file,
        ],
    )
    .await;
    let api = format!("https://{addr}");
    let mutual = [
        "--client-cert",
        client_cert_file.as_str(),
        "--client-key",
        client_key_file.as_str(),
    ];
    let mut args = vec!["--url", api.as_str(), "--ca-file", ca_file.as_str()];
    args.extend(mutual);
    args.push("health");
    let out = ctl(&args);
    assert_eq!(code(&out), Some(0), "{}", text(&out.stderr));
    assert_eq!(json_out(&out)["ok"], true);
    // Without the client certificate, or with a CA that did not sign the server: exit 3.
    let out = ctl(&["--url", &api, "--ca-file", &ca_file, "health"]);
    assert_eq!(code(&out), Some(3), "{}", text(&out.stderr));
    let mut args = vec!["--url", api.as_str(), "--ca-file", other_ca.as_str()];
    args.extend(mutual);
    args.push("health");
    let out = ctl(&args);
    assert_eq!(code(&out), Some(3), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("TLS"), "{}", text(&out.stderr));
}
