use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use kirby_ocpp_testkit::{CsmsOptions, Fault, MockCsms, Reply, SubprotocolPolicy};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{ChildGuard, output};

const DEADLINE: Duration = Duration::from_secs(15);
const STATION: &str = "/v1/stations/CP-1";
const STEPS: &str = "/v1/stations/CP-1/steps";
const LOG: &str = "/v1/stations/CP-1/log";
const BOOT: &str = "BootNotification";
const TIME: &str = "2026-01-01T12:00:00Z";

pub(crate) fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-ocpp"));
    for key in [
        "KIRBY_OCPP_CONFIG",
        "KIRBY_OCPP_PROFILE",
        "OCPP_API_LISTEN",
        "OCPP_WEB",
        "OCPP_API_TOKEN",
        "OCPP_API_TOKEN_FILE",
        "OCPP_API_TLS_CERT",
        "OCPP_API_TLS_KEY",
        "OCPP_API_TLS_CLIENT_CA",
    ] {
        command.env_remove(key);
    }
    command.args(["--no-persist", "--no-tui"]);
    command
}

pub(crate) async fn mock(protocol: &str) -> MockCsms {
    MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require(protocol.to_owned()),
        heartbeat_interval: 3600,
        ..CsmsOptions::default()
    })
    .await
    .unwrap()
}

pub(crate) async fn start(csms: &MockCsms, args: &[&str]) -> (ChildGuard, SocketAddr) {
    let scheme = if args.contains(&"--api-tls-cert") {
        "https"
    } else {
        "http"
    };
    let mut child = ChildGuard::spawn(
        command()
            .args([
                "--url",
                csms.url(),
                "--id",
                "CP-1",
                "--api-listen",
                "127.0.0.1:0",
                "--json",
            ])
            .args(args)
            .stdout(Stdio::piped()),
    );
    let stdout = child.take_stdout();
    let (ready, listening) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut ready = Some(ready);
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if ready.is_some() {
                let event: Value = serde_json::from_str(&line).unwrap();
                if event["type"] == "api_listening" {
                    assert_keys(&event, &["type", "url"]);
                    let (actual_scheme, addr) =
                        event["url"].as_str().unwrap().split_once("://").unwrap();
                    assert_eq!(scheme, actual_scheme);
                    let addr = addr.parse().unwrap();
                    let _ = ready.take().unwrap().send(addr);
                }
            }
        }
    });
    let address = timeout(DEADLINE, listening)
        .await
        .expect("API listening deadline")
        .unwrap();
    csms.wait_for_call("StatusNotification", DEADLINE)
        .await
        .unwrap();
    (child, address)
}

async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<String>,
) -> Response<Incoming> {
    timeout(DEADLINE, async {
        let stream = TcpStream::connect(addr).await.unwrap();
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", addr.to_string());
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        let body = body.map_or_else(Body::empty, Body::from);
        request_on(stream, request.body(body).unwrap())
            .await
            .unwrap()
    })
    .await
    .expect("HTTP response deadline")
}

async fn request_on(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    request: Request<Body>,
) -> Result<Response<Incoming>, hyper::Error> {
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    sender.send_request(request).await
}

