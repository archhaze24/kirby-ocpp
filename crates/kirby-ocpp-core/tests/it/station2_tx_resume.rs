//! OCPP 2.1 transaction resumption after process restart (E17) and remote reset (B13).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Duration, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::RegistrationStatus;
use kirby_ocpp_core::ocpp::v2::types::{ChargingState, IdTokenType};
use kirby_ocpp_core::station2::{SettlementOutcome, SocketCable, TransactionLimit2};
use kirby_ocpp_core::{
    Clock, Command2, CommandTicket, ManualClock, Outcome2, Station2, Station2Handle, StationError,
};
use kirby_ocpp_testkit::{Fault, MockCsms, Reply};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::station2_persistence::{config, loaded2, store};
use crate::station2_remote::Rig;
use crate::station2_support::{STEP, v201_csms, wait_booted, wait_snapshot};
use crate::station2_transactions::{call, set_variables, stop};
use crate::station21::v21_csms;

const TIMEOUT: &str = "TxResumptionTimeout";
const ALLOW_ENERGY: &str = "TxAllowEnergyTransferResumption";

async fn boot(
    csms: &MockCsms,
    protocol: Protocol,
    dir: &Path,
    clock: &ManualClock,
) -> (Station2Handle, JoinHandle<()>) {
    let mut config = config(csms, dir).with_heartbeat_interval_secs(3600);
    config.protocol = protocol;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    let (station, task) = Station2::spawn(config, Arc::new(clock.clone()));
    station.connect().await.expect("connect");
    wait_booted(&station).await;
    (station, task)
}

async fn settings(csms: &MockCsms, resume: bool, allow_energy: bool) {
    if resume {
        set_variables(csms, &[("TxCtrlr", TIMEOUT, None, "60")]).await;
    }
    if !allow_energy {
        set_variables(csms, &[("TxCtrlr", ALLOW_ENERGY, None, "false")]).await;
    }
}

async fn tx_event(csms: &MockCsms, mark: usize, trigger: &str) -> Value {
    csms.wait_for_call_after(
        mark,
        "TransactionEvent",
        |payload| payload["triggerReason"] == trigger,
        STEP,
    )
    .await
    .unwrap_or_else(|error| panic!("{trigger}: {error}"))
}

async fn start_tx(csms: &MockCsms, station: &Station2Handle, plug_in: bool) {
    if plug_in {
        station
            .send(Command2::PlugIn { evse: 1 })
            .await
            .expect("plug in");
    }
    station
        .send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG-1".to_owned(),
            token_type: IdTokenType::Local,
        })
        .await
        .expect("present token");
    if plug_in {
        tx_event(csms, 0, "ChargingStateChanged").await;
    } else {
        tx_event(csms, 0, "Authorized").await;
    }
}

fn assert_updated(event: &Value, state: &str) {
    assert_eq!(event["eventType"], "Updated");
    assert_eq!(event["transactionInfo"]["chargingState"], state);
}

fn assert_no_ended(csms: &MockCsms) {
    assert!(
        csms.received()
            .iter()
            .filter(|call| call.action == "TransactionEvent")
            .all(|call| call.payload["eventType"] != "Ended")
    );
}

async fn assert_energy(csms: &MockCsms, station: &Station2Handle, mark: usize, baseline: u64) {
    tx_event(csms, mark, "MeterValuePeriodic").await;
    wait_snapshot(station, "the meter register to increase", |snapshot| {
        snapshot
            .evse(1)
            .is_some_and(|evse| evse.meter_wh > baseline)
    })
    .await;
}

fn assert_power_events(csms: &MockCsms, mark: usize, id: &Value, restored: chrono::DateTime<Utc>) {
    let calls = csms.calls_since(mark);
    let events: Vec<_> = calls
        .iter()
        .filter(|call| {
            matches!(
                call.action.as_str(),
                "SecurityEventNotification" | "NotifyEvent"
            ) || (call.action == "TransactionEvent" && call.payload["triggerReason"] == "TxResumed")
        })
        .collect();
    assert_eq!(
        events
            .iter()
            .take(4)
            .map(|call| call.action.as_str())
            .collect::<Vec<_>>(),
        [
            "SecurityEventNotification",
            "NotifyEvent",
            "NotifyEvent",
            "TransactionEvent"
        ]
    );
    assert_eq!(events[0].payload["type"], "StartupOfTheDevice");
    assert_eq!(events[3].payload["triggerReason"], "TxResumed");
    for (call, value, timestamp) in [
        (events[1], "true", restored - Duration::seconds(60)),
        (events[2], "false", restored),
    ] {
        let data = &call.payload["eventData"][0];
        assert_eq!(data["timestamp"], json!(timestamp));
        assert_eq!(data["component"]["name"], "ElectricalFeed");
        assert_eq!(data["variable"]["name"], "Problem");
        assert_eq!(data["eventNotificationType"], "HardWiredNotification");
        assert_eq!(data["trigger"], "Delta");
        assert_eq!(data["severity"], 3);
        assert_eq!(data["actualValue"], value);
        assert_eq!(data["transactionId"], *id);
    }
    assert_ne!(
        events[1].payload["eventData"][0]["eventId"],
        events[2].payload["eventData"][0]["eventId"]
    );
}

