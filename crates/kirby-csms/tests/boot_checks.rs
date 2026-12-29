//! A fresh CSMS listener and a powered-off station for each cold boot check.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Station2, StationConfig, SystemClock};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const WAIT: Duration = Duration::from_secs(40);
const STATION: &str = "CP-BOOT";
const PENDING: &str = "TC_B_02_CS";
const REJECTED: &str = "TC_B_03_CS";

struct Listener {
    child: Child,
    output: BufReader<ChildStdout>,
    url: String,
}

impl Listener {
    async fn start(protocol: Protocol, case: &str, extra: &[&str]) -> Self {
        let directory = if protocol == Protocol::V201 {
            "v201"
        } else {
            "v21"
        };
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance/station")
            .join(directory)
            .join("boot")
            .join(format!("{case}.toml"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_kirby-csms"));
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("KIRBY_CSMS_") {
                command.env_remove(key);
            }
        }
        let mut child = command
            .args(["--json", "--no-tui", "--listen", "127.0.0.1:0"])
            .args(["--subprotocol", &format!("require:{}", protocol.token())])
            .args(["--var", &format!("station={STATION}"), "--timeout", "30"])
            .args(extra)
            .arg("--script")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut listener = Self {
            child,
            output,
            url: String::new(),
        };
        while let Some(line) = listener.event().await {
            if line["type"] == "listening" {
                listener.url = format!("ws://{}/ocpp", line["addr"].as_str().unwrap());
            }
            if line["type"] == "boot_ready" {
                assert_eq!(line["station"], STATION);
                assert_eq!(line["scenario"], case);
                assert_ne!(listener.url, "");
                return listener;
            }
            assert_ne!(line["type"], "report", "{line}");
        }
        panic!("kirby-csms exited before boot_ready");
    }

    async fn event(&mut self) -> Option<Value> {
        let mut line = String::new();
        (self.output.read_line(&mut line).await.unwrap() > 0)
            .then(|| serde_json::from_str(&line).unwrap())
    }

    async fn finish(mut self, code: i32) -> (Value, Vec<Value>) {
        let mut frames = Vec::new();
        let mut report = Value::Null;
        while let Some(line) = self.event().await {
            match line["type"].as_str() {
                Some("report") => report = line,
                Some("frame") => frames.push(line),
                _ => {}
            }
        }
        assert_eq!(
            self.child.wait().await.unwrap().code(),
            Some(code),
            "{report}"
        );
        assert_eq!(report["station"], STATION, "{report}");
        assert_eq!(report["passed"], code == 0, "{report}");
        (report, frames)
    }
}

async fn run_on_station(protocol: Protocol, case: &str, allow_start_while_pending: bool) {
    let csms = Listener::start(protocol, case, &[]).await;
    let mut config = StationConfig::new(&csms.url)
        .with_charge_point_id(STATION)
        .without_persistence();
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    if allow_start_while_pending {
        let reply = ScriptedReply {
            action: "RequestStartTransaction".to_owned(),
            tag: 0,
            remaining: 1,
            delay_ms: 0,
            answer: ScriptedAnswer::Result {
                payload: json!({"status":"Accepted"}),
            },
        };
        station
            .send(Command2::ArmScriptedReply { reply })
            .await
            .unwrap();
    }
    station.connect().await.unwrap();
    let (report, frames) = csms.finish(i32::from(allow_start_while_pending)).await;
    station.shutdown().await.unwrap();
    task.await.unwrap();
    let boots: Vec<_> = frames
        .iter()
        .filter(|f| f["action"] == "BootNotification")
        .collect();
    assert_eq!(
        boots.len(),
        if allow_start_while_pending { 1 } else { 2 },
        "{report}"
    );
    let reply = |request: &Value| {
        frames
            .iter()
            .find(|f| f["kind"] == "result" && f["direction"] == "out" && f["id"] == request["id"])
            .expect("recorded boot reply")
    };
    assert_eq!(boots[0]["payload"]["reason"], "PowerUp");
    let pending = case == PENDING;
    assert_eq!(
        reply(boots[0])["payload"]["status"],
        if pending { "Pending" } else { "Rejected" }
    );
    if allow_start_while_pending {
        assert!(failure(&report).contains("Rejected"), "{report}");
    } else {
        assert_eq!(reply(boots[1])["payload"]["status"], "Accepted");
        assert_eq!(
            boots[1]["payload"]["reason"],
            if pending { "Triggered" } else { "PowerUp" }
        );
    }
    if pending {
        let settings: Vec<_> = frames
            .iter()
            .filter(|f| f["action"] == "SetVariables")
            .map(|f| {
                f["payload"]["setVariableData"][0]["attributeValue"]
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(settings, ["300", "60"], "restore OfflineThreshold");
    }
}

#[tokio::test]
async fn pending_boot_allows_configuration_and_a_triggered_registration() {
    timeout(WAIT, async {
        tokio::join!(
            run_on_station(Protocol::V201, PENDING, false),
            run_on_station(Protocol::V21, PENDING, false)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejected_boot_stays_quiet_until_the_retry() {
    timeout(WAIT, async {
        tokio::join!(
            run_on_station(Protocol::V201, REJECTED, false),
            run_on_station(Protocol::V21, REJECTED, false)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn accepting_a_remote_start_while_pending_fails_and_restores_the_setting() {
    timeout(WAIT, run_on_station(Protocol::V201, PENDING, true))
        .await
        .unwrap();
}

fn failure(report: &Value) -> &str {
    report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["status"] == "failed")
        .and_then(|step| step["reason"].as_str())
        .unwrap()
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(csms: &Listener) -> Socket {
    let mut request = format!("{}/{STATION}", csms.url)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "ocpp2.1".parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

async fn send(socket: &mut Socket, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

async fn boot(socket: &mut Socket, id: &str) -> Value {
    send(
        socket,
        json!([2, id, "BootNotification", {
            "reason":"PowerUp", "chargingStation":{"vendorName":"Test","model":"Station"}
        }]),
    )
    .await;
    let text = socket.next().await.unwrap().unwrap().into_text().unwrap();
    let response: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(response[0], 3, "{response}");
    assert_eq!(response[1], id);
    response[2].clone()
}

#[tokio::test]
async fn a_rejected_station_can_close_the_socket_until_the_retry() {
    timeout(WAIT, async {
        let csms = Listener::start(Protocol::V21, REJECTED, &[]).await;
        let mut socket = connect(&csms).await;
        let reply = boot(&mut socket, "first").await;
        assert_eq!(reply["status"], "Rejected");
        let retry = Instant::now() + Duration::from_secs(reply["interval"].as_u64().unwrap());
        socket.close(None).await.unwrap();
        // The deadline is the retry time from the actual BootNotification reply.
        tokio::time::sleep_until(retry).await;
        let mut socket = connect(&csms).await;
        assert_eq!(boot(&mut socket, "retry").await["status"], "Accepted");
        let available = json!({
            "evseId": 1, "connectorId": 1, "connectorStatus": "Available",
            "timestamp": "2026-01-01T00:00:00Z"
        });
        send(
            &mut socket,
            json!([2, "available", "StatusNotification", available]),
        )
        .await;
        csms.finish(0).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_malformed_call_breaks_the_rejected_boot_quiet_interval() {
    timeout(WAIT, async {
        let csms = Listener::start(Protocol::V21, REJECTED, &[]).await;
        let mut socket = connect(&csms).await;
        assert_eq!(boot(&mut socket, "first").await["status"], "Rejected");
        send(&mut socket, json!([2, "bad", "Heartbeat", null])).await;
        let (report, _) = csms.finish(1).await;
        assert!(failure(&report).contains("malformed"), "{report}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_send_on_a_replacement_socket_breaks_the_quiet_interval() {
    timeout(WAIT, async {
        let csms = Listener::start(Protocol::V21, REJECTED, &[]).await;
        let mut socket = connect(&csms).await;
        assert_eq!(boot(&mut socket, "first").await["status"], "Rejected");
        socket.close(None).await.unwrap();
        let mut socket = connect(&csms).await;
        let stream = json!({
            "id": 1, "pending": 0, "basetime": "2026-01-01T00:00:00Z",
            "data": [{"t": 0.1, "v": "12.5"}]
        });
        send(
            &mut socket,
            json!([6, "early", "NotifyPeriodicEventStream", stream]),
        )
        .await;
        boot(&mut socket, "retry").await;
        let (report, _) = csms.finish(1).await;
        assert!(
            failure(&report).contains("NotifyPeriodicEventStream"),
            "{report}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lost_boot_history_fails_the_check() {
    timeout(WAIT, async {
        let csms = Listener::start(Protocol::V21, REJECTED, &["--history-cap", "1"]).await;
        let mut socket = connect(&csms).await;
        boot(&mut socket, "first").await;
        let (report, _) = csms.finish(1).await;
        assert!(failure(&report).contains("history"), "{report}");
    })
    .await
    .unwrap();
}
