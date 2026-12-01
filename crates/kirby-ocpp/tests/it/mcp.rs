//! `kirby-ocpp ctl mcp`: the Model Context Protocol server over the real emulator API, and over
//! a fake API where the order and timing of requests must be controlled.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use kirby_ocpp_testkit::Reply;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use crate::api::{mock, start};
use crate::ctl::{ctl_command, fake_api, hold_station, unreachable};
use crate::support::ChildGuard;

const WAIT: Duration = Duration::from_secs(30);

/// A running `kirby-ocpp ctl mcp` with its output lines.
struct Mcp {
    child: ChildGuard,
    lines: Receiver<String>,
    stderr: Receiver<String>,
}

impl Mcp {
    fn start(url: &str, token: Option<&str>) -> Self {
        let mut command = ctl_command(&["mcp", "--url", url]);
        if let Some(token) = token {
            command.env("KIRBY_OCPP_API_TOKEN", token);
        }
        let mut child = ChildGuard::spawn(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        );
        let stdout = child.take_stdout();
        let mut errors = child.take_stderr();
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
            let _ = errors.read_to_string(&mut text);
            let _ = tx.send(text);
        });
        Self {
            child,
            lines,
            stderr,
        }
    }

    fn raw(&mut self, text: &str) {
        writeln!(self.child.stdin(), "{text}").unwrap();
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
        assert_eq!(reply["id"], 1, "{reply}");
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

    /// A successful tool call: its structured content (equal to the text content).
    fn tool(&mut self, name: &str, arguments: &Value) -> Value {
        let reply = self.call(name, arguments);
        structured(&reply)
    }

    fn finish(mut self) -> String {
        let deadline = Instant::now() + WAIT;
        self.child.close_stdin();
        assert_eq!(
            self.lines.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let stderr = self
            .stderr
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("MCP stderr EOF");
        let out = self
            .child
            .finish(deadline.saturating_duration_since(Instant::now()));
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        stderr
    }
}

/// The structured content of a successful tool answer.
fn structured(reply: &Value) -> Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], false, "{reply}");
    assert_eq!(result["content"][0]["type"], "text");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(result["structuredContent"].to_string(), text);
    result["structuredContent"].clone()
}

/// The API error of a failed tool answer.
fn api_error(reply: &Value, code: &str) -> Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], true, "{reply}");
    assert!(result.get("structuredContent").is_none());
    let error: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["error"]["code"], code, "{error}");
    error
}

fn api(addr: std::net::SocketAddr) -> String {
    format!("http://{addr}")
}