#[tokio::test]
async fn power_cycle_restores_without_files_and_keeps_the_cable_after_expiry() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let mut config = config(&csms, dir.path()).with_heartbeat_interval_secs(3600);
    config.protocol = Protocol::V21;
    config
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.persist = false;
    let (station, task) = Station2::spawn(config, Arc::new(clock.clone()));
    station.connect().await.unwrap();
    wait_booted(&station).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    let charging = tx_event(&csms, 0, "ChargingStateChanged").await;
    let mut seq = charging["seqNo"].as_i64().unwrap();
    for (outage, trigger) in [(60, "TxResumed"), (61, "AbnormalCondition")] {
        timeout(STEP, station.send(Command2::PowerOff))
            .await
            .unwrap()
            .unwrap();
        assert!(station.snapshot().powered_off);
        assert!(!station.snapshot().booted());
        let mark = csms.mark();
        assert!(station.connect().await.is_err());
        clock.advance(Duration::seconds(outage));
        timeout(STEP, station.send(Command2::PowerOn))
            .await
            .unwrap()
            .unwrap();
        let event = tx_event(&csms, mark, trigger).await;
        assert!(!station.snapshot().powered_off);
        assert_eq!(
            event["transactionInfo"]["transactionId"],
            charging["transactionInfo"]["transactionId"]
        );
        assert!(event["seqNo"].as_i64().unwrap() > seq);
        seq = event["seqNo"].as_i64().unwrap();
        if trigger == "TxResumed" {
            assert_updated(&event, "Charging");
        } else {
            assert_eq!(event["eventType"], "Ended");
            assert_eq!(event["transactionInfo"]["stoppedReason"], "PowerLoss");
        }
        let calls = csms.calls_since(mark);
        assert_eq!(calls[0].action, "BootNotification");
        assert_eq!(calls[0].payload["reason"], "PowerUp");
        if trigger == "TxResumed" {
            assert_power_events(
                &csms,
                mark,
                &charging["transactionInfo"]["transactionId"],
                clock.now_utc(),
            );
        } else {
            assert!(calls.iter().all(|c| c.action != "NotifyEvent"));
        }
        csms.wait_for_call_after(
            mark,
            "StatusNotification",
            |p| p["evseId"] == 1 && p["connectorStatus"] == "Occupied",
            STEP,
        )
        .await
        .expect("cable remains connected");
        csms.wait_for_call_after(
            mark,
            "SecurityEventNotification",
            |p| p["type"] == "StartupOfTheDevice",
            STEP,
        )
        .await
        .expect("new startup event");
    }
    let load = station.load_stats();
    assert_eq!((load.disconnects, load.reconnects), (2, 2));
    station.send(Command2::PowerOff).await.unwrap();
    stop(&station, task).await;
    assert!(!store(dir.path()).path().exists());
}

#[tokio::test]
async fn power_event_retry_precedes_the_resumed_transaction_on_reconnect() {
    for lost in ["SecurityEventNotification", "NotifyEvent"] {
        let csms = v21_csms().await;
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(Utc::now());
        let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
        settings(&csms, true, true).await;
        start_tx(&csms, &station, true).await;
        wait_snapshot(&station, "all events delivered before power off", |s| {
            s.queued_events == 0
        })
        .await;
        timeout(STEP, station.send(Command2::PowerOff))
            .await
            .unwrap()
            .unwrap();
        let mark = csms.mark();
        csms.inject(Fault::close(lost));
        clock.advance(Duration::seconds(1));
        timeout(STEP, station.send(Command2::PowerOn))
            .await
            .unwrap()
            .unwrap();
        tx_event(&csms, mark, "TxResumed").await;
        let calls = csms.calls_since(mark);
        let last = calls
            .iter()
            .find(|call| {
                call.action == "TransactionEvent" && call.payload["triggerReason"] == "TxResumed"
            })
            .unwrap();
        assert!(
            calls
                .iter()
                .any(|call| call.action == lost && call.connection != last.connection)
        );
        let before: Vec<_> = calls
            .iter()
            .take_while(|call| call.payload["triggerReason"] != "TxResumed")
            .filter(|call| call.connection == last.connection && call.action == "NotifyEvent")
            .map(|call| {
                call.payload["eventData"][0]["actualValue"]
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(before, ["true", "false"], "connection closed on {lost}");
        stop(&station, task).await;
    }
}

#[tokio::test]
async fn power_cycle_releases_a_cable_held_by_a_pending_authorization() {
    timeout(STEP * 3, async {
        let rig = Rig::start_with_mock(v21_csms().await, Protocol::V21, "Accepted", |config| {
            config.hardware.detachable_cable = true;
        })
        .await;
        rig.set_variable("TxCtrlr", "TxStartPoint", "ParkingBayOccupancy")
            .await;
        rig.send(Command2::PlugIn { evse: 1 }).await;
        rig.send(Command2::PresentToken {
            evse: Some(1),
            id_token: "PENDING".to_owned(),
            token_type: IdTokenType::Central,
        })
        .await;
        wait_snapshot(&rig.station, "cable held for a pending token", |s| {
            let evse = &s.evses[0];
            evse.pending_authorization.is_some()
                && evse.connectors[0].socket_cable == Some(SocketCable::Locked)
        })
        .await;
        rig.send(Command2::PowerOff).await;
        rig.send(Command2::PowerOn).await;
        wait_booted(&rig.station).await;
        let snapshot = rig.station.snapshot();
        let evse = &snapshot.evses[0];
        assert!(evse.pending_authorization.is_none());
        assert!(evse.transaction.is_none());
        assert!(evse.connectors[0].ev_connected);
        assert_eq!(evse.connectors[0].socket_cable, Some(SocketCable::Unlocked));
        rig.send(Command2::UnplugStation { evse: 1 }).await;
        rig.stop().await;
    })
    .await
    .expect("power cycle completes");
}

#[tokio::test]
async fn power_cycle_keeps_the_interruption_time_when_shut_down_while_off() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, false).await;
    start_tx(&csms, &station, true).await;
    station.send(Command2::PowerOff).await.unwrap();
    clock.advance(Duration::seconds(30));
    let mark = csms.mark();
    station.send(Command2::PowerOn).await.unwrap();
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "SuspendedEVSE");

    let interrupted = clock.now_utc();
    station.send(Command2::PowerOff).await.unwrap();
    clock.advance(Duration::seconds(61));
    stop(&station, task).await;
    let saved = loaded2(store(dir.path()).load2().expect("load checkpoint"));
    assert_eq!(saved.saved_at, Some(interrupted));
    let mark = csms.mark();
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let ended = tx_event(&csms, mark, "AbnormalCondition").await;
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    stop(&station, task).await;
}

