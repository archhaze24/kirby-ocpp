//! Ticketed commands: a command whose answer waits on a CALL runs only once the CALL queue is
//! idle, and a caller that gives up before that withdraws it.

use std::future::{Future, poll_fn};
use std::sync::Arc;
use std::task::Poll;

use chrono::Utc;
use kirby_ocpp_core::config::ReconnectConfig;
use kirby_ocpp_core::ids::ConnectorId;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::types::ConnectorStatus;
use kirby_ocpp_core::ocpp::v2::types::IdTokenType;
use kirby_ocpp_core::station::{Command, Outcome};
use kirby_ocpp_core::{
    Command2, CommandState, CommandTicket, ManualClock, Station2, Station2Handle, StationConfig,
};
use kirby_ocpp_testkit::{CsmsOptions, Fault, MockCsms, SubprotocolPolicy};
use serde_json::json;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::station_support::{Rig, STEP, tag, wait_state};

/// Long enough that a held CALL never times out during a test.
const HELD_CALL_TIMEOUT_MS: u64 = 15_000;

/// A ticketed command running in its own task. Its future is polled once (which queues the
/// command on the station) before [`spawn_ticketed`] returns; `give_up` drops it.
struct Running<T> {
    give_up: Option<oneshot::Sender<()>>,
    task: JoinHandle<Option<T>>,
}

async fn spawn_ticketed<T, F>(future: F) -> Running<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (queued_tx, queued_rx) = oneshot::channel();
    let (give_up, dropped) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let mut future = std::pin::pin!(future);
        let first = poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await;
        let _ = queued_tx.send(());
        if let Poll::Ready(out) = first {
            return Some(out);
        }
        tokio::select! {
            out = &mut future => Some(out),
            _ = dropped => None,
        }
    });
    timeout(STEP, queued_rx)
        .await
        .expect("the command is queued")
        .expect("the task runs");
    Running {
        give_up: Some(give_up),
        task,
    }
}

impl<T> Running<T> {
    /// Drops the command's future and waits until it is gone.
    async fn drop_future(mut self) {
        if let Some(give_up) = self.give_up.take() {
            let _ = give_up.send(());
        }
        let out = timeout(STEP, self.task)
            .await
            .expect("the task ends")
            .expect("the task does not panic");
        assert!(out.is_none(), "the command completed before it was dropped");
    }

    /// Waits for the command's answer.
    async fn answer(self) -> T {
        timeout(STEP, self.task)
            .await
            .expect("the command completes")
            .expect("the task does not panic")
            .expect("the command was not dropped")
    }
}

fn start_tx() -> Command {
    Command::StartTransaction {
        connector: ConnectorId::new(1),
        id_tag: tag("TICKET"),
    }
}

async fn rig_with_held_calls() -> Rig {
    let mut rig = Rig::with(CsmsOptions::default(), |config| {
        config.with_call_timeout_ms(HELD_CALL_TIMEOUT_MS)
    })
    .await;
    rig.connect_booted().await;
    rig
}

/// Holds a Heartbeat on the wire: the CSMS saw it and does not answer yet.
async fn hold_heartbeat(rig: &Rig) -> (usize, JoinHandle<()>) {
    rig.csms.inject(Fault::silence("Heartbeat").times(1));
    let mark = rig.csms.mark();
    let station = rig.station.clone();
    let held = tokio::spawn(async move {
        station.send(Command::Heartbeat).await.expect("heartbeat");
    });
    rig.csms
        .wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
        .await
        .expect("the held Heartbeat");
    (mark, held)
}

async fn release_heartbeat(csms: &MockCsms, mark: usize, held: JoinHandle<()>) {
    csms.send_delayed_result(
        mark,
        "Heartbeat",
        json!({"currentTime": Utc::now().to_rfc3339()}),
        std::time::Duration::ZERO,
        STEP,
    )
    .await
    .expect("answer the held Heartbeat");
    timeout(STEP, held)
        .await
        .expect("the held Heartbeat completes")
        .expect("task");
}

