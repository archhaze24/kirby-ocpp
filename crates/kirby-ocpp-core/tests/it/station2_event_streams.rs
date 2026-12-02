//! OCPP 2.1 periodic event streams for hardwired monitors (N11.FR.03, N12-N15) over the
//! station's WebSocket: opening, flushing by values and by interval as SEND messages,
//! adjusting, listing, closing, the `NotifyEvent` fallback and the offline buffer.

use std::path::Path;
use std::sync::Arc;

use kirby_ocpp_core::error::StationError;
use kirby_ocpp_core::ocpp::v2::types::{Component, Variable};
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use kirby_ocpp_core::scenario::Scenario;
use kirby_ocpp_core::{Command2, Outcome2, Station2, Station2Handle, SystemClock};
use kirby_ocpp_testkit::{MockCsms, Reply};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_persistence::config;
use super::station2_support::{STEP, wait_booted, wait_snapshot};
use super::station2_transactions::{call, stop};
use super::station21::v21_csms;

const STREAM: &str = "NotifyPeriodicEventStream";

async fn csms() -> MockCsms {
    let csms = v21_csms().await;
    csms.respond("OpenPeriodicEventStream", |_| {
        Reply::Result(json!({"status": "Accepted"}))
    });
    csms.respond("ClosePeriodicEventStream", |_| Reply::Result(json!({})));
    csms
}

async fn boot(csms: &MockCsms, dir: &Path, protocol: Protocol) -> (Station2Handle, JoinHandle<()>) {
    let mut config = config(csms, dir);
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    timeout(STEP, station.connect())
        .await
        .expect("connect in time")
        .expect("connect");
    wait_booted(&station).await;
    (station, task)
}

fn open(sample_s: u32, interval: Option<u32>, values: Option<u32>) -> Command2 {
    Command2::OpenEventStream {
        component: Component {
            evse: None,
            name: "ChargingStation".to_owned(),
            instance: None,
            custom_data: None,
        },
        variable: Variable {
            name: "AvailabilityState".to_owned(),
            instance: None,
            custom_data: None,
        },
        sample_s,
        interval,
        values,
    }
}

async fn send(station: &Station2Handle, command: Command2) -> Result<Outcome2, StationError> {
    timeout(STEP, station.send(command))
        .await
        .expect("the command completes")
}

fn payload_of(outcome: Result<Outcome2, StationError>) -> Value {
    match outcome {
        Ok(Outcome2::Response { payload }) => payload,
        other => panic!("expected a response, got {other:?}"),
    }
}

/// The frames the CSMS received, parsed.
fn frames(csms: &MockCsms) -> Vec<Value> {
    csms.received_frames()
        .iter()
        .filter_map(|frame| serde_json::from_str(&frame.text).ok())
        .collect()
}

/// The payloads of the SEND messages of stream `id`, oldest first; each is checked against
/// the 2.1 schema.
fn stream_messages(csms: &MockCsms, id: u32) -> Vec<Value> {
    let registry = SchemaRegistry::for_protocol(Protocol::V21).expect("schemas");
    frames(csms)
        .into_iter()
        .filter(|frame| frame[0] == 6 && frame[2] == STREAM && frame[3]["id"] == id)
        .map(|frame| {
            registry
                .validate_send(STREAM, &frame[3])
                .expect("a valid SEND");
            frame[3].clone()
        })
        .collect()
}

/// Waits until the CSMS received a SEND of stream `id` after frame `mark`.
async fn wait_message(csms: &MockCsms, mark: usize, id: u32) -> Value {
    let frame = csms
        .wait_for_frame_after(
            mark,
            |text| {
                serde_json::from_str::<Value>(text)
                    .is_ok_and(|frame| frame[0] == 6 && frame[2] == STREAM && frame[3]["id"] == id)
            },
            STEP,
        )
        .await
        .unwrap_or_else(|error| panic!("no {STREAM} of stream {id}: {error}"));
    let frame: Value = serde_json::from_str(&frame.text).expect("JSON");
    frame[3].clone()
}

