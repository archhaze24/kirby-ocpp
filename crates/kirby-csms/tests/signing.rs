//! The signing CA of `kirby-csms` (`--signing-ca-cert`, `--signing-ca-key`) with a real
//! OCPP 1.6 station: the station's own certificate request is signed and installed, and the
//! manual `sign_certificate` works from stdin, the HTTP API and scripts.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use kirby_ocpp_core::station::{Command as StationCommand, Snapshot};
use kirby_ocpp_core::{Station, StationConfig, StationHandle, SystemClock};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const WAIT: Duration = Duration::from_secs(30);

/// Settings the environment of the test run must not change.
const ENV_VARS: &[&str] = &[
    "KIRBY_CSMS_CONFIG",
    "KIRBY_CSMS_PROFILE",
    "KIRBY_CSMS_LISTEN",
    "KIRBY_CSMS_API_LISTEN",
    "KIRBY_CSMS_API_TOKEN",
    "KIRBY_CSMS_WEB",
    "KIRBY_CSMS_JSON",
    "KIRBY_CSMS_STDIN",
    "KIRBY_CSMS_NO_TUI",
    "KIRBY_CSMS_SCRIPT",
    "KIRBY_CSMS_SECURITY_PROFILE",
    "KIRBY_CSMS_SIGNING_CA_CERT",
    "KIRBY_CSMS_SIGNING_CA_KEY",
];

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
    for var in ENV_VARS {
        command.env_remove(var);
    }
    command.args(args);
    command
}

/// Writes a self-signed CA (`ca.pem`, `ca.key`) into `dir` and returns both paths.
fn write_ca(dir: &Path) -> (String, String) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "Test CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let cert = params.self_signed(&key).unwrap();
    let cert_path = dir.join("ca.pem");
    let key_path = dir.join("ca.key");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    (
        cert_path.to_str().unwrap().to_owned(),
        key_path.to_str().unwrap().to_owned(),
    )
}

/// A running `kirby-csms` with JSON output, stdin commands and the API.
struct Csms {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<String>,
    addr: String,
    api_addr: Option<String>,
}

impl Csms {
    fn start(args: &[&str]) -> Self {
        let mut all = vec!["--listen", "127.0.0.1:0", "--json", "--stdin"];
        all.extend_from_slice(args);
        let mut child = command(&all)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut csms = Self {
            child,
            stdin,
            lines,
            seen: Vec::new(),
            addr: String::new(),
            api_addr: None,
        };
        let listening = csms.wait(|v| v["type"] == "listening");
        listening["addr"]
            .as_str()
            .unwrap()
            .clone_into(&mut csms.addr);
        if args.contains(&"--api-listen") {
            let api = csms.wait(|v| v["type"] == "api_listening");
            csms.api_addr = api["addr"].as_str().map(str::to_owned);
        }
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
                Err(error) => panic!("no matching line ({error:?}): {:#?}", self.seen),
            }
        }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// `POST` to the API; the status and the JSON body.
    async fn post(&self, path: &str, body: &str) -> (u16, Value) {
        self.request("POST", path, body).await
    }

    /// `GET` from the API; the status and the JSON body.
    async fn get(&self, path: &str) -> (u16, Value) {
        self.request("GET", path, "").await
    }

    async fn request(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let addr = self.api_addr.as_deref().expect("the API is on");
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut request =
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        let _ = write!(request, "Content-Length: {}\r\n\r\n{body}", body.len());
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        tokio::time::timeout(WAIT, stream.read_to_end(&mut raw))
            .await
            .expect("response in time")
            .unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").expect("complete response");
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    /// Waits for the process to end and returns its exit code and output lines.
    fn finish(mut self) -> (i32, Vec<String>) {
        self.stdin = None;
        loop {
            match self.lines.recv_timeout(WAIT) {
                Ok(line) => self.seen.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("process did not exit: {:#?}", self.seen),
            }
        }
        let status = self.child.wait().unwrap();
        (status.code().unwrap_or(-1), self.seen.clone())
    }
}