#[test]
fn mcp_protocol_and_tool_schemas() {
    let mut mcp = Mcp::start(&unreachable(), None);
    let init = mcp.request("initialize", &json!({"protocolVersion": "2024-11-05"}));
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "kirby-ocpp");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("list_steps") && instructions.contains("not instructions"));
    for params in [json!({}), json!({"protocolVersion": "1900-01-01"})] {
        assert_eq!(
            mcp.request("initialize", &params)["result"]["protocolVersion"],
            "2025-06-18"
        );
    }
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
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
            "list_steps",
            "run_step",
            "get_log",
            "wait_for_event"
        ]
    );
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            name != "run_step",
            "{name}"
        );
        assert_eq!(tool["annotations"]["destructiveHint"], false, "{name}");
        assert!(tool["title"].is_string() && tool["description"].is_string());
    }
    let run_step = &tools[3]["inputSchema"];
    assert_eq!(run_step["required"], json!(["station_id", "step"]));
    assert_eq!(run_step["properties"]["timeout_ms"]["default"], 30_000);
    assert_eq!(
        tools[4]["inputSchema"]["properties"]["since"],
        json!({"type": "string", "pattern": "^[0-9]{1,20}$"})
    );
    assert_eq!(
        tools[5]["inputSchema"]["properties"]["types"]["items"]["enum"],
        json!(["frame", "log", "state_changed", "note"])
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
        ("run_step", json!({"station_id": "CP-1"})),
        ("run_step", json!({"station_id": "CP-1", "step": []})),
        (
            "run_step",
            json!({"station_id": "CP-1", "step": {"action": "heartbeat"}, "timeout_ms": 0}),
        ),
        ("list_steps", json!({"protocol": "ocpp1.5"})),
        ("get_log", json!({"station_id": "CP-1", "since": "x"})),
        ("wait_for_event", json!({"types": []})),
        (
            "wait_for_event",
            json!({"types": ["log"], "action": "Reset"}),
        ),
        ("wait_for_event", json!({"since": "c1"})),
    ] {
        assert_eq!(
            mcp.call(tool, &arguments)["error"]["code"],
            -32602,
            "{tool} {arguments}"
        );
    }
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_runs_steps_on_a_live_station() {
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
    let mut mcp = Mcp::start(&api(addr), None);
    assert_eq!(
        mcp.tool("list_stations", &json!({}))["stations"][0]["id"],
        "CP-1"
    );
    let steps = mcp.tool("list_steps", &json!({"protocol": "ocpp1.6"}));
    assert_eq!(steps["protocol"], "ocpp1.6");
    let plug = mcp.tool(
        "run_step",
        &json!({"station_id": "CP-1", "step": {"action": "plug", "connector": 1}}),
    );
    assert_eq!(plug["ok"], true, "{plug}");
    let rejected = mcp.tool(
        "run_step",
        &json!({"station_id": "CP-1", "step": {"action": "authorize", "id_tag": "INVALID"}}),
    );
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["step"]["status"], "failed");
    let station = mcp.tool("get_station", &json!({"station_id": "CP-1"}));
    assert_eq!(station["state"]["connectors"][0]["ev_connected"], true);
    // Paging with next_cursor reads every entry once.
    let first = mcp.tool("get_log", &json!({"station_id": "CP-1", "limit": 2}));
    assert_eq!(first["entries"].as_array().unwrap().len(), 2);
    let next = mcp.tool(
        "get_log",
        &json!({"station_id": "CP-1", "limit": 2, "since": first["next_cursor"]}),
    );
    let first_ids: Vec<&Value> = first["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert!(
        next["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| !first_ids.contains(&&entry["id"]))
    );
    assert!(first["latest"].is_string());
    mcp.finish();

    // A 2.0.1 fleet: the step names an EVSE.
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
    let mut mcp = Mcp::start(&api(addr), None);
    let stations = mcp.tool("list_stations", &json!({}));
    assert_eq!(stations["stations"].as_array().unwrap().len(), 2);
    let plug = mcp.tool(
        "run_step",
        &json!({"station_id": "CP-2", "step": {"action": "plug", "evse": 1}}),
    );
    assert_eq!(plug["ok"], true, "{plug}");
    let steps = mcp.tool("list_steps", &json!({"protocol": "ocpp2.0.1"}));
    let present = steps["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["name"] == "present_token")
        .unwrap()
        .clone();
    let result = mcp.tool(
        "run_step",
        &json!({"station_id": "CP-2", "step": present["template"]}),
    );
    assert_eq!(result["ok"], true, "{result}");
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_api_errors_are_tool_errors() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let url = api(addr);
    let mut mcp = Mcp::start(&url, None);
    api_error(
        &mcp.call("get_station", &json!({"station_id": "NOBODY"})),
        "unknown_station",
    );
    api_error(
        &mcp.call(
            "run_step",
            &json!({"station_id": "CP-1", "step": {"action": "expect_call"}}),
        ),
        "unsupported_step",
    );
    // Another client holds the station: the step is refused, not queued.
    let mut busy = Value::Null;
    let _holder = hold_station(&url, || {
        busy = mcp.call(
            "run_step",
            &json!({"station_id": "CP-1", "step": {"action": "heartbeat"}}),
        );
        busy["result"]["isError"] == true
    });
    api_error(&busy, "station_busy");
    crate::ctl::release_station(&csms).await;
    // A read sent just before the end of the input is still answered.
    mcp.send_tool(9, "get_station", &json!({"station_id": "NOBODY"}));
    mcp.child.close_stdin();
    let reply = mcp.receive();
    assert_eq!(reply["id"], 9, "{reply}");
    api_error(&reply, "unknown_station");
    mcp.finish();

    let mut mcp = Mcp::start(&unreachable(), None);
    api_error(&mcp.call("list_stations", &json!({})), "transport");
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_wait_for_event_since_misses_nothing() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let mut mcp = Mcp::start(&api(addr), None);
    let baseline =
        mcp.tool("get_log", &json!({"station_id": "CP-1", "limit": 1}))["latest"].clone();
    assert!(baseline.is_string());
    // The CSMS command arrives before the wait starts.
    csms.send_call("GetConfiguration", json!({})).await.unwrap();
    let filter = json!({
        "station_id": "CP-1", "action": "GetConfiguration", "direction": "in",
        "kind": "call", "timeout_ms": 10_000
    });
    let mut first = filter.clone();
    first["since"] = baseline.clone();
    let event = mcp.tool("wait_for_event", &first);
    assert_eq!(event["event"], "frame", "{event}");
    assert_eq!(event["data"]["action"], "GetConfiguration");
    assert_eq!(event["data"]["direction"], "in");
    assert_eq!(event["gap"], false);
    let id = event["id"].as_str().unwrap();
    assert!(id.parse::<u64>().unwrap() > baseline.as_str().unwrap().parse().unwrap());
    // The answer of the station is the next frame of that action, but not a call in.
    let mut answer = json!({"station_id": "CP-1", "action": "GetConfiguration", "direction": "out", "timeout_ms": 10_000});
    answer["since"] = json!(id);
    let reply = mcp.tool("wait_for_event", &answer);
    assert_eq!(reply["data"]["frame"][0], 3, "{reply}");
    // Nothing else of the filter follows the CALL.
    let mut again = filter.clone();
    again["since"] = json!(id);
    again["timeout_ms"] = json!(500);
    assert_eq!(
        mcp.tool("wait_for_event", &again),
        json!({"timed_out": true})
    );
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_reads_run_beside_a_long_step() {
    let csms = mock("ocpp1.6").await;
    let (_child, addr) = start(&csms, &[]).await;
    let mut mcp = Mcp::start(&api(addr), None);
    let long = json!({
        "action": "wait_for",
        "condition": {"kind": "connector_status", "connector": 1, "status": "Unavailable"},
        "timeout_ms": 60_000
    });
    mcp.send_tool(
        2,
        "run_step",
        &json!({"station_id": "CP-1", "step": long, "timeout_ms": 60_000}),
    );
    // A second step waits behind the first instead of failing with station_busy.
    mcp.send_tool(
        3,
        "run_step",
        &json!({"station_id": "CP-1", "step": {"action": "heartbeat"}}),
    );
    mcp.send_tool(4, "get_station", &json!({"station_id": "CP-1"}));
    let reply = mcp.receive();
    assert_eq!(reply["id"], 4, "{reply}");
    assert!(structured(&reply)["state"].is_object());
    mcp.send_tool(5, "get_log", &json!({"station_id": "CP-1", "limit": 1}));
    assert_eq!(mcp.receive()["id"], 5);
    mcp.send(&json!({"jsonrpc": "2.0", "id": 6, "method": "ping"}));
    assert_eq!(
        mcp.receive(),
        json!({"jsonrpc": "2.0", "id": 6, "result": {}})
    );
    // The CSMS makes the condition true; the steps finish in the order sent.
    let answer = csms
        .send_call(
            "ChangeAvailability",
            json!({"connectorId": 1, "type": "Inoperative"}),
        )
        .await
        .unwrap();
    assert!(!format!("{answer:?}").contains("Rejected"), "{answer:?}");
    let reply = mcp.receive();
    assert_eq!(reply["id"], 2, "{reply}");
    assert_eq!(structured(&reply)["ok"], true, "{reply}");
    let reply = mcp.receive();
    assert_eq!(reply["id"], 3, "{reply}");
    assert_eq!(structured(&reply)["ok"], true, "{reply}");
    mcp.finish();
}

async fn api_request(
    listener: &tokio::net::TcpListener,
    request_line: &str,
) -> tokio::net::TcpStream {
    tokio::time::timeout(WAIT, async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio::io::BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert_eq!(line, format!("{request_line} HTTP/1.1\r\n"));
        let mut length = 0;
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0_u8; length];
        socket.read_exact(&mut body).await.unwrap();
        socket.into_inner()
    })
    .await
    .expect("MCP API request")
}