async fn json_response(response: Response<Incoming>, status: u16) -> Value {
    assert_eq!(response.headers()["content-type"], "application/json");
    let actual = response.status();
    let bytes = timeout(DEADLINE, response.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(actual, status, "{value}");
    value
}

async fn get(addr: SocketAddr, path: &str, status: u16) -> Value {
    json_response(request(addr, "GET", path, &[], None).await, status).await
}

/// Reads `path` until `ready` accepts the answer, failing at the deadline.
async fn settled(addr: SocketAddr, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
    timeout(DEADLINE, async {
        loop {
            let value = get(addr, path, 200).await;
            if ready(&value) {
                break value;
            }
        }
    })
    .await
    .expect("snapshot deadline")
}

async fn step(addr: SocketAddr, path: &str, body: Value, status: u16) -> Value {
    json_response(
        request(addr, "POST", path, &[], Some(body.to_string())).await,
        status,
    )
    .await
}

fn assert_keys(value: &Value, keys: &[&str]) {
    let mut actual: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    actual.sort_unstable();
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    assert_eq!(actual, keys);
}

#[tokio::test]
async fn station_shapes_and_steps_keep_the_live_connection_and_transaction() {
    let csms = mock("ocpp1.6").await;
    csms.respond("Authorize", |_| {
        Reply::Result(json!({"idTagInfo":{"status":"Invalid"}}))
    });
    let (_child, addr) = start(&csms, &[]).await;
    let health = get(addr, "/v1/health", 200).await;
    assert_keys(&health, &["ok", "api_version", "version", "stations"]);
    assert_eq!(health["stations"], 1);
    // The snapshot follows the CSMS answer a moment behind: wait for the registration.
    let list = settled(addr, "/v1/stations", |list| {
        list["stations"][0]["registration"] == "Accepted"
    })
    .await;
    let summary = &list["stations"][0];
    let keys = [
        "id",
        "protocol",
        "connected",
        "registration",
        "url",
        "evse_count",
        "active_transactions",
    ];
    assert_keys(summary, &keys);
    assert_eq!(summary["id"], "CP-1");
    assert_eq!(summary["registration"], "Accepted");
    assert_eq!(summary["protocol"], "ocpp1.6");
    let detail = get(addr, STATION, 200).await;
    assert_keys(&detail, &[keys.as_slice(), &["state"]].concat());
    assert_eq!(detail["state"]["connectors"][0]["ev_connected"], false);

    let result = step(addr, STEPS, json!({"action":"plug","connector":1}), 200).await;
    assert_keys(&result, &["ok", "step", "command", "answer"]);
    assert_eq!(result["ok"], true);
    assert_eq!(result["command"], "started");
    assert_eq!(result["step"]["status"], "passed");
    let result = step(
        addr,
        STEPS,
        json!({"action":"start_tx","connector":1,"id_tag":"VALID"}),
        200,
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    let before = settled(addr, STATION, |station| station["active_transactions"] == 1).await;
    assert_eq!(before["connected"], true);
    assert_eq!(before["active_transactions"], 1);
    let rejected = step(
        addr,
        STEPS,
        json!({"action":"authorize","id_tag":"INVALID"}),
        200,
    )
    .await;
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["step"]["status"], "failed");
    assert_eq!(
        rejected["step"]["reason"],
        "authorize: expected status Accepted, got Invalid"
    );
    let after = get(addr, STATION, 200).await;
    assert_eq!(after["connected"], true);
    assert_eq!(after["active_transactions"], 1);
    assert_eq!(
        after["state"]["connectors"][0]["transaction"],
        before["state"]["connectors"][0]["transaction"]
    );
    assert_eq!(csms.connections(), 1);
    assert_eq!(
        csms.received()
            .iter()
            .filter(|call| call.action == BOOT)
            .count(),
        1
    );

    let log = get(addr, &format!("{LOG}?limit=1"), 200).await;
    assert_keys(
        &log,
        &["station", "entries", "next_cursor", "gap", "latest"],
    );
    assert_eq!(log["station"], "CP-1");
    assert_eq!(log["gap"], false);
    assert_keys(&log["entries"][0], &["id", "event", "data"]);
    assert_eq!(log["next_cursor"], log["entries"][0]["id"]);
    // `latest` is the station's newest entry, beyond the page of one.
    let latest = |log: &Value| log["latest"].as_str().unwrap().parse::<u64>().unwrap();
    assert!(latest(&log) > log["next_cursor"].as_str().unwrap().parse().unwrap());
    let full = get(addr, &format!("{LOG}?limit=1000"), 200).await;
    let entries = full["entries"].as_array().unwrap();
    assert!(entries.len() > 1 && entries.len() < 1000, "{full}");
    assert_eq!(full["next_cursor"], full["latest"]);
    assert!(latest(&full) >= latest(&log));
    let next = get(
        addr,
        &format!(
            "{LOG}?limit=1&since={}",
            log["next_cursor"].as_str().unwrap()
        ),
        200,
    )
    .await;
    assert_ne!(next["next_cursor"], log["next_cursor"]);
    assert_eq!(get(addr, &format!("{LOG}?since=0"), 200).await["gap"], true);
}

#[tokio::test]
async fn payment_steps_run_on_a_2_1_station_only() {
    let csms = mock("ocpp2.1").await;
    let (_child, addr) = start(&csms, &["--protocol", "ocpp2.1"]).await;
    for body in [
        json!({"action": "set_variable", "component": "WebPaymentsCtrlr", "variable": "Enabled", "value": "true"}),
        json!({"action": "set_variable", "component": "WebPaymentsCtrlr", "variable": "URLTemplate",
               "value": "https://pay.example.com/{chargingstationid}/{evse}/{totp}/{version}"}),
        json!({"action": "web_payment_url", "evse": 1, "max_time_s": 600}),
        json!({"action": "validate_vat_number", "vat_number": "NL123456789B01"}),
    ] {
        let result = step(addr, STEPS, body.clone(), 200).await;
        assert_eq!(result["ok"], true, "{body}: {result}");
        if body["action"] == "web_payment_url" {
            // The step's answer carries the URL, as `capture` reads it.
            let url = result["answer"]["url"].as_str().unwrap_or_default();
            assert!(
                url.starts_with("https://pay.example.com/CP-1/1/"),
                "{result}"
            );
        }
    }
    let detail = settled(addr, STATION, |station| {
        station["state"]["payment"]["web_payments"][0]["url"].is_string()
    })
    .await;
    let url = detail["state"]["payment"]["web_payments"][0]["url"]
        .as_str()
        .unwrap();
    assert!(url.starts_with("https://pay.example.com/CP-1/1/"), "{url}");
    assert!(url.ends_with("/v1?maxtime=600"), "{url}");
    // A 2.0.1 station does not know the steps.
    let csms = mock("ocpp2.0.1").await;
    let (_child, addr) = start(&csms, &["--protocol", "ocpp2.0.1"]).await;
    let refused = step(
        addr,
        STEPS,
        json!({"action": "web_payment_url", "evse": 1}),
        400,
    )
    .await;
    assert!(
        refused.to_string().contains("not available for OCPP 2.0.1"),
        "{refused}"
    );
}

#[tokio::test]
async fn battery_swap_steps_run_on_a_2_1_station_only() {
    let csms = mock("ocpp2.1").await;
    let (_child, addr) = start(&csms, &["--protocol", "ocpp2.1", "--connectors", "2"]).await;
    let enable = json!({"action": "set_variable", "component": "BatterySwapCtrlr",
                        "variable": "Enabled", "value": "true"});
    let result = step(addr, STEPS, enable, 200).await;
    assert_eq!(result["ok"], true, "{result}");
    let result = step(
        addr,
        STEPS,
        json!({"action": "battery_in", "evse": 1, "serial": "FULL-1", "soc": 95}),
        200,
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    let result = step(
        addr,
        STEPS,
        json!({"action": "battery_swap", "id_token": "DRIVER-1",
               "batteries": [{"serial": "EMPTY-1", "soc": 10}]}),
        200,
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert!(result["answer"]["request_id"].is_number(), "{result}");
    let detail = settled(addr, STATION, |station| {
        station["state"]["battery_swap"]["batteries"][0]["serial"] == "EMPTY-1"
    })
    .await;
    assert_eq!(detail["state"]["battery_swap"]["batteries"][0]["evse"], 2);
    // A 2.0.1 station does not know the steps.
    let csms = mock("ocpp2.0.1").await;
    let (_child, addr) = start(&csms, &["--protocol", "ocpp2.0.1"]).await;
    let refused = step(
        addr,
        STEPS,
        json!({"action": "battery_out", "evse": 1}),
        400,
    )
    .await;
    assert!(
        refused.to_string().contains("not available for OCPP 2.0.1"),
        "{refused}"
    );
}

#[tokio::test]
async fn step_catalog_shape_and_errors() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    for (protocol, count, unit) in [
        ("ocpp1.6", 23, "connector"),
        ("ocpp2.0.1", 36, "evse"),
        ("ocpp2.1", 49, "evse"),
    ] {
        let catalog = get(addr, &format!("/v1/steps?protocol={protocol}"), 200).await;
        assert_keys(&catalog, &["protocol", "steps"]);
        assert_eq!(catalog["protocol"], protocol);
        let steps = catalog["steps"].as_array().unwrap();
        assert_eq!(steps.len(), count);
        for name in ["set_transaction_limit", "power_off", "power_on"] {
            assert_eq!(
                steps.iter().any(|step| step["name"] == name),
                protocol == "ocpp2.1"
            );
        }
        for name in [
            "ev_ready",
            "plug_loose",
            "unplug_station",
            "present_master_pass",
            "select_master_pass",
        ] {
            assert_eq!(
                steps.iter().any(|step| step["name"] == name),
                protocol != "ocpp1.6"
            );
        }
        for step in steps {
            assert_keys(
                step,
                &["name", "title", "summary", "group", "fields", "template"],
            );
            assert_eq!(step["template"]["action"], step["name"]);
            for field in step["fields"].as_array().unwrap() {
                assert_keys(
                    field,
                    &[
                        "name", "label", "type", "choices", "default", "required", "hint",
                    ],
                );
            }
        }
        let plug = steps.iter().find(|step| step["name"] == "plug").unwrap();
        assert_eq!(plug["fields"][0]["name"], unit);
        assert!(!steps.iter().any(|step| step["name"] == "expect_call"));
    }
    // The 1.6 station runs the 1.6 template as it is.
    let catalog = get(addr, "/v1/steps?protocol=ocpp1.6", 200).await;
    let plug = catalog["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["name"] == "plug")
        .unwrap();
    let result = step(addr, STEPS, plug["template"].clone(), 200).await;
    assert_eq!(result["ok"], true, "{result}");
    for query in [
        "",
        "?protocol=ocpp1.5",
        "?protocol=ocpp1.6&protocol=ocpp1.6",
        "?protocol=ocpp1.6&x=1",
    ] {
        let rejected = get(addr, &format!("/v1/steps{query}"), 400).await;
        assert_eq!(rejected["error"]["code"], "bad_request", "{query}");
    }
}

#[tokio::test]
async fn step_errors_unknown_station_and_shared_http_responses() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    for (body, code) in [
        ("not json", "bad_request"),
        ("[]", "bad_request"),
        (r#"{"action":"plug","connector":0}"#, "bad_request"),
        (r#"{"action":"plug","connector":null}"#, "bad_request"),
        (r#"{"action":"expect_call"}"#, "unsupported_step"),
        (r#"{"action":"authorize","id_tag":"${tag}"}"#, "bad_request"),
    ] {
        let response = request(addr, "POST", STEPS, &[], Some(body.to_owned())).await;
        assert_eq!(
            json_response(response, 400).await["error"]["code"],
            code,
            "{body}"
        );
    }
    for query in [
        "timeout_ms=0",
        "timeout_ms=86400001",
        "timeout_ms=abc",
        "unknown=1",
    ] {
        let rejected = step(
            addr,
            &format!("{STEPS}?{query}"),
            json!({"action":"heartbeat"}),
            400,
        )
        .await;
        assert_eq!(rejected["error"]["code"], "bad_request");
    }
    for query in [
        "limit=0",
        "limit=1001",
        "since=%2B1",
        "since=18446744073709551616",
    ] {
        let rejected = get(addr, &format!("{LOG}?{query}"), 400).await;
        assert_eq!(rejected["error"]["code"], "bad_request");
    }
    let unknown = get(addr, "/v1/stations/missing%1B", 404).await;
    assert_eq!(unknown["error"]["code"], "unknown_station");
    assert!(
        !unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains('\x1b')
    );
    assert_eq!(
        get(addr, "/v1/missing", 404).await["error"]["code"],
        "not_found"
    );
    let response = request(addr, "OPTIONS", STATION, &[], None).await;
    assert_eq!(response.status(), 204);
    assert_eq!(response.headers()["allow"], "GET, HEAD, OPTIONS");
    assert_eq!(response.headers()["connection"], "close");
    let response = request(addr, "DELETE", STATION, &[], None).await;
    assert_eq!(response.headers()["allow"], "GET, HEAD, OPTIONS");
    assert_eq!(
        json_response(response, 405).await["error"]["code"],
        "method_not_allowed"
    );
}

#[tokio::test]
async fn one_step_at_a_time_and_deadline_is_a_failed_report() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &["--call-timeout-ms", "15000"]).await;
    csms.inject(Fault::silence("Heartbeat"));
    let mark = csms.mark();
    let first = tokio::spawn(step(addr, STEPS, json!({"action":"heartbeat"}), 200));
    csms.wait_for_call_after(mark, "Heartbeat", |_| true, DEADLINE)
        .await
        .unwrap();
    let busy = step(addr, STEPS, json!({"action":"heartbeat"}), 409).await;
    assert_eq!(
        busy["error"],
        json!({"code":"station_busy","message":"a step is already running on CP-1"})
    );
    csms.send_delayed_result(
        mark,
        "Heartbeat",
        json!({"currentTime":TIME}),
        Duration::ZERO,
        DEADLINE,
    )
    .await
    .unwrap();
    assert_eq!(timeout(DEADLINE, first).await.unwrap().unwrap()["ok"], true);

    let expired = step(
        addr,
        &format!("{STEPS}?timeout_ms=1"),
        json!({"action":"sleep","ms":60000}),
        200,
    )
    .await;
    assert_eq!(expired["ok"], false);
    assert_eq!(expired["step"]["status"], "failed");
    assert_eq!(expired["step"]["reason"], "step timed out after 1 ms");
    assert_keys(&expired, &["ok", "step", "command", "answer"]);
    assert_eq!(expired["command"], Value::Null, "a sleep sends no command");
}

#[tokio::test]
async fn step_reports_always_include_failure_evidence_fields() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let plug = json!({"action":"plug","connector":1});
    for (body, status, evidence) in [
        (plug.clone(), "passed", [false, false, false, false]),
        (plug, "failed", [true, true, false, false]),
        (
            json!({"action":"authorize","id_tag":"TAG1","expect":{"status":"Blocked"}}),
            "failed",
            [true, true, true, true],
        ),
    ] {
        let result = step(addr, STEPS, body, 200).await;
        assert_keys(&result, &["ok", "step", "command", "answer"]);
        // `plug` has no answer, and a failed step shows none.
        assert_eq!(result["answer"], Value::Null, "{result}");
        // The station ran each command, whether the step passed or not.
        assert_eq!(result["command"], "started", "{result}");
        let Some(report) = result.get("step") else {
            panic!("missing step in {result}");
        };
        assert_keys(
            report,
            &[
                "index",
                "name",
                "label",
                "action",
                "status",
                "duration_ms",
                "reason",
                "params",
                "expected",
                "actual",
            ],
        );
        assert_eq!(report.get("status").and_then(Value::as_str), Some(status));
        assert_eq!(
            result.get("ok").and_then(Value::as_bool),
            Some(status == "passed")
        );
        for (key, available) in ["reason", "params", "expected", "actual"]
            .into_iter()
            .zip(evidence)
        {
            assert_eq!(
                report.get(key).map(Value::is_null),
                Some(!available),
                "{key}: {report}"
            );
        }
    }
}

#[tokio::test]
async fn bearer_auth_and_browser_restrictions() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &["--api-token", "test-token"]).await;
    let wrong = request(
        addr,
        "GET",
        "/v1/health",
        &[("Authorization", "Bearer wrong")],
        None,
    )
    .await;
    assert_eq!(wrong.headers()["www-authenticate"], "Bearer");
    assert_eq!(
        json_response(wrong, 401).await["error"]["code"],
        "unauthorized"
    );
    let right = request(
        addr,
        "GET",
        "/v1/health",
        &[("Authorization", "Bearer test-token")],
        None,
    )
    .await;
    assert_eq!(json_response(right, 200).await["ok"], true);

    let second_csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&second_csms, &[]).await;
    assert_eq!(get(addr, "/v1/health", 200).await["ok"], true);
    let cross_site = request(
        addr,
        "GET",
        "/v1/health",
        &[("Origin", "https://example.test")],
        None,
    )
    .await;
    assert_eq!(
        json_response(cross_site, 403).await["error"]["code"],
        "forbidden"
    );
}