async fn interrupt_authorization(
    csms: &MockCsms,
    station: &Station2Handle,
    command: Command2,
    interruption: Command2,
) -> Result<Outcome2, StationError> {
    let mark = csms.mark();
    csms.respond("Authorize", |_| Reply::Silence);
    let sender = station.clone();
    let pending = tokio::spawn(async move { sender.send(command).await });
    csms.wait_for_call_after(mark, "Authorize", |_| true, STEP)
        .await
        .expect("authorization in flight");
    timeout(STEP, station.send(interruption))
        .await
        .unwrap()
        .unwrap();
    timeout(STEP, pending).await.unwrap().unwrap()
}

#[tokio::test]
async fn station_reset_does_not_authorize_an_unanswered_token_offline() {
    timeout(STEP * 3, async {
        let rig = Rig::new().await;
        rig.set_variable("AuthCtrlr", "OfflineTxForUnknownIdEnabled", "true")
            .await;
        rig.send(Command2::PlugIn { evse: 1 }).await;
        rig.csms.respond("Authorize", |_| Reply::Silence);
        let present = rig.send_result(Command2::PresentToken {
            evse: Some(1),
            id_token: "NEW".to_owned(),
            token_type: IdTokenType::Local,
        });
        let reset = async {
            rig.wait_calls("Authorize", 1).await;
            assert_eq!(
                rig.status_of("Reset", json!({"type": "Immediate"})).await,
                "Accepted"
            );
            rig.wait_calls("BootNotification", 2).await;
            wait_booted(&rig.station).await;
        };
        let (result, ()) = tokio::join!(present, reset);
        assert!(
            matches!(result, Err(StationError::NotConnected)),
            "{result:?}"
        );
        let snapshot = rig.station.snapshot();
        assert!(snapshot.evses[0].transaction.is_none());
        assert!(snapshot.evses[0].pending_authorization.is_none());
        assert_eq!(rig.events_of("Started"), Vec::<Value>::new());
        rig.stop().await;
    })
    .await
    .expect("reset cancels the pending Authorize");
}

#[tokio::test]
async fn power_loss_discards_pending_authorization_but_disconnect_decides_offline() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    set_variables(
        &csms,
        &[
            ("AuthCtrlr", "OfflineTxForUnknownIdEnabled", None, "true"),
            ("PaymentCtrlr", "Enabled", None, "true"),
            ("PaymentCtrlr", "AuthorizeDirectPayment", None, "true"),
        ],
    )
    .await;
    timeout(STEP, station.send(Command2::PlugIn { evse: 1 }))
        .await
        .unwrap()
        .unwrap();
    let token = Command2::PresentToken {
        evse: Some(1),
        id_token: "NEW".to_owned(),
        token_type: IdTokenType::Local,
    };
    let card = Command2::PayByCard {
        evse: Some(1),
        psp_ref: Some("TEST".to_owned()),
        details: std::collections::BTreeMap::new(),
        settlement: SettlementOutcome::Settled,
    };
    for command in [card, token.clone()] {
        let mark = csms.mark();
        let result = interrupt_authorization(&csms, &station, command, Command2::PowerOff).await;
        assert!(
            matches!(result, Err(StationError::NotConnected)),
            "authorization survived power loss: {result:?}"
        );
        assert_eq!(station.snapshot().queued_events, 0);
        assert!(station.snapshot().evse(1).unwrap().transaction.is_none());
        timeout(STEP, station.send(Command2::PowerOn))
            .await
            .unwrap()
            .unwrap();
        wait_booted(&station).await;
        assert!(station.snapshot().evse(1).unwrap().transaction.is_none());
        assert_eq!(station.snapshot().queued_events, 0);
        assert!(
            !csms
                .calls_since(mark)
                .iter()
                .any(|call| call.action == "TransactionEvent")
        );
    }
    interrupt_authorization(&csms, &station, token, Command2::Disconnect)
        .await
        .expect("disconnect allows offline authorization");
    wait_snapshot(&station, "offline transaction", |s| {
        s.evse(1).is_some_and(|evse| evse.transaction.is_some())
    })
    .await;
    stop(&station, task).await;
}