#[tokio::test]
async fn a_stream_opens_and_flushes_at_values() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let mark = csms.frame_mark();
    let answer = payload_of(send(&station, open(1, None, Some(2))).await);
    assert_eq!(
        answer,
        json!({"status": "Accepted", "id": 1, "variableMonitoringId": 1})
    );
    let request = csms
        .wait_for_call_after(0, "OpenPeriodicEventStream", |_| true, STEP)
        .await
        .expect("OpenPeriodicEventStream");
    assert_eq!(
        request,
        json!({"constantStreamData": {"id": 1, "variableMonitoringId": 1, "params": {"values": 2}}})
    );
    // N15.FR.08/09/04: two values, the first at offset 0, nothing pending.
    let message = wait_message(&csms, mark, 1).await;
    let data = message["data"].as_array().expect("data");
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["t"], 0.0);
    assert!(data[1]["t"].as_f64().unwrap_or_default() > 0.5);
    assert_eq!(data[0]["v"], "Available");
    assert_eq!(message["pending"], 0);
    let snapshot = wait_snapshot(&station, "an open stream", |s| {
        s.event_streams
            .first()
            .is_some_and(|view| view.state == "open")
    })
    .await;
    assert_eq!(snapshot.event_streams[0].variable, "AvailabilityState");
    // A second stream gets the next ids.
    let answer = payload_of(send(&station, open(5, Some(60), None)).await);
    assert_eq!(
        (answer["id"].clone(), answer["variableMonitoringId"].clone()),
        (json!(2), json!(2))
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn a_stream_flushes_every_interval() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let mark = csms.frame_mark();
    payload_of(send(&station, open(1, Some(1), None)).await);
    // N15.FR.06: whatever is buffered goes out after `interval` seconds.
    let message = wait_message(&csms, mark, 1).await;
    assert_ne!(message["data"].as_array().expect("data").len(), 0);
    assert_eq!(message["pending"], 0);
    stop(&station, task).await;
}