#[tokio::test]
async fn api_tls_requires_a_trusted_client_certificate() {
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose, IsCa,
        KeyPair,
    };
    use tokio_rustls::TlsConnector;
    use tokio_rustls::rustls::crypto::ring::default_provider;
    use tokio_rustls::rustls::pki_types::{PrivatePkcs8KeyDer, ServerName};
    use tokio_rustls::rustls::{ClientConfig, RootCertStore};

    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
    let server_key = KeyPair::generate().unwrap();
    let server_cert = CertificateParams::new(vec!["localhost".to_owned()])
        .unwrap()
        .signed_by(&server_key, &ca)
        .unwrap();
    let client_key = KeyPair::generate().unwrap();
    let mut client_params = CertificateParams::default();
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let client_cert = client_params.signed_by(&client_key, &ca).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let write = |file, pem| {
        let path = dir.path().join(file);
        std::fs::write(&path, pem).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let cert = write("cert.pem", server_cert.pem());
    let key = write("key.pem", server_key.serialize_pem());
    let ca_file = write("ca.pem", ca.pem());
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

    let mut roots = RootCertStore::empty();
    roots.add(ca.der().clone()).unwrap();
    let builder = || {
        ClientConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots.clone())
    };
    let health = |config| async move {
        let socket = TcpStream::connect(addr).await.unwrap();
        let domain = ServerName::try_from("localhost").unwrap();
        let stream = TlsConnector::from(Arc::new(config))
            .connect(domain, socket)
            .await
            .ok()?;
        let request = Request::builder()
            .uri("/v1/health")
            .header("Host", addr.to_string())
            .body(Body::empty())
            .unwrap();
        request_on(stream, request).await.ok()
    };
    let anonymous = timeout(DEADLINE, health(builder().with_no_client_auth()))
        .await
        .unwrap();
    assert!(anonymous.is_none());
    let key = PrivatePkcs8KeyDer::from(client_key.serialize_der()).into();
    let valid = builder()
        .with_client_auth_cert(vec![client_cert.der().clone()], key)
        .unwrap();
    let authorized = timeout(DEADLINE, health(valid)).await.unwrap().unwrap();
    assert_eq!(json_response(authorized, 200).await["ok"], true);
}