#[tokio::test]
async fn power_loss_discards_a_pending_master_pass_stop() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    csms.respond("Authorize", |_| {
        Reply::Result(json!({"idTokenInfo": {
            "status": "Accepted",
            "groupIdToken": {"idToken": "GROUP", "type": "Central"}
        }}))
    });
    start_tx(&csms, &station, true).await;
    // The starting token now needs a master pass decision before it can stop the transaction.
    set_variables(&csms, &[("AuthCtrlr", "MasterPassGroupId", None, "GROUP")]).await;
    let token = Command2::PresentToken {
        evse: Some(1),
        id_token: "TAG-1".to_owned(),
        token_type: IdTokenType::Local,
    };
    let result = interrupt_authorization(&csms, &station, token, Command2::PowerOff).await;
    assert!(
        matches!(result, Err(StationError::NotConnected)),
        "{result:?}"
    );
    let mark = csms.mark();
    timeout(STEP, station.send(Command2::PowerOn))
        .await
        .unwrap()
        .unwrap();
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "Charging");
    assert_no_ended(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn power_cycle_honors_withdrawal_and_closes_pending_calls() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert!(station.send(Command2::PowerOn).await.is_err());
    let ticket = CommandTicket::default();
    ticket.withdraw();
    assert!(
        station
            .send_ticketed(Command2::PowerOff, &ticket)
            .await
            .is_err()
    );
    assert!(station.snapshot().booted());
    csms.respond("Heartbeat", |_| Reply::Silence);
    let sender = station.clone();
    let heartbeat = tokio::spawn(async move { sender.send(Command2::Heartbeat).await });
    csms.wait_for_call("Heartbeat", STEP).await.unwrap();
    station.send(Command2::PowerOff).await.unwrap();
    assert!(timeout(STEP, heartbeat).await.unwrap().unwrap().is_err());
    assert!(station.send(Command2::PowerOff).await.is_err());
    assert!(
        station
            .send_ticketed(Command2::PowerOn, &ticket)
            .await
            .is_err()
    );
    assert!(station.snapshot().powered_off);
    station.send(Command2::PowerOn).await.unwrap();
    wait_booted(&station).await;
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_after_restart_keeps_sequence_connector_and_metering() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    station
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 1000,
        })
        .await
        .expect("nonzero start register");
    start_tx(&csms, &station, true).await;
    station
        .set_transaction_limit(
            1,
            TransactionLimit2 {
                max_time_s: Some(300),
                ..TransactionLimit2::default()
            },
        )
        .await
        .expect("set transaction limit");
    set_variables(
        &csms,
        &[("SampledDataCtrlr", "TxUpdatedInterval", None, "1")],
    )
    .await;
    clock.advance(Duration::seconds(5));
    stop(&station, task).await;
    let saved = loaded2(store(dir.path()).load2().expect("load saved state"));
    assert_eq!(saved.saved_at, Some(clock.now_utc()));
    let tx = &saved.tx.active[0];

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_updated(&resumed, "Charging");
    assert_eq!(resumed["seqNo"], tx.next_seq_no);
    assert_eq!(resumed["transactionInfo"]["transactionId"], tx.id.0);
    csms.wait_for_call_after(
        mark,
        "StatusNotification",
        |payload| payload["evseId"] == 1 && payload["connectorStatus"] == "Occupied",
        STEP,
    )
    .await
    .expect("plugged connector reported after boot");
    let baseline = station.snapshot().evse(1).expect("EVSE 1").meter_wh;
    assert_energy(&csms, &station, mark, baseline).await;
    let subsequent = csms.calls_since(mark);
    assert_eq!(subsequent[0].action, "BootNotification");
    assert_eq!(
        subsequent
            .iter()
            .filter(|call| call.payload["triggerReason"] == "TxResumed")
            .count(),
        1
    );
    assert_no_ended(&csms);
    let mark = csms.mark();
    clock.advance(Duration::seconds(300));
    assert_updated(
        &tx_event(&csms, mark, "TimeLimitReached").await,
        "SuspendedEVSE",
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_after_restart_reports_a_time_limit_expired_during_downtime() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    timeout(
        STEP,
        station.set_transaction_limit(
            1,
            TransactionLimit2 {
                max_time_s: Some(10),
                ..TransactionLimit2::default()
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    tx_event(&csms, 0, "LimitSet").await;
    stop(&station, task).await;

    clock.advance(Duration::seconds(11));
    let mark = csms.mark();
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "SuspendedEVSE");
    assert_updated(
        &tx_event(&csms, mark, "TimeLimitReached").await,
        "SuspendedEVSE",
    );
    assert_eq!(station.snapshot().evse(1).unwrap().offered_w, Some(0.0));
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_after_restart_keeps_begin_and_periodic_samples_for_ended() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    set_variables(
        &csms,
        &[
            ("SampledDataCtrlr", "TxUpdatedInterval", None, "1"),
            ("SampledDataCtrlr", "TxEndedInterval", None, "1"),
            ("SampledDataCtrlr", "TxEndedMeasurands", None, "Voltage"),
        ],
    )
    .await;
    start_tx(&csms, &station, true).await;
    csms.wait_for_call_count_after(
        0,
        "TransactionEvent",
        2,
        |event| event["triggerReason"] == "MeterValuePeriodic",
        STEP,
    )
    .await
    .expect("two periodic updates");
    stop(&station, task).await;

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    timeout(STEP, station.send(Command2::Unplug { evse: 1 }))
        .await
        .unwrap()
        .unwrap();
    let ended = csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["eventType"] == "Ended",
            STEP,
        )
        .await
        .expect("the Ended event");
    let samples = ended["meterValue"].as_array().expect("Ended samples");
    assert_eq!(
        samples[0]["sampledValue"][0]["context"],
        "Transaction.Begin"
    );
    assert!(samples.iter().any(|sample| {
        sample["sampledValue"][0]["context"] == "Sample.Periodic"
            && sample["sampledValue"][0]["measurand"] == "Voltage"
            && sample["timestamp"].as_str() < resumed["timestamp"].as_str()
    }));
    stop(&station, task).await;
}

async fn assert_power_loss(protocol: Protocol, enable: bool, downtime: i64, missing_time: bool) {
    let csms = if protocol == Protocol::V21 {
        v21_csms().await
    } else {
        v201_csms().await
    };
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, protocol, dir.path(), &clock).await;
    if protocol == Protocol::V21 {
        settings(&csms, enable, true).await;
    }
    start_tx(&csms, &station, true).await;
    stop(&station, task).await;
    if missing_time || protocol == Protocol::V201 {
        let store = store(dir.path());
        let saved = loaded2(store.load2().expect("load saved state"));
        let mut value = serde_json::to_value(saved).expect("serialize state");
        if missing_time {
            value
                .as_object_mut()
                .expect("state object")
                .remove("saved_at");
        } else {
            value["device_model"]["values"]["TxCtrlr.TxResumptionTimeout"] = json!("60");
        }
        std::fs::write(store.path(), value.to_string()).expect("write state fixture");
    }
    let mark = csms.mark();
    clock.advance(Duration::seconds(downtime));
    let (station, task) = boot(&csms, protocol, dir.path(), &clock).await;
    let ended = tx_event(&csms, mark, "AbnormalCondition").await;
    assert_eq!(ended["eventType"], "Ended");
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    assert!(
        station
            .snapshot()
            .evse(1)
            .expect("EVSE 1")
            .transaction
            .is_none()
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_tx_limit_preserves_a_fractional_start_register() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    stop(&station, task).await;

    let store = store(dir.path());
    let mut saved = loaded2(store.load2().expect("load saved state"));
    let tx = &mut saved.tx.active[0];
    tx.meter_start_wh = 100;
    tx.energy_wh = 9.5;
    tx.limit.max_energy_wh = Some(10.0);
    saved.tx.meters.insert(1, 110.25);
    store
        .save2(&saved)
        .expect("save fractional register fixture");

    let mark = csms.mark();
    clock.advance(Duration::seconds(1));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "Charging");
    assert_updated(
        &tx_event(&csms, mark, "EnergyLimitReached").await,
        "SuspendedEVSE",
    );
    stop(&station, task).await;
    let saved = loaded2(store.load2().expect("load capped register"));
    assert!((saved.tx.meters[&1] - 110.75).abs() < 1e-10);
    assert_eq!(saved.tx.active[0].energy_wh.to_bits(), 10.0_f64.to_bits());
}

