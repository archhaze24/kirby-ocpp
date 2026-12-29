//! OCPP 2.0.1 through the real `kirby-csms` binary: a raw 2.0.1 station client talks to the
//! listener, the checks read the stdin answers, the JSON lines and the HTTP API.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use kirby_ocpp_core::recording::{Entry, Recording};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const WAIT: Duration = Duration::from_secs(30);

/// The policy of every test here, so none depends on the default.
const POLICY: &str = "require:ocpp1.6,ocpp2.0.1,ocpp2.1";

const ENV_VARS: &[&str] = &[
    "KIRBY_CSMS_LISTEN",
    "KIRBY_CSMS_SUBPROTOCOL",
    "KIRBY_CSMS_TRANSACTION_IDS",
    "KIRBY_CSMS_HISTORY_CAP",
    "KIRBY_CSMS_VALIDATE_INBOUND",
    "KIRBY_CSMS_CALL_TIMEOUT",
    "KIRBY_CSMS_JSON",
    "KIRBY_CSMS_STDIN",
    "KIRBY_CSMS_SCRIPT",
    "KIRBY_CSMS_NO_TUI",
    "KIRBY_CSMS_SECURITY_PROFILE",
    "KIRBY_CSMS_API_LISTEN",
    "KIRBY_CSMS_API_TOKEN",
];

/// A running `kirby-csms` with the station listener, the API and stdin commands.
struct Csms {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<String>,
    station_addr: String,
    api_addr: String,
}

impl Csms {
    /// Starts the server with the API and waits for both `listening` lines.
    fn start() -> Self {
        let mut csms = Self::spawn(&["--api-listen", "127.0.0.1:0"]);
        csms.station_addr = csms.addr_of("listening");
        csms.api_addr = csms.addr_of("api_listening");
        csms
    }

    /// The `addr` of the next line of type `kind`.
    fn addr_of(&mut self, kind: &str) -> String {
        let line = self.wait(|v| v["type"] == kind);
        line["addr"].as_str().unwrap().to_owned()
    }

    fn spawn(extra: &[&str]) -> Self {
        Self::spawn_with_format(extra, true)
    }

    fn spawn_with_format(extra: &[&str], json: bool) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
        for var in ENV_VARS {
            command.env_remove(var);
        }
        command.args(["--listen", "127.0.0.1:0", "--subprotocol", POLICY]);
        if json {
            command.arg("--json");
        }
        command.args(extra);
        let mut child = command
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
        Self {
            child,
            stdin,
            lines,
            seen: Vec::new(),
            station_addr: String::new(),
            api_addr: String::new(),
        }
    }

    /// Starts a replay run (no API) and waits for the `listening` line.
    fn start_replay(path: &str) -> Self {
        let mut csms = Self::spawn(&["--replay", path, "--timeout", "30"]);
        csms.station_addr = csms.addr_of("listening");
        csms
    }

    /// The next JSON line (from here on) that satisfies `pred`.
    fn wait(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        self.wait_match(|line| serde_json::from_str::<Value>(line).ok().filter(&pred))
    }

    fn wait_match<T>(&mut self, parse: impl Fn(&str) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "no matching line; output: {:#?}",
                self.seen
            );
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let result = parse(&line);
                    self.seen.push(line);
                    if let Some(value) = result {
                        return value;
                    }
                }
                Err(error) => panic!("no matching line ({error:?}); output: {:#?}", self.seen),
            }
        }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// Waits until a `connected` line was printed for every station in `ids`, including lines
    /// read by earlier waits. A client handshake can finish before the server registers it.
    fn wait_connected(&mut self, ids: &[&str]) {
        let connected = |line: &str, id: &str| {
            serde_json::from_str::<Value>(line)
                .is_ok_and(|v| v["type"] == "connected" && v["station"] == id)
        };
        let mut missing: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| !self.seen.iter().any(|line| connected(line, id)))
            .collect();
        while !missing.is_empty() {
            let line = self.wait(|v| v["type"] == "connected");
            missing.retain(|id| line["station"] != *id);
        }
    }

    /// The `stations` stdin answer, as a list.
    fn stations(&mut self) -> Vec<Value> {
        self.send(r#"{"cmd":"stations"}"#);
        let answer = self.wait(|v| v["type"] == "stations");
        answer["stations"].as_array().unwrap().clone()
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        http(&self.api_addr, "GET", path, None).await
    }

    /// Waits for the process to end and returns its exit code.
    fn finish(mut self) -> i32 {
        self.stdin = None;
        loop {
            match self.lines.recv_timeout(WAIT) {
                Ok(line) => self.seen.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("process did not exit: {:#?}", self.seen),
            }
        }
        self.child.wait().unwrap().code().unwrap_or(-1)
    }
}