#[tokio::test]
async fn fleet_order_and_v2_steps() {
    let csms = mock("ocpp2.0.1").await;
    let (_child, addr) = start(
        &csms,
        &[
            "--count",
            "2",
            "--id-template",
            "CP-{n}",
            "--protocol",
            "ocpp2.0.1",
        ],
    )
    .await;
    csms.wait_for_call_count_after(0, "StatusNotification", 2, |_| true, DEADLINE)
        .await
        .unwrap();
    let list = get(addr, "/v1/stations", 200).await;
    let stations = list["stations"].as_array().unwrap();
    assert_eq!(
        stations
            .iter()
            .map(|station| station["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["CP-1", "CP-2"]
    );
    assert!(
        stations
            .iter()
            .all(|station| station["protocol"] == "ocpp2.0.1")
    );
    let result = step(addr, STEPS, json!({"action":"plug","evse":1}), 200).await;
    assert_eq!(result["ok"], true, "{result}");
    // The station publishes its snapshot right after it answered the command.
    settled(addr, STATION, |station| {
        station["state"]["evses"][0]["connectors"][0]["ev_connected"] == true
    })
    .await;
    let other = get(addr, "/v1/stations/CP-2/log", 200).await;
    let entries = other["entries"].as_array().unwrap();
    assert_eq!(other["entries"][0]["data"]["station"], "CP-2");
    assert!(
        entries
            .iter()
            .all(|entry| entry["data"]["station"] == "CP-2")
    );
}

struct Events {
    body: Incoming,
    pending: Vec<u8>,
}

impl Events {
    async fn open(addr: SocketAddr, headers: &[(&str, &str)], path: &str) -> Self {
        let response = request(addr, "GET", path, headers, None).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        Self {
            body: response.into_body(),
            pending: Vec::new(),
        }
    }

    async fn next(&mut self) -> Value {
        timeout(DEADLINE, async {
            loop {
                if let Some(end) = self.pending.windows(2).position(|bytes| bytes == b"\n\n") {
                    let message: Vec<_> = self.pending.drain(..end + 2).collect();
                    let text = std::str::from_utf8(&message).unwrap();
                    let field = |prefix| text.lines().find_map(|line| line.strip_prefix(prefix));
                    if let Some(data) = field("data: ") {
                        return json!({
                            "id":field("id: ").unwrap(),
                            "event":field("event: ").unwrap(),
                            "data":serde_json::from_str::<Value>(data).unwrap(),
                        });
                    }
                } else {
                    let frame = self.body.frame().await.unwrap().unwrap();
                    self.pending.extend_from_slice(&frame.into_data().unwrap());
                }
            }
        })
        .await
        .expect("SSE event deadline")
    }
}

#[tokio::test]
async fn reply_step_stays_armed_until_the_csms_call_arrives() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let armed = step(
        addr,
        STEPS,
        json!({"action":"reply","call":"GetConfiguration","error":{"code":"NotSupported","description":"scripted"}}),
        200,
    )
    .await;
    assert_eq!(armed["ok"], true, "{armed}");
    let scripted = csms
        .send_call("GetConfiguration", json!({}))
        .await
        .unwrap()
        .to_json_string();
    assert!(
        scripted.starts_with("[4,") && scripted.contains("NotSupported"),
        "{scripted}"
    );
    let normal = csms
        .send_call("GetConfiguration", json!({}))
        .await
        .unwrap()
        .to_json_string();
    assert!(normal.starts_with("[3,"), "{normal}");

    let refused = step(
        addr,
        STEPS,
        json!({"action":"reply","call":"Reset","result":{"status":"Rejected"},"must_fire":true}),
        400,
    )
    .await;
    assert_eq!(
        refused["error"],
        json!({"code":"bad_request","message":"`must_fire` needs a scenario; run it with `kirby-ocpp run`"})
    );
}

/// A Heartbeat that the CSMS triggers and leaves unanswered, so it stays on the wire. Returns
/// the CSMS marks taken before and after it; CALLs queued before the Heartbeat (the boot burst)
/// went out before it.
async fn held_heartbeat(csms: &MockCsms) -> (usize, usize) {
    csms.inject(Fault::silence("Heartbeat").times(1));
    let mark = csms.mark();
    let trigger = csms
        .send_call("TriggerMessage", json!({"requestedMessage":"Heartbeat"}))
        .await
        .unwrap()
        .to_json_string();
    assert!(trigger.contains("Accepted"), "{trigger}");
    csms.wait_for_call_after(mark, "Heartbeat", |_| true, DEADLINE)
        .await
        .unwrap();
    (mark, csms.mark())
}

async fn release_heartbeat(csms: &MockCsms, mark: usize) {
    csms.send_delayed_result(
        mark,
        "Heartbeat",
        json!({"currentTime":TIME}),
        Duration::ZERO,
        DEADLINE,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_timed_out_step_withdraws_a_command_that_was_not_sent() {
    for (protocol, start_tx, sent_by_start) in [
        (
            "ocpp1.6",
            json!({"action":"start_tx","connector":1,"id_tag":"VALID"}),
            ["StartTransaction", "Authorize", "StatusNotification"],
        ),
        (
            "ocpp2.0.1",
            json!({"action":"start_tx","evse":1,"id_token":"VALID"}),
            ["TransactionEvent", "Authorize", "StatusNotification"],
        ),
    ] {
        let csms = mock(protocol).await;
        let mut args = vec!["--call-timeout-ms", "15000"];
        if protocol != "ocpp1.6" {
            args.extend(["--protocol", protocol]);
        }
        let (_child, addr) = start(&csms, &args).await;
        let (mark, check_from) = held_heartbeat(&csms).await;

        // The Heartbeat stays unanswered far longer (`--call-timeout-ms`); the deadline only has
        // to leave the step time to queue its command.
        let withdrawn = step(addr, &format!("{STEPS}?timeout_ms=1000"), start_tx, 200).await;
        assert_keys(&withdrawn, &["ok", "step", "command", "answer"]);
        assert_eq!(withdrawn["ok"], false, "{withdrawn}");
        assert_eq!(withdrawn["command"], "withdrawn", "{withdrawn}");
        assert_eq!(
            withdrawn["step"]["reason"],
            "step timed out after 1000 ms; the command was withdrawn before it was sent"
        );

        release_heartbeat(&csms, mark).await;
        let next = step(addr, STEPS, json!({"action":"heartbeat"}), 200).await;
        assert_eq!(next["ok"], true, "{protocol}: {next}");
        let sent: Vec<String> = csms
            .calls_since(check_from)
            .into_iter()
            .map(|call| call.action)
            .collect();
        for action in sent_by_start {
            assert!(
                !sent.iter().any(|call| call == action),
                "{protocol}: {action} went out: {sent:?}"
            );
        }
        assert_eq!(get(addr, STATION, 200).await["active_transactions"], 0);
    }
}

/// The status of a step request.
async fn step_status(addr: SocketAddr, body: Value) -> u16 {
    request(addr, "POST", STEPS, &[], Some(body.to_string()))
        .await
        .status()
        .as_u16()
}

#[tokio::test]
async fn a_client_that_disconnects_withdraws_a_command_that_was_not_sent() {
    use tokio::io::AsyncWriteExt;

    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &["--call-timeout-ms", "15000"]).await;
    let (mark, check_from) = held_heartbeat(&csms).await;

    let body = json!({"action":"start_tx","connector":1,"id_tag":"VALID"}).to_string();
    let post = || async {
        let mut client = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST {STEPS}?timeout_ms=60000 HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(head.as_bytes()).await.unwrap();
        client.write_all(body.as_bytes()).await.unwrap();
        client.flush().await.unwrap();
        client
    };
    let probe = json!({"action":"sleep","ms":1});
    let client = timeout(DEADLINE, async {
        let mut client = post().await;
        loop {
            if step_status(addr, probe.clone()).await == 409 {
                break client;
            }
            // A probe that got the station first turned the request away: send it again.
            let mut answer = [0_u8; 64];
            match client.try_read(&mut answer) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                _ => client = post().await,
            }
        }
    })
    .await
    .expect("the step runs");

    drop(client);
    timeout(DEADLINE, async {
        while step_status(addr, probe.clone()).await != 200 {}
    })
    .await
    .expect("the step ends with its client");

    release_heartbeat(&csms, mark).await;
    let next = step(addr, STEPS, json!({"action":"heartbeat"}), 200).await;
    assert_eq!(next["ok"], true, "{next}");
    let sent: Vec<String> = csms
        .calls_since(check_from)
        .into_iter()
        .map(|call| call.action)
        .collect();
    assert!(
        !sent
            .iter()
            .any(|call| call == "StartTransaction" || call == "StatusNotification"),
        "{sent:?}"
    );
    assert_eq!(get(addr, STATION, 200).await["active_transactions"], 0);
}

#[tokio::test]
async fn sse_frames_resume_from_last_event_id_without_loss() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let path = "/v1/events?station=CP-1";
    let mut stream = Events::open(addr, &[], path).await;
    assert_eq!(
        step(addr, STEPS, json!({"action":"heartbeat"}), 200).await["ok"],
        true
    );
    let first = timeout(DEADLINE, async {
        loop {
            let event = stream.next().await;
            if event["event"] == "frame" && event["data"]["frame"][2] == "Heartbeat" {
                break event;
            }
        }
    })
    .await
    .unwrap();
    let cursor = first["id"].as_str().unwrap();
    drop(stream);
    assert_eq!(
        step(addr, STEPS, json!({"action":"heartbeat"}), 200).await["ok"],
        true
    );
    let log_path = format!("{LOG}?since={cursor}");
    let log = timeout(DEADLINE, async {
        loop {
            let log = get(addr, &log_path, 200).await;
            if log["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["data"]["frame"][2] == "Heartbeat")
            {
                break log;
            }
        }
    })
    .await
    .unwrap();
    let mut resumed = Events::open(addr, &[("Last-Event-ID", cursor)], path).await;
    for entry in log["entries"].as_array().unwrap() {
        assert_eq!(resumed.next().await, *entry);
    }
}

#[test]
fn non_loopback_requires_a_token_and_busy_address_fails_early() {
    let mut non_loopback = command();
    non_loopback.args([
        "--url",
        "ws://127.0.0.1:1/ocpp",
        "--api-listen",
        "0.0.0.0:0",
    ]);
    let run = output(non_loopback);
    assert_eq!(run.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&run.stderr)
            .contains("is not a loopback address: set --api-token or --api-token-file")
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut busy = command();
    busy.args(["--url", "ws://127.0.0.1:1/ocpp", "--api-listen"])
        .arg(listener.local_addr().unwrap().to_string());
    let run = output(busy);
    assert_eq!(run.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("cannot bind the API listener (--api-listen")
    );
}

#[test]
fn api_flags_are_refused_with_noninteractive_subcommands() {
    for args in [
        &["run", "--scenario", "charge-session"][..],
        &["replay", "session.jsonl"],
        &["suite", "--all-builtins"],
        &["check"],
        &["state", "path"],
    ] {
        for flag in [
            ["--api-listen", "127.0.0.1:0"],
            ["--api-token", "dummy-token"],
        ] {
            // The API flags belong to the station command; after a subcommand clap refuses them.
            let mut cli = command();
            cli.args(flag).args(args);
            let run = output(cli);
            assert_eq!(run.status.code(), Some(2));
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert!(
                stderr.contains(&format!("--api-listen is not available with {}", args[0])),
                "{stderr}"
            );
        }
    }
}

#[test]
fn web_is_refused_with_noninteractive_subcommands() {
    for args in [
        &["run", "--scenario", "charge-session"][..],
        &["replay", "session.jsonl"],
        &["suite", "--all-builtins"],
        &["check"],
        &["state", "path"],
    ] {
        let mut cli = command();
        cli.arg("--web").args(args);
        let run = output(cli);
        assert_eq!(run.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains(&format!("--web is not available with {}", args[0])),
            "{stderr}"
        );
    }
}

#[test]
fn web_alone_listens_on_the_default_address() {
    // Hold the default address: the error names it whether this test or another process does.
    let _held = std::net::TcpListener::bind("127.0.0.1:9200");
    let mut web = command();
    web.args(["--url", "ws://127.0.0.1:1/ocpp", "--web"]);
    let run = output(web);
    assert_eq!(run.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("cannot bind the API listener 127.0.0.1:9200")
            && stderr.contains("(the default of --web); pass --api-listen ADDR"),
        "{stderr}"
    );
}

#[test]
fn web_gives_a_token_and_a_certificate_a_listener_to_belong_to() {
    let mut token = command();
    token.args(["--url", "ws://127.0.0.1:1/ocpp", "--api-token", "token-x"]);
    let run = output(token);
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("need --api-listen or --web"),);
    let mut with_web = command();
    with_web.args([
        "--url",
        "ws://127.0.0.1:1/ocpp",
        "--web",
        "--api-token",
        "token-x",
        "--print-config=toml",
    ]);
    let run = output(with_web);
    assert!(run.status.success());
    let printed = String::from_utf8(run.stdout).unwrap();
    assert!(printed.contains("web = true"), "{printed}");
    assert!(!printed.contains("token-x"));
}