#[tokio::test]
async fn resume_after_restart_expires() {
    assert_power_loss(Protocol::V21, true, 120, false).await;
}

#[tokio::test]
async fn resume_after_restart_is_disabled_by_default_and_on_2_0_1() {
    assert_power_loss(Protocol::V21, false, 10, false).await;
    assert_power_loss(Protocol::V201, true, 10, false).await;
}

#[tokio::test]
async fn resume_does_not_repeat_the_remote_start_id() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    station
        .send(Command2::PlugIn { evse: 1 })
        .await
        .expect("plug in");
    let reply = call(
        &csms,
        "RequestStartTransaction",
        json!({
            "evseId": 1,
            "idToken": {"idToken": "REMOTE", "type": "Central"},
            "remoteStartId": 42,
        }),
    )
    .await;
    assert_eq!(reply["status"], "Accepted");
    let started = tx_event(&csms, 0, "RemoteStart").await;
    assert_eq!(started["transactionInfo"]["remoteStartId"], 42);
    wait_snapshot(&station, "the remote start events to be delivered", |s| {
        s.queued_events == 0
            && s.evse(1)
                .and_then(|evse| evse.transaction.as_ref())
                .is_some_and(|tx| tx.charging_state == ChargingState::Charging)
    })
    .await;
    stop(&station, task).await;

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "Charging");
    assert_eq!(
        csms.received()
            .iter()
            .filter(|call| {
                call.action == "TransactionEvent"
                    && call.payload["transactionInfo"]["remoteStartId"] == 42
            })
            .count(),
        1
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_keeps_the_original_deferred_begin_sample_for_plug_in() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    set_variables(
        &csms,
        &[
            ("TxCtrlr", "TxStartPoint", None, "Authorized"),
            (
                "SampledDataCtrlr",
                "TxStartedMeasurands",
                None,
                "Energy.Active.Import.Register",
            ),
        ],
    )
    .await;
    station
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 100,
        })
        .await
        .expect("seed meter");
    start_tx(&csms, &station, false).await;
    let started = tx_event(&csms, 0, "Authorized").await;
    assert!(started.get("evse").is_none());
    assert!(started.get("meterValue").is_none());
    stop(&station, task).await;

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_updated(&resumed, "Idle");
    assert!(resumed.get("meterValue").is_none());
    station
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 25,
        })
        .await
        .expect("change meter after restart");
    station
        .send(Command2::PlugIn { evse: 1 })
        .await
        .expect("plug in");
    let plugged = tx_event(&csms, mark, "CablePluggedIn").await;
    assert_eq!(plugged["evse"]["id"], 1);
    let meter = &plugged["meterValue"][0];
    assert_eq!(meter["timestamp"], started["timestamp"]);
    assert_eq!(meter["sampledValue"][0]["context"], "Transaction.Begin");
    assert_eq!(meter["sampledValue"][0]["value"].as_f64(), Some(100.0));
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_after_restart_needs_a_known_nonnegative_interruption() {
    assert_power_loss(Protocol::V21, true, 10, true).await;
    assert_power_loss(Protocol::V21, true, -1, false).await;
}

#[tokio::test]
async fn resume_after_restart_can_inhibit_energy_transfer() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, false).await;
    start_tx(&csms, &station, true).await;
    stop(&station, task).await;

    let mark = csms.mark();
    clock.advance(Duration::seconds(60));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "SuspendedEVSE");
    assert_eq!(
        station.snapshot().evse(1).expect("EVSE 1").offered_w,
        Some(0.0)
    );
    assert_no_ended(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_does_not_transfer_energy_on_an_inoperative_connector() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    stop(&station, task).await;

    let store = store(dir.path());
    let mut saved = loaded2(store.load2().expect("load saved state"));
    assert_eq!(saved.tx.active[0].charging_state, ChargingState::Charging);
    let evse = saved
        .evse_availability
        .iter_mut()
        .find(|evse| evse.evse == 1)
        .expect("saved EVSE 1");
    evse.connectors = vec![(1, false)];
    store
        .save2(&saved)
        .expect("save inoperative connector fixture");

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "SuspendedEVSE");
    csms.wait_for_call_after(
        mark,
        "StatusNotification",
        |event| event["evseId"] == 1 && event["connectorStatus"] == "Unavailable",
        STEP,
    )
    .await
    .expect("the restored connector is unavailable");
    let baseline = station.snapshot().evse(1).unwrap().meter_wh;
    set_variables(
        &csms,
        &[("SampledDataCtrlr", "TxUpdatedInterval", None, "1")],
    )
    .await;
    tx_event(&csms, mark, "MeterValuePeriodic").await;
    let snapshot = station.snapshot();
    let evse = snapshot.evse(1).unwrap();
    assert_eq!(evse.offered_w, Some(0.0));
    assert_eq!(evse.meter_wh, baseline);
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_after_restart_without_an_ev_is_idle() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    set_variables(&csms, &[("TxCtrlr", "TxStartPoint", None, "Authorized")]).await;
    start_tx(&csms, &station, false).await;
    stop(&station, task).await;

    let mark = csms.mark();
    clock.advance(Duration::seconds(10));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "Idle");
    assert_no_ended(&csms);
    stop(&station, task).await;
}

async fn reset(csms: &MockCsms) {
    assert_eq!(
        call(csms, "Reset", json!({"type": "ImmediateAndResume"})).await["status"],
        "Accepted"
    );
}