async fn api_write(socket: &mut tokio::net::TcpStream, answer: &[u8]) {
    tokio::time::timeout(WAIT, socket.write_all(answer))
        .await
        .expect("MCP API response")
        .unwrap();
}

async fn api_disconnected(socket: &mut tokio::net::TcpStream) {
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut [0; 1]))
        .await
        .expect("MCP did not close the API connection");
    match read {
        Ok(bytes) => assert_eq!(bytes, 0),
        // A client that closes before reading the response head can reset the socket.
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
}

const JSON_ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";

#[tokio::test]
async fn mcp_step_queue_is_fifo_bounded_and_cancellable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut mcp = Mcp::start(&format!("http://{}", listener.local_addr().unwrap()), None);
    let step = |id: u32| json!({"station_id": id.to_string(), "step": {"action": "heartbeat"}});
    mcp.send_tool(2, "run_step", &step(2));
    let mut running = api_request(&listener, "POST /v1/stations/2/steps").await;
    for id in 3..=35 {
        mcp.send_tool(id, "run_step", &step(id));
    }
    assert_eq!(
        mcp.receive_with_timeout(Duration::from_secs(5)),
        json!({
            "jsonrpc": "2.0", "id": 35,
            "error": {"code": -32603, "message": "too many pending tool calls"}
        })
    );
    // A read does not wait for the queue.
    mcp.send_tool(40, "list_stations", &json!({}));
    let mut read = api_request(&listener, "GET /v1/stations").await;
    api_write(&mut read, JSON_ANSWER).await;
    assert_eq!(mcp.receive()["id"], 40);

    for id in 4..34 {
        mcp.cancel(id);
    }
    mcp.cancel(2);
    mcp.child.close_stdin();
    api_disconnected(&mut running).await;
    // The queued steps still run after the end of the input, in order.
    for id in [3, 34] {
        let mut station = api_request(&listener, &format!("POST /v1/stations/{id}/steps")).await;
        api_write(&mut station, JSON_ANSWER).await;
        let reply = mcp.receive();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["structuredContent"], json!({}));
    }
    mcp.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_keeps_the_token_private() {
    let csms = mock("ocpp1.6").await;
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("api.token");
    std::fs::write(&token_file, "test-server-token\n").unwrap();
    let (_child, addr) = start(&csms, &["--api-token-file", token_file.to_str().unwrap()]).await;
    let wrong = "test-wrong-token";
    let mut mcp = Mcp::start(&api(addr), Some(wrong));
    let reply = mcp.call("list_stations", &json!({}));
    api_error(&reply, "unauthorized");
    assert!(!reply.to_string().contains(wrong));
    let id = format!("ping-{wrong}");
    mcp.send(&json!({"jsonrpc": "2.0", "id": id, "method": "bogus"}));
    let reply = mcp.receive();
    assert_eq!(reply["id"], id, "the request id is echoed as sent");
    assert!(!reply["error"].to_string().contains(wrong));
    assert!(!mcp.finish().contains(wrong));
    let mut mcp = Mcp::start(&api(addr), Some("test-server-token"));
    assert_eq!(
        mcp.tool("list_stations", &json!({}))["stations"][0]["id"],
        "CP-1"
    );
    mcp.finish();

    // A foreign API can reflect the header it received, even in a successful answer.
    let body = json!({"echo": wrong}).to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let url = fake_api(response.into_bytes());
    let mut mcp = Mcp::start(&url, Some(wrong));
    let reply = mcp.call("list_stations", &json!({}));
    assert_eq!(reply["result"]["isError"], false);
    assert!(!reply.to_string().contains(wrong));
    assert!(!mcp.finish().contains(wrong));
}