#[tokio::test]
async fn a_withdrawn_1_6_command_never_runs() {
    let mut rig = rig_with_held_calls().await;
    let (mark, held) = hold_heartbeat(&rig).await;

    let ticket = CommandTicket::new();
    let station = rig.station.clone();
    let caller = ticket.clone();
    let running =
        spawn_ticketed(async move { station.send_ticketed(start_tx(), &caller).await }).await;
    // A command queued after the ticketed one: once it is answered, the station took both.
    rig.send(Command::ClearScriptedReplies).await;
    assert_eq!(
        ticket.state(),
        CommandState::Waiting,
        "it waits for its slot"
    );
    running.drop_future().await;
    assert_eq!(ticket.state(), CommandState::Withdrawn);

    release_heartbeat(&rig.csms, mark, held).await;
    rig.observed
        .wait_log("start_transaction withdrawn: its request ended before it was sent")
        .await;
    // The queue moved on past the withdrawn command.
    let after = rig.csms.mark();
    rig.send(Command::Heartbeat).await;
    rig.csms
        .wait_for_call_after(after, "Heartbeat", |_| true, STEP)
        .await
        .expect("the next Heartbeat");

    for action in ["StartTransaction", "Authorize", "StatusNotification"] {
        rig.assert_no_calls(action, mark);
    }
    let connector = rig
        .station
        .snapshot()
        .connector(ConnectorId::new(1))
        .cloned()
        .expect("connector 1");
    assert_eq!(connector.status, ConnectorStatus::Available);
    assert!(connector.transaction.is_idle(), "{connector:?}");
    assert!(!connector.ev_connected, "{connector:?}");
    rig.shutdown().await;
}

#[tokio::test]
async fn a_started_1_6_command_completes_after_its_caller_gave_up() {
    let rig = rig_with_held_calls().await;
    rig.csms.inject(Fault::silence("StartTransaction").times(1));
    let mark = rig.csms.mark();

    let ticket = CommandTicket::new();
    let station = rig.station.clone();
    let caller = ticket.clone();
    let running =
        spawn_ticketed(async move { station.send_ticketed(start_tx(), &caller).await }).await;
    rig.csms
        .wait_for_call_after(mark, "StartTransaction", |_| true, STEP)
        .await
        .expect("StartTransaction on the wire");
    running.drop_future().await;
    assert_eq!(ticket.state(), CommandState::Started);

    rig.csms
        .send_delayed_result(
            mark,
            "StartTransaction",
            json!({"transactionId": 7, "idTagInfo": {"status": "Accepted"}}),
            std::time::Duration::ZERO,
            STEP,
        )
        .await
        .expect("answer StartTransaction");
    wait_state(&rig.station, "the transaction runs", |s| {
        s.connector(ConnectorId::new(1))
            .is_some_and(|c| c.transaction.tx_id() == Some(kirby_ocpp_core::ids::TxId::Csms(7)))
    })
    .await;
    rig.shutdown().await;
}

#[tokio::test]
async fn a_deferred_1_6_command_runs_offline_when_the_link_drops() {
    let rig = rig_with_held_calls().await;
    rig.cfg("LocalAuthorizeOffline", "true").await;
    rig.cfg("AllowOfflineTxForUnknownId", "true").await;
    let (mark, held) = hold_heartbeat(&rig).await;

    let ticket = CommandTicket::new();
    let station = rig.station.clone();
    let caller = ticket.clone();
    let running =
        spawn_ticketed(async move { station.send_ticketed(start_tx(), &caller).await }).await;
    rig.send(Command::ClearScriptedReplies).await;
    assert_eq!(ticket.state(), CommandState::Waiting);

    rig.csms.drop_connection().expect("drop the link");
    let answer = running.answer().await;
    assert_eq!(ticket.state(), CommandState::Started);
    match answer {
        Ok(Outcome::TransactionStarted { tx_id, .. }) => {
            assert!(tx_id.is_local(), "an offline start: {tx_id:?}");
        }
        other => panic!("expected an offline start, got {other:?}"),
    }
    let _ = timeout(STEP, held).await.expect("the held Heartbeat fails");
    rig.assert_no_calls("StartTransaction", mark);
    rig.shutdown().await;
}