#[test]
fn web_key_of_the_api_table_turns_the_ui_on() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("station.toml");
    std::fs::write(
        &config,
        "[connection]\nurl = \"ws://127.0.0.1:1/ocpp\"\n[api]\nweb = true\n",
    )
    .unwrap();
    let mut cli = command();
    cli.args(["--print-config=toml", "--config"]).arg(&config);
    let run = output(cli);
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let printed = String::from_utf8(run.stdout).unwrap();
    assert!(printed.contains("[api]\nweb = true"), "{printed}");
    assert!(!printed.contains("api_listen"), "{printed}");

    // The environment variable is the same setting.
    let mut cli = command();
    cli.env("OCPP_WEB", "yes")
        .args(["--url", "ws://127.0.0.1:1/ocpp", "--print-config=toml"]);
    let printed = String::from_utf8(output(cli).stdout).unwrap();
    assert!(printed.contains("web = true"), "{printed}");
}

/// Reads the first `count` JSON lines of the child's output, failing after the deadline. The
/// rest of the output is still drained, so the child never writes into a closed pipe.
async fn first_lines(child: &mut ChildGuard, count: usize) -> Vec<Value> {
    let stdout = child.take_stdout();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let _ = send.send(line);
        }
    });
    tokio::task::spawn_blocking(move || {
        (0..count)
            .map(|_| {
                let line = receive
                    .recv_timeout(DEADLINE)
                    .expect("startup line deadline");
                serde_json::from_str(&line).unwrap()
            })
            .collect()
    })
    .await
    .unwrap()
}