#[tokio::test]
async fn get_lists_open_streams_and_adjust_follows_n14() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    // N12.FR.01 with no stream: the list is left out.
    let answer = call(&csms, "GetPeriodicEventStream", json!({})).await;
    assert_eq!(answer, json!({}));
    payload_of(send(&station, open(60, Some(10), Some(30))).await);
    payload_of(send(&station, open(60, Some(10), Some(30))).await);
    let answer = call(&csms, "GetPeriodicEventStream", json!({})).await;
    assert_eq!(
        answer["constantStreamData"],
        json!([
            {"id": 1, "variableMonitoringId": 1, "params": {"interval": 10, "values": 30}},
            {"id": 2, "variableMonitoringId": 2, "params": {"interval": 10, "values": 30}},
        ])
    );
    let adjust = |id: u32, params: Value| {
        call(
            &csms,
            "AdjustPeriodicEventStream",
            json!({"id": id, "params": params}),
        )
    };
    let answer = adjust(9, json!({"interval": 15})).await;
    assert_eq!(answer["status"], "Rejected");
    assert_eq!(answer["statusInfo"]["reasonCode"], "NotFound");
    assert_eq!(adjust(1, json!({})).await["status"], "Rejected");
    assert_eq!(
        adjust(1, json!({"values": 5000})).await["status"],
        "Rejected"
    );
    assert_eq!(
        adjust(1, json!({"interval": 0, "values": 0})).await["status"],
        "Rejected"
    );
    // N14.FR.03; a field left out keeps its value.
    assert_eq!(
        adjust(1, json!({"interval": 15})).await["status"],
        "Accepted"
    );
    let answer = call(&csms, "GetPeriodicEventStream", json!({})).await;
    assert_eq!(
        answer["constantStreamData"][0]["params"],
        json!({"interval": 15, "values": 30})
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn close_flushes_first_then_the_monitor_reports_with_notify_event() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    payload_of(send(&station, open(1, Some(3600), Some(1000))).await);
    wait_snapshot(&station, "two buffered values", |s| {
        s.event_streams
            .first()
            .is_some_and(|view| view.buffered >= 2)
    })
    .await;
    let outcome = send(
        &station,
        Command2::CloseEventStream {
            id: 1,
            remove_monitor: false,
        },
    )
    .await;
    assert_eq!(payload_of(outcome), json!({}));
    // N13.FR.03: the buffered values go out before ClosePeriodicEventStream.
    let frames = frames(&csms);
    let send_at = frames
        .iter()
        .position(|frame| frame[0] == 6 && frame[2] == STREAM)
        .expect("the buffered values were sent");
    let close_at = frames
        .iter()
        .position(|frame| frame[0] == 2 && frame[2] == "ClosePeriodicEventStream")
        .expect("ClosePeriodicEventStream");
    assert!(send_at < close_at);
    assert!(
        stream_messages(&csms, 1)[0]["data"]
            .as_array()
            .expect("data")
            .len()
            >= 2
    );
    assert_eq!(frames[close_at][3], json!({"id": 1}));
    // N13.FR.04: the monitor goes on with NotifyEvent.
    wait_snapshot(&station, "the monitor", |s| {
        s.event_streams
            .first()
            .is_some_and(|view| view.state == "monitor")
    })
    .await;
    let event = csms
        .wait_for_call_after(
            0,
            "NotifyEvent",
            |p| p["eventData"][0]["trigger"] == "Periodic",
            STEP,
        )
        .await
        .expect("a periodic NotifyEvent");
    let data = &event["eventData"][0];
    assert_eq!(data["eventNotificationType"], "HardWiredMonitor");
    assert_eq!(data["variableMonitoringId"], 1);
    assert_eq!(data["variable"]["name"], "AvailabilityState");
    // The stream is no longer listed; closing it again needs remove_monitor.
    let answer = call(&csms, "GetPeriodicEventStream", json!({})).await;
    assert_eq!(answer, json!({}));
    let refused = send(
        &station,
        Command2::CloseEventStream {
            id: 1,
            remove_monitor: false,
        },
    )
    .await;
    assert!(
        matches!(refused, Err(StationError::InvalidState { .. })),
        "{refused:?}"
    );
    let removed = send(
        &station,
        Command2::CloseEventStream {
            id: 1,
            remove_monitor: true,
        },
    )
    .await;
    assert!(matches!(removed, Ok(Outcome2::Done)), "{removed:?}");
    wait_snapshot(&station, "no monitor", |s| s.event_streams.is_empty()).await;
    let missing = send(
        &station,
        Command2::CloseEventStream {
            id: 1,
            remove_monitor: true,
        },
    )
    .await;
    assert!(
        matches!(missing, Err(StationError::InvalidArgument(_))),
        "{missing:?}"
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn a_rejected_stream_falls_back_to_notify_event() {
    let csms = csms().await;
    csms.respond("OpenPeriodicEventStream", |_| {
        Reply::Result(json!({"status": "Rejected"}))
    });
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let answer = payload_of(send(&station, open(1, Some(10), None)).await);
    assert_eq!(answer["status"], "Rejected");
    // N11.FR.07.
    let event = csms
        .wait_for_call_after(
            0,
            "NotifyEvent",
            |p| p["eventData"][0]["trigger"] == "Periodic",
            STEP,
        )
        .await
        .expect("a periodic NotifyEvent");
    assert_eq!(event["eventData"][0]["actualValue"], "Available");
    assert_eq!(
        call(&csms, "GetPeriodicEventStream", json!({})).await,
        json!({})
    );
    assert_eq!(stream_messages(&csms, 1).len(), 0);
    stop(&station, task).await;
}

#[tokio::test]
async fn values_buffered_offline_go_out_after_the_reconnect() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    payload_of(send(&station, open(1, Some(3600), Some(1000))).await);
    send(&station, Command2::Disconnect)
        .await
        .expect("disconnect");
    wait_snapshot(&station, "values buffered offline", |s| {
        s.event_streams
            .first()
            .is_some_and(|view| view.buffered >= 3)
    })
    .await;
    assert_eq!(stream_messages(&csms, 1).len(), 0);
    let mark = csms.frame_mark();
    send(&station, Command2::Connect).await.expect("connect");
    let message = wait_message(&csms, mark, 1).await;
    assert!(message["data"].as_array().expect("data").len() >= 3);
    stop(&station, task).await;
}

#[tokio::test]
async fn open_checks_its_arguments_and_needs_2_1() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let invalid = |outcome: Result<Outcome2, StationError>| {
        assert!(
            matches!(outcome, Err(StationError::InvalidArgument(_))),
            "{outcome:?}"
        );
    };
    invalid(send(&station, open(0, Some(10), None)).await);
    invalid(send(&station, open(1, Some(0), Some(0))).await);
    invalid(send(&station, open(1, None, Some(1001))).await);
    let mut unknown = open(1, Some(10), None);
    if let Command2::OpenEventStream { variable, .. } = &mut unknown {
        "NoSuchVariable".clone_into(&mut variable.name);
    }
    invalid(send(&station, unknown).await);
    let mut secret = open(1, Some(10), None);
    if let Command2::OpenEventStream {
        component,
        variable,
        ..
    } = &mut secret
    {
        "SecurityCtrlr".clone_into(&mut component.name);
        "BasicAuthPassword".clone_into(&mut variable.name);
    }
    invalid(send(&station, secret).await);
    assert_eq!(station.snapshot().event_streams.len(), 0);
    stop(&station, task).await;

    let csms = super::station2_support::v201_csms().await;
    let (station, task) = boot(&csms, dir.path(), Protocol::V201).await;
    invalid(send(&station, open(1, Some(10), None)).await);
    stop(&station, task).await;
}