#[tokio::test]
async fn only_commands_that_ran_are_recorded() {
    use kirby_ocpp_core::recording::{RecordOptions, Role};

    let csms = MockCsms::start(CsmsOptions::default())
        .await
        .expect("mock CSMS starts");
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("session.jsonl");
    let (sink, guard) = kirby_ocpp_core::recording::start(
        &path,
        "1.6",
        Role::Emulator,
        "CP-REC",
        &RecordOptions::default(),
    )
    .expect("the recording starts");
    let config = crate::station_support::test_config(csms.url(), &dir)
        .with_call_timeout_ms(HELD_CALL_TIMEOUT_MS);
    let (station, join) = kirby_ocpp_core::Station::spawn_recorded(
        config,
        Arc::new(ManualClock::new(crate::station_support::t0())),
        Some(sink),
    );
    station.connect().await.expect("connect");
    wait_state(&station, "an accepted boot", |s| {
        s.registration == Some(kirby_ocpp_core::ocpp::types::RegistrationStatus::Accepted)
    })
    .await;

    csms.inject(Fault::silence("Heartbeat").times(1));
    let mark = csms.mark();
    let held = {
        let station = station.clone();
        tokio::spawn(async move {
            let _ = station.send(Command::Heartbeat).await;
        })
    };
    csms.wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
        .await
        .expect("the held Heartbeat");
    let ticket = CommandTicket::new();
    let caller = ticket.clone();
    let running = {
        let station = station.clone();
        spawn_ticketed(async move { station.send_ticketed(start_tx(), &caller).await }).await
    };
    let _ = station.send(Command::ClearScriptedReplies).await;
    running.drop_future().await;
    assert_eq!(ticket.state(), CommandState::Withdrawn);
    release_heartbeat(&csms, mark, held).await;

    // A ticketed command that runs is recorded.
    let ran = CommandTicket::new();
    station
        .send_ticketed(
            Command::DataTransfer {
                vendor_id: "acme".to_owned(),
                message_id: None,
                data: None,
            },
            &ran,
        )
        .await
        .expect("data transfer");
    assert_eq!(ran.state(), CommandState::Started);
    station.shutdown().await.expect("shutdown");
    timeout(STEP, join)
        .await
        .expect("actor ends")
        .expect("task");
    assert_eq!(guard.finish().incomplete, None);

    let commands: Vec<String> = std::fs::read_to_string(&path)
        .expect("the recording")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("a JSON line"))
        .filter(|line| line["type"] == "command")
        .map(|line| {
            line["command"]["command"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert!(
        commands.iter().any(|command| command == "data_transfer"),
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|command| command == "start_transaction"),
        "{commands:?}"
    );
    csms.shutdown().await;
}

// ---- OCPP 2.0.1 ------------------------------------------------------------------------

async fn v201_rig() -> (MockCsms, Station2Handle, JoinHandle<()>) {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .expect("mock CSMS starts");
    let mut config = StationConfig::new(csms.url())
        .with_connectors(2)
        .with_call_timeout_ms(HELD_CALL_TIMEOUT_MS)
        .with_heartbeat_interval_secs(3_600)
        .with_reconnect(ReconnectConfig {
            enabled: true,
            initial_delay_ms: 30,
            max_delay_ms: 100,
            max_attempts: 0,
        })
        .without_persistence();
    config.ws_ping_interval_secs = 0;
    Protocol::V201
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V201;
    let (station, join) = Station2::spawn(config, Arc::new(ManualClock::new(Utc::now())));
    station.connect().await.expect("connect");
    crate::station2_support::wait_booted(&station).await;
    (csms, station, join)
}

fn present_token() -> Command2 {
    Command2::PresentToken {
        evse: Some(1),
        id_token: "TICKET".to_owned(),
        token_type: IdTokenType::Iso14443,
    }
}

async fn shutdown_v201(csms: MockCsms, station: Station2Handle, join: JoinHandle<()>) {
    station.shutdown().await.expect("shutdown");
    timeout(STEP, join)
        .await
        .expect("the actor ends")
        .expect("task");
    csms.shutdown().await;
}

#[tokio::test]
async fn a_withdrawn_2_0_1_command_never_runs() {
    let (csms, station, join) = v201_rig().await;
    csms.inject(Fault::silence("Heartbeat").times(1));
    let mark = csms.mark();
    let held = {
        let station = station.clone();
        tokio::spawn(async move {
            let _ = station.send(Command2::Heartbeat).await;
        })
    };
    csms.wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
        .await
        .expect("the held Heartbeat");
    // CALLs queued before the held Heartbeat (the boot burst) went out before it.
    let check_from = csms.mark();

    let ticket = CommandTicket::new();
    let caller = ticket.clone();
    let running = {
        let station = station.clone();
        spawn_ticketed(async move { station.send_ticketed(present_token(), &caller).await }).await
    };
    let _ = station.send(Command2::ClearScriptedReplies).await;
    assert_eq!(ticket.state(), CommandState::Waiting);
    running.drop_future().await;
    assert_eq!(ticket.state(), CommandState::Withdrawn);

    csms.send_delayed_result(
        mark,
        "Heartbeat",
        json!({"currentTime": Utc::now().to_rfc3339()}),
        std::time::Duration::ZERO,
        STEP,
    )
    .await
    .expect("answer the held Heartbeat");
    timeout(STEP, held).await.expect("heartbeat").expect("task");
    let after = csms.mark();
    let _ = station.send(Command2::Heartbeat).await;
    csms.wait_for_call_after(after, "Heartbeat", |_| true, STEP)
        .await
        .expect("the next Heartbeat");

    let calls: Vec<String> = csms
        .calls_since(check_from)
        .into_iter()
        .map(|call| call.action)
        .collect();
    for action in ["Authorize", "TransactionEvent", "StatusNotification"] {
        assert!(
            !calls.iter().any(|call| call == action),
            "{action} went out: {calls:?}"
        );
    }
    assert!(
        station
            .snapshot()
            .evse(1)
            .is_some_and(|evse| evse.transaction.is_none())
    );
    shutdown_v201(csms, station, join).await;
}

#[tokio::test]
async fn a_deferred_2_0_1_command_runs_offline_when_the_link_drops() {
    let (csms, station, join) = v201_rig().await;
    csms.inject(Fault::silence("Heartbeat").times(1));
    let mark = csms.mark();
    let held = {
        let station = station.clone();
        tokio::spawn(async move {
            let _ = station.send(Command2::Heartbeat).await;
        })
    };
    csms.wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
        .await
        .expect("the held Heartbeat");

    let ticket = CommandTicket::new();
    let caller = ticket.clone();
    let running = {
        let station = station.clone();
        spawn_ticketed(async move {
            station
                .send_ticketed(
                    Command2::SendRaw {
                        action: "DataTransfer".to_owned(),
                        payload: json!({"vendorId": "acme"}),
                        validate: true,
                    },
                    &caller,
                )
                .await
        })
        .await
    };
    // A command queued after the ticketed one: once it is answered, the station took both.
    let _ = station.send(Command2::ClearScriptedReplies).await;
    assert_eq!(ticket.state(), CommandState::Waiting);

    csms.drop_connection().expect("drop the link");
    let answer = running.answer().await;
    assert_eq!(ticket.state(), CommandState::Started);
    assert!(
        matches!(answer, Err(kirby_ocpp_core::StationError::NotConnected)),
        "a command given offline: {answer:?}"
    );
    let _ = timeout(STEP, held).await.expect("the held Heartbeat fails");
    assert!(
        !csms
            .calls_since(mark)
            .iter()
            .any(|call| call.action == "DataTransfer"),
        "the command ran offline, it never reaches the CSMS"
    );
    shutdown_v201(csms, station, join).await;
}

#[tokio::test]
async fn a_started_2_0_1_command_completes_after_its_caller_gave_up() {
    let (csms, station, join) = v201_rig().await;
    station
        .send(Command2::PlugIn { evse: 1 })
        .await
        .expect("plug in");
    csms.inject(Fault::silence("Authorize").times(1));
    let mark = csms.mark();

    let ticket = CommandTicket::new();
    let caller = ticket.clone();
    let running = {
        let station = station.clone();
        spawn_ticketed(async move { station.send_ticketed(present_token(), &caller).await }).await
    };
    csms.wait_for_call_after(mark, "Authorize", |_| true, STEP)
        .await
        .expect("Authorize on the wire");
    running.drop_future().await;
    assert_eq!(ticket.state(), CommandState::Started);

    csms.send_delayed_result(
        mark,
        "Authorize",
        json!({"idTokenInfo": {"status": "Accepted"}}),
        std::time::Duration::ZERO,
        STEP,
    )
    .await
    .expect("answer Authorize");
    crate::station2_support::wait_snapshot(&station, "a transaction on EVSE 1", |s| {
        s.evse(1).is_some_and(|e| e.transaction.is_some())
    })
    .await;
    shutdown_v201(csms, station, join).await;
}