#[tokio::test]
async fn station_reset_drops_the_volatile_tx_profile_and_keeps_the_default() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    let charging = tx_event(&csms, 0, "ChargingStateChanged").await;
    let id = &charging["transactionInfo"]["transactionId"];
    let mut profile = json!({
        "id": 41, "stackLevel": 0, "chargingProfileKind": "Relative",
        "chargingProfilePurpose": "TxDefaultProfile",
        "chargingSchedule": [{
            "id": 7, "chargingRateUnit": "A",
            "chargingSchedulePeriod": [{"startPeriod": 0, "limit": 16.0}]
        }]
    });
    let set = |p: &Value| json!({"evseId": 1, "chargingProfile": p});
    assert_eq!(
        call(&csms, "SetChargingProfile", set(&profile)).await["status"],
        "Accepted"
    );
    profile["id"] = json!(42);
    profile["chargingProfilePurpose"] = json!("TxProfile");
    profile["transactionId"] = id.clone();
    profile["chargingSchedule"][0]["chargingSchedulePeriod"][0]["limit"] = json!(8.0);
    assert_eq!(
        call(&csms, "SetChargingProfile", set(&profile)).await["status"],
        "Accepted"
    );
    wait_snapshot(&station, "both profiles", |s| s.charging_profiles == 2).await;

    let mark = csms.mark();
    reset(&csms).await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_eq!(resumed["transactionInfo"]["transactionId"], *id);
    let query = |purpose: &str| {
        json!({
            "requestId": 1, "evseId": 1, "chargingProfile": {"chargingProfilePurpose": purpose}
        })
    };
    assert_eq!(
        call(&csms, "GetChargingProfiles", query("TxProfile")).await["status"],
        "NoProfiles"
    );
    assert_eq!(
        call(&csms, "GetChargingProfiles", query("TxDefaultProfile")).await["status"],
        "Accepted"
    );
    assert_eq!(
        call(&csms, "SetChargingProfile", set(&profile)).await["status"],
        "Accepted"
    );
    wait_snapshot(&station, "the restored TxProfile", |s| {
        s.charging_profiles == 2
    })
    .await;
    stop(&station, task).await;
}

fn hold_reset_boot(csms: &MockCsms, clock: &ManualClock) -> Arc<AtomicBool> {
    let boot_clock = clock.clone();
    let accept_boot = Arc::new(AtomicBool::new(false));
    let can_accept = Arc::clone(&accept_boot);
    csms.respond("BootNotification", move |_| {
        let accept = can_accept.load(Ordering::Relaxed);
        Reply::Result(json!({
            "status": if accept { "Accepted" } else { "Pending" },
            "currentTime": boot_clock.now_utc().to_rfc3339(),
            "interval": if accept { 3600 } else { 1 },
        }))
    });
    accept_boot
}