async fn stations_from(addr: SocketAddr, origin: &str) -> Response<Incoming> {
    request(addr, "GET", "/v1/stations", &[("Origin", origin)], None).await
}

#[tokio::test]
async fn web_serves_the_start_page_and_accepts_only_its_own_page() {
    let csms = mock("ocpp1.6").await;
    let mut child = ChildGuard::spawn(
        command()
            .args([
                "--url",
                csms.url(),
                "--id",
                "CP-1",
                "--web",
                "--api-listen",
                "127.0.0.1:0",
                "--json",
            ])
            .stdout(Stdio::piped()),
    );
    // The `web UI on` event follows the `api listening` one.
    let lines = first_lines(&mut child, 2).await;
    assert_eq!(lines[0]["type"], "api_listening");
    assert_eq!(lines[1]["type"], "web_ui");
    assert_keys(&lines[1], &["type", "url"]);
    let api_url = lines[0]["url"].as_str().unwrap();
    assert_eq!(lines[1]["url"], format!("{api_url}/"));
    let addr: SocketAddr = api_url.strip_prefix("http://").unwrap().parse().unwrap();

    // `/` is the built page, or the page that says how to build it.
    for path in ["/", "/index.html"] {
        let response = request(addr, "GET", path, &[], None).await;
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(
            response.headers()["content-type"],
            "text/html; charset=utf-8"
        );
        assert!(
            response.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("default-src 'none'")
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&body);
        assert!(
            text.contains("Web UI not built") || text.contains("kirby-ocpp"),
            "{text}"
        );
    }

    // The page's own requests carry its origin; any other origin is a browser of another site.
    let own = format!("http://{addr}");
    assert_eq!(stations_from(addr, &own).await.status(), 200);
    let foreign = stations_from(addr, "http://other.example").await;
    assert_eq!(
        json_response(foreign, 403).await["error"]["code"],
        "forbidden"
    );
}