impl Drop for Csms {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An OCPP 1.6 station connected to `addr` and booted.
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

/// Waits until the station has installed a client certificate.
async fn wait_installed(station: &StationHandle) -> Snapshot {
    let mut snapshots = station.watch_snapshot();
    tokio::time::timeout(
        WAIT,
        snapshots.wait_for(|s| {
            !s.certificate_request_pending
                && s.certificates
                    .iter()
                    .any(|c| c.kind == "ChargePointCertificate")
        }),
    )
    .await
    .expect("certificate installed in time")
    .unwrap()
    .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_station_certificate_is_signed_and_reissued_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_ca(dir.path());
    let mut csms = Csms::start(&[
        "--api-listen",
        "127.0.0.1:0",
        "--signing-ca-cert",
        &cert,
        "--signing-ca-key",
        &key,
    ]);
    let addr = csms.addr.clone();
    let station = station(&addr, "CP-SIGN").await;

    // No CSR yet: nothing to sign.
    let (status, body) = csms
        .post("/v1/stations/CP-SIGN/certificates/sign", "{}")
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "no_certificate_request");

    station
        .send(StationCommand::RequestCertificate)
        .await
        .unwrap();
    let snapshot = wait_installed(&station).await;
    let installed = snapshot
        .certificates
        .iter()
        .find(|c| c.kind == "ChargePointCertificate")
        .unwrap();
    assert!(installed.subject.contains("CN=CP-SIGN"), "{installed:?}");
    let signed = csms.wait(|v| {
        v["type"] == "frame" && v["action"] == "CertificateSigned" && v["direction"] == "out"
    });
    assert!(
        signed["payload"]["certificateChain"]
            .as_str()
            .is_some_and(|chain| chain.matches("BEGIN CERTIFICATE").count() == 2),
        "{signed}"
    );
    // The state keeps the CSR; the 2.x fields are always present, null in 1.6.
    let (_, detail) = csms.get("/v1/stations/CP-SIGN").await;
    let request = &detail["state"]["certificate_request"];
    let mut keys: Vec<&str> = request
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["certificate_type", "csr", "received_at", "request_id"],
        "{detail}"
    );
    assert!(request["certificate_type"].is_null() && request["request_id"].is_null());

    // Signed again from stdin: the station answers (it has no pending request any more).
    csms.send(
        &json!({"cmd": "sign_certificate", "station": "CP-SIGN", "expired": true, "id": "s1"})
            .to_string(),
    );
    let reply = csms.wait(|v| v["type"] == "result" && v["id"] == "s1");
    assert_eq!(reply["action"], "CertificateSigned", "{reply}");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(reply["result"]["status"].is_string(), "{reply}");
    csms.send(
        &json!({"cmd": "sign_certificate", "station": "CP-SIGN", "valid_days": 0, "id": "s2"})
            .to_string(),
    );
    let reply = csms.wait(|v| v["type"] == "result" && v["id"] == "s2");
    assert_eq!(reply["ok"], false);
    assert!(
        reply["error"].as_str().unwrap().contains("valid_days"),
        "{reply}"
    );

    // And through the API.
    let (status, body) = csms
        .post(
            "/v1/stations/CP-SIGN/certificates/sign",
            r#"{"valid_days":30}"#,
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["outcome"], "result");
    assert!(body["result"]["status"].is_string(), "{body}");
    for (bad, code) in [
        (r#"{"valid_days":4000}"#, 400),
        (r#"{"expired":"yes"}"#, 400),
        (r#"{"other":1}"#, 400),
        ("[]", 400),
    ] {
        let (status, body) = csms
            .post("/v1/stations/CP-SIGN/certificates/sign", bad)
            .await;
        assert_eq!(status, code, "{bad}: {body}");
        assert_eq!(body["error"]["code"], "bad_request");
    }
    let (status, body) = csms.post("/v1/stations/NOPE/certificates/sign", "{}").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], "unknown_station");
    let _ = station.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_signing_ca_nothing_is_signed() {
    let mut csms = Csms::start(&["--api-listen", "127.0.0.1:0"]);
    let addr = csms.addr.clone();
    let station = station(&addr, "CP-NOCA").await;
    station
        .send(StationCommand::RequestCertificate)
        .await
        .unwrap();
    csms.wait(|v| v["type"] == "frame" && v["action"] == "SignCertificate");
    let (status, body) = csms
        .post("/v1/stations/CP-NOCA/certificates/sign", "{}")
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "no_signing_ca");
    csms.send(r#"{"cmd":"sign_certificate","station":"CP-NOCA","id":"n"}"#);
    let reply = csms.wait(|v| v["type"] == "result" && v["id"] == "n");
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"], "no signing CA is configured");
    assert!(station.snapshot().certificate_request_pending);
    let _ = station.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_script_signs_the_certificate_again() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_ca(dir.path());
    let script = dir.path().join("sign.toml");
    std::fs::write(
        &script,
        r#"
name = "sign"
[[steps]]
action = "wait_call"
call = "SignCertificate"
timeout_ms = 20000
[[steps]]
action = "sign_certificate"
station = "CP-SCRIPT"
valid_days = 10
expect_error = false
[[steps]]
action = "history"
station = "CP-SCRIPT"
expect_action = "CertificateSigned"
"#,
    )
    .unwrap();
    let mut csms = Csms::start(&[
        "--script",
        script.to_str().unwrap(),
        "--signing-ca-cert",
        &cert,
        "--signing-ca-key",
        &key,
    ]);
    let addr = csms.addr.clone();
    let station = station(&addr, "CP-SCRIPT").await;
    station
        .send(StationCommand::RequestCertificate)
        .await
        .unwrap();
    let report = csms.wait(|v| v["type"] == "report");
    assert_eq!(report["passed"], true, "{report}");
    let (code, _) = csms.finish();
    assert_eq!(code, 0);
    let _ = station.shutdown().await;
}

#[test]
fn signing_flags_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_ca(dir.path());
    let run = |args: &[&str]| {
        let output = command(args).stdin(Stdio::null()).output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    // One without the other is a usage error.
    let (code, _, stderr) = run(&["--signing-ca-cert", &cert, "--check-config"]);
    assert_eq!(code, 2, "{stderr}");
    let (code, _, stderr) = run(&["--signing-ca-key", &key, "--check-config"]);
    assert_eq!(code, 2, "{stderr}");
    // A key that does not belong to the certificate.
    let other = tempfile::tempdir().unwrap();
    let (_, other_key) = write_ca(other.path());
    let (code, _, stderr) = run(&[
        "--signing-ca-cert",
        &cert,
        "--signing-ca-key",
        &other_key,
        "--check-config",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("does not belong"), "{stderr}");
    assert!(!stderr.contains("PRIVATE KEY"), "{stderr}");
    // A valid pair passes; a key file others can read is warned about.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&key, mode).unwrap();
    }
    let (code, _, stderr) = run(&[
        "--signing-ca-cert",
        &cert,
        "--signing-ca-key",
        &key,
        "--check-config",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stderr.contains("readable by group or others"),
        cfg!(unix),
        "{stderr}"
    );
    // The configuration file names both, and --print-config shows them.
    let config = dir.path().join("csms.toml");
    std::fs::write(
        &config,
        "[security]\nsigning_ca_cert = \"ca.pem\"\nsigning_ca_key = \"ca.key\"\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["--config", config.to_str().unwrap(), "--print-config"]);
    assert_eq!(code, 0, "{stderr}");
    let printed: Value = serde_json::from_str(&stdout).unwrap();
    let text = printed.to_string();
    assert!(text.contains("ca.pem") && text.contains("ca.key"), "{text}");
    assert!(!text.contains("PRIVATE KEY"));
}