#[test]
fn the_stream_steps_are_2_1_only() {
    let parse = |version: &str, body: &str| {
        Scenario::from_toml(&format!(
            "name = \"t\"\nocpp_version = \"{version}\"\n{body}"
        ))
        .map_err(|e| e.to_string())
    };
    let open = "[[steps]]\naction = \"open_event_stream\"\ncomponent = \"EVSE\"\nevse = 1\nvariable = \"Power\"\nsample_s = 5\nvalues = 10\n";
    let close = "[[steps]]\naction = \"close_event_stream\"\nid = 1\nremove_monitor = true\n";
    parse("2.1", open).expect("a 2.1 step");
    parse("2.1", close).expect("a 2.1 step");
    for body in [open, close] {
        let error = parse("2.0.1", body).expect_err("2.1 only");
        assert!(error.contains("not available for OCPP 2.0.1"), "{error}");
    }
    let bad = [
        (
            "sample_s = 5\nvalues = 10",
            "sample_s = 0\nvalues = 10",
            "`sample_s`",
        ),
        (
            "sample_s = 5\nvalues = 10",
            "sample_s = 5",
            "`interval` or `values`",
        ),
        (
            "sample_s = 5\nvalues = 10",
            "sample_s = 5\nvalues = 1001",
            "`values`",
        ),
        ("evse = 1\n", "connector = 1\n", "`connector` needs `evse`"),
    ];
    for (from, to, message) in bad {
        let error = parse("2.1", &open.replace(from, to)).expect_err(message);
        assert!(error.contains(message), "{error}");
    }
}

/// `sample_s` has no default: the parser, the step catalog and the docs table all require it.
#[test]
fn sample_s_is_required_everywhere() {
    let error = Scenario::from_toml(
        "name = \"t\"\nocpp_version = \"2.1\"\n[[steps]]\naction = \"open_event_stream\"\ncomponent = \"EVSE\"\nevse = 1\nvariable = \"Power\"\nvalues = 10\n",
    )
    .expect_err("no sample_s")
    .to_string();
    assert!(error.contains("missing field `sample_s`"), "{error}");
    let catalog = kirby_ocpp_core::control::steps::find(Protocol::V21, "open_event_stream")
        .expect("in the catalog");
    let field = catalog
        .fields
        .iter()
        .find(|field| field.name == "sample_s")
        .expect("a sample_s field");
    assert!(field.required);
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/scenarios.md");
    let text = std::fs::read_to_string(docs).expect("docs page");
    let row = text
        .lines()
        .find(|line| line.starts_with("| `open_event_stream` (2.1) |"))
        .expect("the step row");
    let keys = row.split(" | ").nth(1).expect("the keys column");
    let (required, optional) = keys.split_once("optional:").expect("an optional part");
    assert!(required.contains("required:") && required.contains("`sample_s`"));
    assert!(!optional.contains("`sample_s`"), "{row}");
}

/// `expect_call` matches the SEND `NotifyPeriodicEventStream` like a CALL, and `capture`
/// reads its payload.
#[tokio::test]
async fn a_scenario_checks_the_stream_messages_with_expect_call() {
    let csms = csms().await;
    let dir = tempfile::tempdir().unwrap();
    let (station, task) = boot(&csms, dir.path(), Protocol::V21).await;
    let scenario = Scenario::from_toml(
        r#"
name = "stream"
ocpp_version = "2.1"

[[steps]]
action = "open_event_stream"
component = "ChargingStation"
variable = "AvailabilityState"
sample_s = 1
values = 2

[[steps]]
action = "expect_call"
call = "NotifyPeriodicEventStream"
direction = "out"
match = { id = 1, pending = 0 }
capture = { first = "/data/0/v" }
"#,
    )
    .expect("the scenario loads");
    let report = timeout(
        STEP,
        kirby_ocpp_core::scenario::run_scenario(
            &station,
            &scenario,
            &kirby_ocpp_core::scenario::CancelToken::new(),
            None,
        ),
    )
    .await
    .expect("the scenario ends");
    assert_eq!(
        report.status,
        kirby_ocpp_core::scenario::RunStatus::Passed,
        "{report:?}"
    );
    stop(&station, task).await;
}