#[tokio::test]
async fn without_web_there_is_no_page_and_no_origin_is_trusted() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    assert_eq!(
        json_response(request(addr, "GET", "/", &[], None).await, 404).await["error"]["code"],
        "not_found"
    );
    let own = format!("http://{addr}");
    let response = stations_from(addr, &own).await;
    assert_eq!(
        json_response(response, 403).await["error"]["code"],
        "forbidden"
    );
}

#[test]
fn api_profile_resolves_paths_and_never_prints_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("station.toml");
    std::fs::write(
        &config,
        "[connection]\nurl = \"ws://127.0.0.1:1/ocpp\"\n\
         [profile.lab.api]\napi_listen = \"127.0.0.1:0\"\napi_token_file = \"token.txt\"\n\
         api_tls_cert = \"cert.pem\"\napi_tls_key = \"key.pem\"\napi_tls_client_ca = \"ca.pem\"\n",
    )
    .unwrap();
    let print = |inline: bool| {
        let mut cli = command();
        cli.args(["--print-config=toml", "--profile", "lab", "--config"])
            .arg(&config);
        if inline {
            cli.env("OCPP_API_TOKEN", "test-token-sentinel");
        }
        let run = output(cli);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        String::from_utf8(run.stdout).unwrap()
    };
    let effective = print(false);
    assert!(effective.contains("[api]"));
    assert!(effective.contains("api_listen = \"127.0.0.1:0\""));
    for (key, file) in [
        ("api_token_file", "token.txt"),
        ("api_tls_cert", "cert.pem"),
        ("api_tls_key", "key.pem"),
        ("api_tls_client_ca", "ca.pem"),
    ] {
        let path = dir.path().join(file);
        let path = path.to_str().unwrap().replace('\\', "\\\\");
        assert!(
            effective.contains(&format!("{key} = \"{path}\"")),
            "{effective}"
        );
    }
    let effective = print(true);
    assert!(!effective.contains("api_token"));
    assert!(!effective.contains("test-token-sentinel"));

    std::fs::write(&config, "[api]\napi_token = \"test-token-sentinel\"\n").unwrap();
    let mut cli = command();
    cli.arg("--config").arg(&config);
    let run = output(cli);
    assert_eq!(run.status.code(), Some(2));
    let stderr = String::from_utf8(run.stderr).unwrap();
    assert!(stderr.contains("api_token_file"), "{stderr}");
    assert!(!stderr.contains("test-token-sentinel"));
}