async fn reset_checkpoint(clock: &ManualClock) -> (Vec<u8>, Value) {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    let _accept_boot = hold_reset_boot(&csms, clock);
    let mark = csms.mark();
    reset(&csms).await;
    let suspended = tx_event(&csms, mark, "ResetCommand").await;
    assert_updated(&suspended, "SuspendedEVSE");
    wait_snapshot(&station, "the reboot's boot to be pending", |snapshot| {
        snapshot.registration == Some(RegistrationStatus::Pending)
    })
    .await;
    let path = store(dir.path()).path().to_owned();
    let checkpoint = timeout(STEP, async {
        loop {
            let bytes = tokio::fs::read(&path).await.expect("read reset checkpoint");
            let file: Value = serde_json::from_slice(&bytes).expect("decode reset checkpoint");
            if file["tx"]["active"][0]["charging_state"] == "SuspendedEVSE"
                && file["queue"]["events"] == json!([])
            {
                break bytes;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("persist the suspension and delivery of ResetCommand");
    stop(&station, task).await;
    (checkpoint, suspended)
}

#[tokio::test]
async fn reset_checkpoint_resumes_after_process_restart() {
    let clock = ManualClock::new(Utc::now());
    let (checkpoint, suspended) = reset_checkpoint(&clock).await;
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("restart state directory");
    let store = store(dir.path());
    let file: Value = serde_json::from_slice(&checkpoint).expect("decode checkpoint");
    assert_eq!(
        file["reset_resume"],
        json!({"1": {
            "transaction_id": suspended["transactionInfo"]["transactionId"],
            "charging_state_before_reset": "Charging",
        }})
    );
    fs::write(store.path(), checkpoint).expect("restore checkpoint in a separate directory");
    clock.advance(Duration::seconds(120));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let resumed = tx_event(&csms, 0, "TxResumed").await;
    assert_updated(&resumed, "Charging");
    assert_eq!(csms.received()[0].payload["reason"], "RemoteReset");
    assert_eq!(
        resumed["transactionInfo"]["transactionId"],
        suspended["transactionInfo"]["transactionId"]
    );
    assert_eq!(
        resumed["seqNo"].as_i64(),
        suspended["seqNo"].as_i64().map(|seq| seq + 1)
    );
    assert_no_ended(&csms);
    stop(&station, task).await;
    let file: Value = serde_json::from_slice(&fs::read(store.path()).expect("read resumed state"))
        .expect("decode resumed state");
    assert!(file.get("reset_resume").is_none());
}

#[tokio::test]
async fn reset_checkpoint_with_unknown_transaction_follows_e17() {
    let clock = ManualClock::new(Utc::now());
    let (checkpoint, suspended) = reset_checkpoint(&clock).await;
    let mut file: Value = serde_json::from_slice(&checkpoint).expect("decode checkpoint");
    file["reset_resume"]["1"]["transaction_id"] = json!("unknown-transaction");
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("restart state directory");
    let store = store(dir.path());
    fs::write(store.path(), file.to_string()).expect("write stale intent fixture");
    clock.advance(Duration::seconds(120));
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    let ended = tx_event(&csms, 0, "AbnormalCondition").await;
    assert_eq!(csms.received()[0].payload["reason"], "PowerUp");
    assert_eq!(ended["eventType"], "Ended");
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    assert_eq!(
        ended["transactionInfo"]["transactionId"],
        suspended["transactionInfo"]["transactionId"]
    );
    stop(&station, task).await;
    assert!(
        loaded2(store.load2().expect("load state"))
            .reset_resume
            .is_empty()
    );
}

async fn assert_reset_resume(allow_energy: bool) {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, allow_energy).await;
    start_tx(&csms, &station, true).await;
    set_variables(&csms, &[("TxCtrlr", "TxStopPoint", None, "EnergyTransfer")]).await;
    let accept_boot = hold_reset_boot(&csms, &clock);
    let mark = csms.mark();
    reset(&csms).await;
    let suspended = tx_event(&csms, mark, "ResetCommand").await;
    assert_updated(&suspended, "SuspendedEVSE");
    let pending = wait_snapshot(&station, "the reboot's boot to be pending", |snapshot| {
        snapshot.registration == Some(RegistrationStatus::Pending)
    })
    .await;
    let tx = pending
        .evse(1)
        .unwrap()
        .transaction
        .as_ref()
        .expect("ongoing transaction");
    assert_eq!(tx.charging_state, ChargingState::SuspendedEvse);
    assert_eq!(
        Some(i64::from(tx.next_seq_no)),
        suspended["seqNo"].as_i64().map(|n| n + 1)
    );
    // B13 resumes even if the reset takes longer than the resumption timeout.
    clock.advance(Duration::seconds(120));
    accept_boot.store(true, Ordering::Relaxed);
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_updated(
        &resumed,
        if allow_energy {
            "Charging"
        } else {
            "SuspendedEVSE"
        },
    );
    assert_eq!(
        resumed["seqNo"].as_i64(),
        suspended["seqNo"].as_i64().map(|n| n + 1)
    );
    assert_eq!(
        resumed["transactionInfo"]["transactionId"],
        suspended["transactionInfo"]["transactionId"]
    );
    let calls: Vec<_> = csms
        .calls_since(mark)
        .into_iter()
        .filter(|call| {
            matches!(
                call.action.as_str(),
                "TransactionEvent" | "BootNotification"
            )
        })
        .collect();
    assert!(calls.len() >= 4);
    assert_eq!(calls[0].payload["triggerReason"], "ResetCommand");
    let resumed_call = calls.last().expect("resume CALL");
    assert_eq!(resumed_call.payload["triggerReason"], "TxResumed");
    for boot in &calls[1..calls.len() - 1] {
        assert_eq!(boot.action, "BootNotification");
        assert_eq!(boot.payload["reason"], "RemoteReset");
        assert_eq!(boot.connection, resumed_call.connection);
        assert_ne!(boot.connection, calls[0].connection);
    }
    csms.wait_for_call_after(
        mark,
        "SecurityEventNotification",
        |event| event["type"] == "ResetOrReboot",
        STEP,
    )
    .await
    .expect("reset security event");
    assert_resumed_before_reset_event(&csms, mark);
    let snapshot = station.snapshot();
    let evse = snapshot.evse(1).expect("EVSE 1");
    if allow_energy {
        let mark = csms.mark();
        set_variables(
            &csms,
            &[("SampledDataCtrlr", "TxUpdatedInterval", None, "1")],
        )
        .await;
        assert_energy(&csms, &station, mark, evse.meter_wh).await;
    } else {
        assert_eq!(evse.offered_w, Some(0.0));
    }
    assert_no_ended(&csms);
    stop(&station, task).await;
}

/// The queued transaction events go out before the reset security event.
fn assert_resumed_before_reset_event(csms: &MockCsms, mark: usize) {
    let order = csms.calls_since(mark);
    let resumed_at = order
        .iter()
        .position(|call| {
            call.action == "TransactionEvent" && call.payload["triggerReason"] == "TxResumed"
        })
        .expect("TxResumed was sent");
    let event_at = order
        .iter()
        .position(|call| {
            call.action == "SecurityEventNotification" && call.payload["type"] == "ResetOrReboot"
        })
        .expect("ResetOrReboot was sent");
    assert!(resumed_at < event_at, "{order:#?}");
}

#[tokio::test]
async fn reset_resume_suspends_then_resumes_after_accepted_boot() {
    assert_reset_resume(true).await;
}

#[tokio::test]
async fn reset_resume_can_keep_energy_transfer_suspended() {
    assert_reset_resume(false).await;
}

#[tokio::test]
async fn reset_resume_completes_without_persistence() {
    let csms = timeout(STEP, v21_csms()).await.expect("mock CSMS deadline");
    let dir = tempfile::tempdir().expect("state directory");
    let mut config = config(&csms, dir.path()).without_persistence();
    config.protocol = Protocol::V21;
    config.ws_subprotocol = Protocol::V21.token().to_owned();
    let (station, task) = Station2::spawn(config, Arc::new(ManualClock::new(Utc::now())));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    settings(&csms, true, true).await;
    timeout(STEP, start_tx(&csms, &station, true))
        .await
        .expect("transaction start deadline");
    let mark = csms.mark();
    reset(&csms).await;
    let suspended = tx_event(&csms, mark, "ResetCommand").await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_updated(&suspended, "SuspendedEVSE");
    assert_updated(&resumed, "Charging");
    assert_eq!(csms.connections(), 2);
    timeout(STEP, stop(&station, task))
        .await
        .expect("shutdown deadline");
    assert!(!store(dir.path()).path().exists());
}

#[tokio::test]
async fn reset_resume_keeps_energy_suspended_after_cost_limit_is_reached() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    csms.respond("TransactionEvent", |event| {
        Reply::Result(if event["triggerReason"] == "ResetCommand" {
            json!({"totalCost": 5})
        } else {
            json!({})
        })
    });
    start_tx(&csms, &station, true).await;
    station
        .set_transaction_limit(
            1,
            TransactionLimit2 {
                max_cost: Some(5.0),
                ..TransactionLimit2::default()
            },
        )
        .await
        .expect("set cost limit");
    let mark = csms.mark();
    reset(&csms).await;
    let resumed = tx_event(&csms, mark, "TxResumed").await;
    assert_updated(&resumed, "SuspendedEVSE");
    let baseline = station.snapshot().evse(1).unwrap().meter_wh;
    set_variables(
        &csms,
        &[("SampledDataCtrlr", "TxUpdatedInterval", None, "1")],
    )
    .await;
    tx_event(&csms, mark, "MeterValuePeriodic").await;
    let snapshot = station.snapshot();
    let evse = snapshot.evse(1).unwrap();
    assert_eq!(evse.limit_reached.as_deref(), Some("CostLimitReached"));
    assert_eq!(evse.offered_w, Some(0.0));
    assert_eq!(evse.meter_wh, baseline);
    stop(&station, task).await;
}

#[tokio::test]
async fn reset_resume_keeps_energy_off_after_deauthorization_during_boot() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    set_variables(
        &csms,
        &[
            ("TxCtrlr", "TxStopPoint", None, "EVConnected"),
            ("SampledDataCtrlr", "TxUpdatedInterval", None, "1"),
        ],
    )
    .await;
    start_tx(&csms, &station, true).await;
    let accept_boot = hold_reset_boot(&csms, &clock);
    let mark = csms.mark();
    reset(&csms).await;
    wait_snapshot(&station, "the reset boot to be pending", |snapshot| {
        snapshot.registration == Some(RegistrationStatus::Pending)
    })
    .await;
    timeout(
        STEP,
        station.send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG-1".to_owned(),
            token_type: IdTokenType::Local,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let stopped = wait_snapshot(&station, "energy transfer to stop", |snapshot| {
        snapshot
            .evse(1)
            .and_then(|evse| evse.transaction.as_ref())
            .is_some_and(|tx| tx.charging_state == ChargingState::EvConnected)
    })
    .await;
    let baseline = stopped.evse(1).unwrap().meter_wh;

    accept_boot.store(true, Ordering::Relaxed);
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "EVConnected");
    tx_event(&csms, csms.mark(), "MeterValuePeriodic").await;
    let snapshot = station.snapshot();
    let evse = snapshot.evse(1).unwrap();
    assert_eq!(evse.meter_wh, baseline);
    assert_no_ended(&csms);
    stop(&station, task).await;
}

#[tokio::test]
async fn reset_resume_defers_energy_when_limit_is_raised_during_pending_boot() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    start_tx(&csms, &station, true).await;
    let set_energy_limit = async |max| {
        let outcome = tokio::time::timeout(
            STEP,
            station.set_transaction_limit(
                1,
                TransactionLimit2 {
                    max_energy_wh: Some(max),
                    ..TransactionLimit2::default()
                },
            ),
        )
        .await
        .expect("limit command deadline")
        .expect("set energy limit");
        assert_eq!(outcome, kirby_ocpp_core::Outcome2::Done);
    };
    set_energy_limit(10.0).await;
    station
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 10,
        })
        .await
        .expect("advance energy to the limit");
    assert_updated(
        &tx_event(&csms, 0, "EnergyLimitReached").await,
        "SuspendedEVSE",
    );
    let accept_boot = hold_reset_boot(&csms, &clock);
    let mark = csms.mark();
    reset(&csms).await;
    let pending = wait_snapshot(&station, "the reset boot to be pending", |snapshot| {
        snapshot.registration == Some(RegistrationStatus::Pending)
    })
    .await;
    let baseline = pending.evse(1).unwrap().meter_wh;
    set_energy_limit(20.0).await;
    let pending = wait_snapshot(&station, "the raised limit", |snapshot| {
        snapshot
            .evse(1)
            .and_then(|evse| evse.transaction_limit?.max_energy_wh)
            == Some(20.0)
    })
    .await;
    let evse = pending.evse(1).unwrap();
    assert_eq!(evse.limit_reached, None);
    assert_eq!(
        evse.transaction.as_ref().unwrap().charging_state,
        ChargingState::SuspendedEvse
    );
    assert_eq!(evse.offered_w, Some(0.0));
    assert_eq!(evse.meter_wh, baseline);

    accept_boot.store(true, Ordering::Relaxed);
    let limit_set = tx_event(&csms, mark, "LimitSet").await;
    assert!(limit_set["transactionInfo"].get("chargingState").is_none());
    assert_updated(&tx_event(&csms, mark, "TxResumed").await, "Charging");
    set_variables(
        &csms,
        &[("SampledDataCtrlr", "TxUpdatedInterval", None, "1")],
    )
    .await;
    assert_energy(&csms, &station, mark, baseline).await;
    stop(&station, task).await;
}