impl Drop for Csms {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One request with `Connection: close`; returns the status and the JSON body.
async fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(body) = body {
        let _ = write!(request, "Content-Length: {}\r\n", body.len());
    }
    request.push_str("\r\n");
    request.push_str(body.unwrap_or_default());
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut raw))
        .await
        .expect("response timeout")
        .unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").expect("complete response");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A raw station: plain OCPP-J frames over a WebSocket.
struct Raw {
    socket: Socket,
    /// The subprotocol the server picked.
    negotiated: String,
    next: u32,
}

impl Raw {
    async fn connect(csms: &Csms, id: &str, offered: &str) -> Self {
        let mut request = format!("ws://{}/ocpp/{id}", csms.station_addr)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", offered.parse().unwrap());
        let (socket, response) = timeout(WAIT, tokio_tungstenite::connect_async(request))
            .await
            .expect("handshake in time")
            .expect("handshake");
        let negotiated = response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Self {
            socket,
            negotiated,
            next: 0,
        }
    }

    async fn send(&mut self, frame: &Value) {
        self.socket
            .send(Message::text(frame.to_string()))
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> Value {
        loop {
            match timeout(WAIT, self.socket.next())
                .await
                .expect("frame in time")
            {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
                Some(Ok(_)) => {}
                other => panic!("socket ended: {other:?}"),
            }
        }
    }

    /// Sends a CALL and returns the answer frame.
    async fn call(&mut self, action: &str, payload: Value) -> Value {
        self.next += 1;
        let id = format!("m{}", self.next);
        self.send(&json!([2, id, action, payload])).await;
        let answer = self.recv().await;
        assert_eq!(answer[1], id, "answer to another message: {answer}");
        answer
    }

    /// Waits for a CALL of the server, answers it with `reply`, returns the action.
    async fn serve(&mut self, reply: Value) -> (String, Value) {
        let frame = self.recv().await;
        assert_eq!(frame[0], 2, "expected a CALL: {frame}");
        self.send(&json!([3, frame[1], reply])).await;
        (frame[2].as_str().unwrap().to_owned(), frame[3].clone())
    }

    async fn boot_201(&mut self) {
        let answer = self
            .call(
                "BootNotification",
                json!({"reason": "PowerUp", "chargingStation": {"vendorName": "Vend", "model": "Mod"}}),
            )
            .await;
        assert_eq!(answer[0], 3, "{answer}");
    }

    async fn boot_16(&mut self) {
        let answer = self
            .call(
                "BootNotification",
                json!({"chargePointVendor": "Vend16", "chargePointModel": "Mod16"}),
            )
            .await;
        assert_eq!(answer[0], 3, "{answer}");
    }
}

const NOW: &str = "2026-01-01T00:00:00Z";

fn transaction_event(kind: &str, seq: u32) -> Value {
    json!({
        "eventType": kind, "timestamp": NOW, "triggerReason": "Authorized", "seqNo": seq,
        "transactionInfo": {"transactionId": "tx-1"},
        "evse": {"id": 1, "connectorId": 1},
        "idToken": {"idToken": "TAG", "type": "ISO14443"}
    })
}

#[tokio::test]
async fn station_detail_includes_a_bounded_multi_part_report_without_secret_values() {
    let csms = Csms::start();
    for (id, protocol) in [("CP-201", "ocpp2.0.1"), ("CP-21", "ocpp2.1")] {
        let mut cp = Raw::connect(&csms, id, protocol).await;
        cp.boot_201().await;
        let path = format!("/v1/stations/{id}");
        let (_, station) = csms.get(&path).await;
        assert_eq!(
            station["state"]["v2"].get("last_report"),
            Some(&Value::Null)
        );
        for seq in 0..=1 {
            let frame = cp.call("NotifyReport",json!({
                "requestId":7,"seqNo":seq,"tbc":seq==0,"generatedAt":NOW,
                "reportData":[
                    {"component":{"name":"EVSE","evse":{"id":seq+1}},
                        "variable":{"name":"Available"},
                        "variableAttribute":[{"value":"true","mutability":"ReadOnly"}]},
                    {"component":{"name":"SecurityCtrlr"},"variable":{"name":"BasicAuthPassword"},
                        "variableAttribute":[{"value":"report-marker"}]},
                    {"component":{"name":"NetworkConfiguration","instance":"1"},"variable":{"name":"siMPiN"},
                        "variableAttribute":[{"value":"report-marker-pin"}]},
                    {"component":{"name":"Vendor"},"variable":{"name":"AuthorizationKey"},
                        "variableAttribute":[{"value":"report-marker-legacy"}]},
                    {"component":{"name":"Vendor"},"variable":{"name":"Slot"},
                        "variableAttribute":[{"mutability":"WriteOnly","value":"report-marker-custom"},
                            {"type":"Target","value":"visible-target"}]}
                ]
            })).await;
            assert_eq!(frame[0], 3);
            let (status, station) = csms.get(&path).await;
            assert_eq!(status, 200);
            let report = &station["state"]["v2"]["last_report"];
            assert_eq!(report["request_id"], 7);
            assert_eq!(report["seq_no"], seq);
            assert_eq!(report["tbc"], seq == 0);
            assert_eq!(report["truncated"], false);
            assert_eq!(report["incomplete"], false);
            let rows = report["rows"].as_array().unwrap();
            assert_eq!(rows.len(), (seq + 1) * 3);
            assert_eq!(rows[seq * 3 + 1]["value"], Value::Null);
            assert_eq!(rows[seq * 3 + 2]["value"], "visible-target");
            assert_eq!(
                rows[seq * 3],
                json!({
                    "component":"EVSE","component_instance":null,"evse":seq+1,"connector":null,
                    "variable":"Available","variable_instance":null,"attribute":"Actual",
                    "value":"true","mutability":"ReadOnly","data_type":null,"unit":null
                })
            );
            assert!(!station.to_string().contains("report-marker"));
            let (status, history) = csms
                .get(&format!("{path}/history?action=NotifyReport"))
                .await;
            assert_eq!(status, 200);
            assert!(history.to_string().contains("visible-target"));
            assert!(!history.to_string().contains("report-marker"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines, reason = "one session through every surface")]
async fn an_ocpp_2_0_1_station_shows_up_in_stdin_the_api_and_calls() {
    let mut csms = Csms::start();
    let mut cp = Raw::connect(&csms, "CP-201", "ocpp2.0.1").await;
    assert_eq!(cp.negotiated, "ocpp2.0.1");
    let mut old = Raw::connect(&csms, "CP-16", "ocpp1.6").await;
    assert_eq!(old.negotiated, "ocpp1.6");

    cp.boot_201().await;
    old.boot_16().await;
    let answer = cp
        .call(
            "StatusNotification",
            json!({"timestamp": NOW, "connectorStatus": "Available", "evseId": 1, "connectorId": 1}),
        )
        .await;
    assert_eq!(answer[0], 3, "{answer}");
    let answer = cp
        .call("TransactionEvent", transaction_event("Started", 0))
        .await;
    assert_eq!(answer[0], 3, "{answer}");
    let state = csms.wait(|v| {
        v["type"] == "state" && v["station"] == "CP-201" && v["active_transactions"][0].is_object()
    });
    assert_eq!(
        state["active_transactions"][0],
        json!({"id": "tx-1", "connector": 1, "evse": 1})
    );
    assert_eq!(state["connectors"], json!({"1/1": "Available"}));

    // The stdin list.
    let list = csms.stations();
    let summary = list.iter().find(|s| s["id"] == "CP-201").unwrap();
    assert_eq!(summary["protocol"], "ocpp2.0.1");
    assert_eq!(summary["vendor"], "Vend");
    assert_eq!(summary["model"], "Mod");
    assert_eq!(summary["connectors"], json!({"1/1": "Available"}));
    let legacy = list.iter().find(|s| s["id"] == "CP-16").unwrap();
    assert_eq!(legacy["protocol"], "ocpp1.6");
    assert_eq!(legacy["vendor"], "Vend16");

    // A raw call of an action only the CSMS sends gets the station's answer.
    csms.send(
        &json!({"station": "CP-201", "action": "Reset", "id": "r", "payload": {"type": "Immediate"}})
            .to_string(),
    );
    let (action, payload) = cp.serve(json!({"status": "Accepted"})).await;
    assert_eq!(
        (action.as_str(), &payload["type"]),
        ("Reset", &json!("Immediate"))
    );
    let reply = csms.wait(|v| v["type"] == "result" && v["id"] == "r");
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["status"], "Accepted");

    // The API station object.
    let (status, station) = csms.get("/v1/stations/CP-201").await;
    assert_eq!(status, 200, "{station}");
    assert_eq!(station["protocol"], "ocpp2.0.1");
    assert_eq!(
        station["active_transactions"][0],
        json!({"id": "tx-1", "connector": 1, "evse": 1})
    );
    assert!(station["state"]["v2"].is_object(), "{station}");
    assert_eq!(station["state"]["v2"]["transactions"][0]["id"], "tx-1");
    let (_, legacy) = csms.get("/v1/stations/CP-16").await;
    assert_eq!(legacy["state"].get("v2"), Some(&Value::Null), "{legacy}");

    // The transaction list.
    let (status, listed) = csms.get("/v1/transactions").await;
    assert_eq!(status, 200, "{listed}");
    let rows = listed["transactions"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["station"], "CP-201");
    assert_eq!(rows[0]["id"], "tx-1");
    assert_eq!(rows[0]["evse"], 1);
    assert_eq!(rows[0]["connector"], 1);
    assert_eq!(rows[0]["id_tag"], "TAG");
    assert_eq!(rows[0]["status"], "active");

    // A bulk call with a protocol selects only the stations of that protocol.
    let body = json!({"station": "*", "action": "Reset", "protocol": "ocpp2.0.1",
        "payload": {"type": "Soft"}})
    .to_string();
    let addr = csms.api_addr.clone();
    let (answer, served) = tokio::join!(
        http(&addr, "POST", "/v1/calls", Some(&body)),
        cp.serve(json!({"status": "Accepted"}))
    );
    assert_eq!(served.0, "Reset");
    assert_eq!(answer.0, 200, "{}", answer.1);
    let results = answer.1["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{}", answer.1);
    assert_eq!(results[0]["station"], "CP-201");
    assert_eq!(results[0]["protocol"], "ocpp2.0.1");
    assert_eq!(results[0]["outcome"], "result");

    // A rule scoped to 2.0.1 answers 2.0.1 stations only.
    let time = "2031-02-03T04:05:06Z";
    let rule = json!({"currentTime": time}).to_string();
    let (status, put) = http(
        &csms.api_addr,
        "PUT",
        "/v1/rules/Heartbeat?protocol=ocpp2.0.1",
        Some(&rule),
    )
    .await;
    assert_eq!(status, 200, "{put}");
    let heartbeat = cp.call("Heartbeat", json!({})).await;
    assert_eq!(heartbeat[2]["currentTime"], time, "{heartbeat}");
    let heartbeat = old.call("Heartbeat", json!({})).await;
    assert_eq!(heartbeat[0], 3, "{heartbeat}");
    assert_ne!(heartbeat[2]["currentTime"], time, "{heartbeat}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_offer_decides_between_ocpp_1_6_and_2_0_1() {
    let mut csms = Csms::start();
    let dual = Raw::connect(&csms, "CP-dual", "ocpp2.0.1, ocpp1.6").await;
    assert_eq!(dual.negotiated, "ocpp2.0.1");
    let legacy = Raw::connect(&csms, "CP-old", "ocpp1.6").await;
    assert_eq!(legacy.negotiated, "ocpp1.6");
    let new = Raw::connect(&csms, "CP-new", "ocpp2.0.1").await;
    assert_eq!(new.negotiated, "ocpp2.0.1");
    csms.wait_connected(&["CP-dual", "CP-old", "CP-new"]);
    let list = csms.stations();
    let protocol = |id: &str| {
        list.iter().find(|s| s["id"] == id).unwrap()["protocol"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(protocol("CP-dual"), "ocpp2.0.1");
    assert_eq!(protocol("CP-old"), "ocpp1.6");
    assert_eq!(protocol("CP-new"), "ocpp2.0.1");
}

/// A recording of one `DataTransfer` the server sent to `station`.
fn recording(station: &str, protocol: Option<&str>) -> String {
    let frames = [
        ("out", 0, json!([2, "a", "DataTransfer", {"vendorId": "v"}])),
        ("in", 1, json!([3, "a", {"status": "Rejected"}])),
    ];
    recording_with(station, protocol, &frames)
}

fn recording_with(station: &str, protocol: Option<&str>, frames: &[(&str, u64, Value)]) -> String {
    let mut lines = vec![
        json!({"type": "header", "schema": 1, "ocpp_version": "1.6", "role": "csms"}).to_string(),
    ];
    for (seq, (direction, elapsed, frame)) in frames.iter().enumerate() {
        lines.push(
            json!({"type": "frame", "seq": seq, "elapsed_ms": elapsed, "session": 1,
                "station": station, "protocol": protocol, "direction": direction, "frame": frame})
            .to_string(),
        );
    }
    lines.push(
        json!({"type": "end", "frames": frames.len(), "commands": 0,
        "elapsed_ms": frames.last().map_or(0, |frame| frame.1)})
        .to_string(),
    );
    lines.join("\n") + "\n"
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_refuses_a_station_that_negotiated_ocpp_2_0_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, recording("CP-201", None)).unwrap();
    let mut csms = Csms::start_replay(Path::new(&path).to_str().unwrap());
    let cp = Raw::connect(&csms, "CP-201", "ocpp2.0.1").await;
    assert_eq!(cp.negotiated, "ocpp2.0.1");
    let verdict = csms.wait(|v| v["type"] == "replay");
    assert_eq!(verdict["status"], "failed", "{verdict}");
    assert_eq!(
        verdict["error"], "station CP-201 negotiated ocpp2.0.1; the recording has ocpp1.6 for it",
        "{verdict}"
    );
    assert_eq!(csms.finish(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_refuses_ocpp_1_6_for_an_ocpp_2_0_1_recording() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, recording("CP-201", Some("ocpp2.0.1"))).unwrap();
    let mut csms = Csms::start_replay(path.to_str().unwrap());
    let cp = Raw::connect(&csms, "CP-201", "ocpp1.6").await;
    assert_eq!(cp.negotiated, "ocpp1.6");
    let verdict = csms.wait(|v| v["type"] == "replay");
    assert_eq!(verdict["status"], "failed", "{verdict}");
    assert_eq!(
        verdict["error"], "station CP-201 negotiated ocpp1.6; the recording has ocpp2.0.1 for it",
        "{verdict}"
    );
    assert_eq!(csms.finish(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_requires_the_matching_ocpp_2_0_1_start_to_be_live() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(
        &path,
        recording_with(
            "CP-201",
            Some("ocpp2.0.1"),
            &[
                ("out", 0, json!([2, "a", "DataTransfer", {"vendorId": "v"}])),
                (
                    "in",
                    0,
                    json!([2, "s", "TransactionEvent", transaction_event("Started", 0)]),
                ),
                ("in", 0, json!([3, "a", {"status": "Rejected"}])),
                (
                    "out",
                    0,
                    json!([2, "b", "RequestStopTransaction", {"transactionId": "tx-1"}]),
                ),
                ("in", 0, json!([3, "b", {"status": "Accepted"}])),
            ],
        ),
    )
    .unwrap();
    for (kind, expected) in [
        (
            "different",
            "TransactionEvent Started number 1 of station CP-201 differs from the recording (EVSE or idToken)",
        ),
        (
            "ended",
            "the transaction of TransactionEvent Started number 1 of station CP-201 is no longer active",
        ),
        (
            "missing",
            "station CP-201 has not made TransactionEvent Started number 1",
        ),
    ] {
        let mut replay = Csms::spawn(&[
            "--replay",
            path.to_str().unwrap(),
            "--timeout",
            "25",
            "--call-timeout",
            "2",
        ]);
        replay.station_addr = replay.addr_of("listening");
        let mut station = Raw::connect(&replay, "CP-201", "ocpp2.0.1").await;
        let gate = station.recv().await;
        assert_eq!(gate[2], "DataTransfer");
        if kind != "missing" {
            let mut started = transaction_event("Started", 0);
            if kind == "different" {
                started["evse"]["id"] = json!(2);
                timeout(
                    WAIT,
                    station.send(&json!([2, "s", "TransactionEvent", started])),
                )
                .await
                .unwrap();
            } else {
                assert_eq!(station.call("TransactionEvent", started).await[0], 3);
            }
        }
        if kind == "ended" {
            let ended = transaction_event("Ended", 1);
            assert_eq!(station.call("TransactionEvent", ended).await[0], 3);
        }
        if kind != "different" {
            station
                .send(&json!([3, gate[1], {"status": "Rejected"}]))
                .await;
        }
        let verdict = replay.wait(|line| line["type"] == "replay");
        assert_eq!(
            verdict["sent"],
            u32::from(kind != "different"),
            "{kind}: {verdict}"
        );
        assert_eq!(verdict["error"], expected, "{kind}: {verdict}");
        assert_eq!(replay.finish(), 1);
    }
}

const START_AND_WAIT: &str = r#"
name = "replay-start-and-wait"
ocpp_version = "2.0.1"

[[steps]]
action = "plug"
evse = 1

[[steps]]
action = "start_tx"
evse = 1
id_token = "REPLAY-TAG"
capture = { tx = "/transaction_id" }

[[steps]]
action = "expect_call"
call = "RequestStopTransaction"
direction = "in"
match = { transactionId = "${tx}" }
timeout_ms = 20000

[[steps]]
action = "wait_for"
condition = { kind = "tx_idle", evse = 1 }
"#;

const RECORD_STOP: &str = r#"
name = "record-stop"
ocpp_version = "2.0.1"

[[steps]]
action = "wait_call"
station = "CP-201"
call = "TransactionEvent"
payload_contains = { eventType = "Started" }
capture = { tx = "/transactionInfo/transactionId" }
timeout_ms = 20000

[[steps]]
action = "call"
station = "CP-201"
call = "RequestStopTransaction"
payload = { transactionId = "${tx}" }
expect_status = "Accepted"
"#;

struct Station(Child);

impl Station {
    fn start(url: &str, scenario: &Path) -> Self {
        // Cargo exposes only this package's binary to its integration tests.
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_kirby-csms"))
            .with_file_name(format!("kirby-ocpp{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(&binary);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("OCPP_") || name.starts_with("KIRBY_OCPP_") {
                command.env_remove(key);
            }
        }
        Self(
            command
                .args([
                    "--url",
                    url,
                    "--id",
                    "CP-201",
                    "--protocol",
                    "ocpp2.0.1",
                    "--no-persist",
                ])
                .arg("--state-dir")
                .arg(scenario.parent().unwrap())
                .args(["run", "--scenario"])
                .arg(scenario)
                .args(["--timeout", "25"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap_or_else(|error| {
                    panic!(
                        "build kirby-ocpp alongside kirby-csms: {}: {error}",
                        binary.display()
                    )
                }),
        )
    }
}

impl Drop for Station {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn stop_ids(path: &Path) -> (String, String) {
    let recording = Recording::read(path).unwrap();
    assert!(recording.is_complete());
    assert_eq!(recording.header.ocpp_version, "1.6");
    let mut started = None;
    let mut stopped = None;
    for entry in recording.entries {
        let Entry::Frame(line) = entry else { continue };
        assert_eq!(line.protocol.as_deref(), Some("ocpp2.0.1"));
        let frame = line.frame.unwrap();
        if frame[2] == "TransactionEvent" && frame[3]["eventType"] == "Started" {
            started = Some(
                frame[3]["transactionInfo"]["transactionId"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        if frame[2] == "RequestStopTransaction" {
            stopped = Some(frame[3]["transactionId"].as_str().unwrap().to_owned());
        }
    }
    (started.unwrap(), stopped.unwrap())
}

#[test]
fn replay_maps_the_id_of_a_real_ocpp_2_0_1_station() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = dir.path().join("station.toml");
    let script = dir.path().join("csms.toml");
    let source = dir.path().join("source.jsonl");
    let live = dir.path().join("live.jsonl");
    std::fs::write(&scenario, START_AND_WAIT).unwrap();
    std::fs::write(&script, RECORD_STOP).unwrap();

    let mut csms = Csms::spawn(&[
        "--script",
        script.to_str().unwrap(),
        "--record",
        source.to_str().unwrap(),
        "--timeout",
        "25",
    ]);
    let url = csms.wait(|v| v["type"] == "listening")["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let station = Station::start(&url, &scenario);
    assert_eq!(csms.finish(), 0);
    drop(station);
    let (recorded_id, recorded_stop) = stop_ids(&source);
    assert_eq!(recorded_stop, recorded_id);

    let mut replay = Csms::spawn_with_format(
        &[
            "--replay",
            source.to_str().unwrap(),
            "--record",
            live.to_str().unwrap(),
            "--timeout",
            "25",
        ],
        false,
    );
    let url = replay.wait_match(|line| line.strip_prefix("listening on ").map(str::to_owned));
    let _station = Station::start(&url, &scenario);
    replay.wait_match(|line| line.starts_with("replay PASSED").then_some(()));
    assert_eq!(replay.finish(), 0);
    let (live_id, live_stop) = stop_ids(&live);
    assert_ne!(live_id, recorded_id);
    assert_eq!(live_stop, live_id);
}