#[tokio::test]
async fn reset_resume_without_transactions_reboots_and_rejects_evse_reset() {
    let csms = v21_csms().await;
    let dir = tempfile::tempdir().expect("state directory");
    let clock = ManualClock::new(Utc::now());
    let (station, task) = boot(&csms, Protocol::V21, dir.path(), &clock).await;
    settings(&csms, true, true).await;
    let reply = call(
        &csms,
        "Reset",
        json!({"type": "ImmediateAndResume", "evseId": 1}),
    )
    .await;
    assert_eq!(reply["status"], "Rejected");
    assert_eq!(reply["statusInfo"]["reasonCode"], "UnsupportedParam");
    assert_eq!(csms.connections(), 1);
    let mark = csms.mark();
    reset(&csms).await;
    let boot = csms
        .wait_for_call_after(mark, "BootNotification", |_| true, STEP)
        .await
        .expect("reset boot");
    assert_eq!(boot["reason"], "RemoteReset");
    assert_eq!(csms.connections(), 2);
    assert!(
        csms.calls_since(mark)
            .iter()
            .all(|call| call.action != "TransactionEvent")
    );
    stop(&station, task).await;
}

#[tokio::test]
async fn resume_variables_exist_only_on_2_1() {
    let dir = tempfile::tempdir().expect("state directory");
    for protocol in [Protocol::V21, Protocol::V201] {
        let csms = if protocol == Protocol::V21 {
            v21_csms().await
        } else {
            v201_csms().await
        };
        let (station, task) =
            boot(&csms, protocol, dir.path(), &ManualClock::new(Utc::now())).await;
        let query = [TIMEOUT, ALLOW_ENERGY].map(|name| {
            json!({
                "component": {"name": "TxCtrlr"}, "variable": {"name": name},
            })
        });
        let result = call(&csms, "GetVariables", json!({"getVariableData": query})).await;
        let rows = result["getVariableResult"]
            .as_array()
            .expect("variable results");
        assert_eq!(rows.len(), 2);
        for (row, default) in rows.iter().zip(["0", "true"]) {
            if protocol == Protocol::V21 {
                assert_eq!(row["attributeStatus"], "Accepted");
                assert_eq!(row["attributeValue"], default);
            } else {
                assert_eq!(row["attributeStatus"], "UnknownVariable");
            }
        }
        stop(&station, task).await;
    }
}
