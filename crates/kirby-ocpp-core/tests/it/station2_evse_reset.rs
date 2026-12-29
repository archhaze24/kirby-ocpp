//! Individual EVSE resets on a station with two EVSEs (B11, B12 and B13).

use kirby_ocpp_core::Command2;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::types::{ChargingState, IdTokenType, StopReason};
use kirby_ocpp_core::station2::SocketCable;
use serde_json::json;

use super::station2_remote::{Frames, Rig};
use super::station2_support::{STEP, v201_csms};
use super::station21::v21_csms;

async fn station(protocol: Protocol) -> Rig {
    let csms = if protocol == Protocol::V21 {
        v21_csms().await
    } else {
        v201_csms().await
    };
    Rig::start_with_mock(csms, protocol, "Accepted", |config| {
        config.hardware.evse_reset = true;
    })
    .await
}

async fn reset(rig: &Rig, evse: u32, kind: &str, status: &str) {
    assert_eq!(
        rig.status_of("Reset", json!({"evseId": evse, "type": kind}))
            .await,
        status,
        "{kind} on EVSE {evse}"
    );
}

async fn check_link(rig: &Rig) {
    rig.send(Command2::Heartbeat).await;
    assert_eq!(rig.csms.connections(), 1);
    assert_eq!(rig.calls("BootNotification").len(), 1);
}

#[tokio::test]
async fn an_idle_evse_resets_while_another_evse_is_charging() {
    for protocol in [Protocol::V201, Protocol::V21] {
        let rig = station(protocol).await;
        let result = rig
            .call(
                "GetVariables",
                json!({"getVariableData": [{
                    "component": {"name": "EVSE", "evse": {"id": 2}},
                    "variable": {"name": "AllowReset"}
                }]}),
            )
            .await;
        assert_eq!(result["getVariableResult"][0]["attributeValue"], "true");
        rig.start_transaction(1).await;
        let id = rig.transaction_id(1);
        reset(&rig, 0, "Immediate", "Rejected").await;
        reset(&rig, 3, "OnIdle", "Rejected").await;
        assert_eq!(
            rig.status_of(
                "ReserveNow",
                json!({
                    "id": 7, "evseId": 2, "expiryDateTime": "2099-01-01T00:00:00Z",
                    "idToken": {"idToken": "NEXT", "type": "Central"}
                })
            )
            .await,
            "Accepted"
        );
        let mut frames = Frames::new(&rig.station);
        reset(&rig, 2, "OnIdle", "Accepted").await;
        frames.log_containing("EVSE 2 reset finished").await;
        check_link(&rig).await;
        assert_eq!(rig.transaction_id(1), id);
        let snapshot = rig.station.snapshot();
        let evse = snapshot.evse(2).unwrap();
        assert_eq!(evse.reservation.as_ref().unwrap().id, 7);
        rig.stop().await;
    }
}

#[tokio::test]
async fn on_idle_waits_for_each_evse_independently() {
    for protocol in [Protocol::V201, Protocol::V21] {
        let rig = station(protocol).await;
        rig.start_transaction(1).await;
        rig.start_transaction(2).await;
        let first = rig.transaction_id(1);
        let second = rig.transaction_id(2);
        let mut frames = Frames::new(&rig.station);
        reset(&rig, 1, "OnIdle", "Scheduled").await;
        reset(&rig, 2, "OnIdle", "Scheduled").await;
        assert_eq!(
            rig.status_of(
                "ChangeAvailability",
                json!({"evse": {"id": 2}, "operationalStatus": "Inoperative"})
            )
            .await,
            "Scheduled"
        );
        for (evse, id) in [(2, second), (1, first)] {
            assert_eq!(rig.transaction_id(evse), id);
            rig.send(Command2::StopTransaction {
                evse,
                reason: StopReason::Local,
            })
            .await;
            frames
                .log_containing(&format!("EVSE {evse} reset finished"))
                .await;
        }
        let ended = rig.wait_events("Ended", 2).await;
        assert!(ended.iter().all(|e| e["triggerReason"] != "ResetCommand"));
        check_link(&rig).await;
        assert!(!rig.station.snapshot().evse(2).unwrap().operative);
        rig.stop().await;
    }
}

#[tokio::test]
async fn immediate_ends_only_the_target_transaction_and_keeps_the_ev_connected() {
    for protocol in [Protocol::V201, Protocol::V21] {
        let rig = station(protocol).await;
        rig.start_transaction(1).await;
        rig.start_transaction(2).await;
        let first = rig.transaction_id(1);
        let second = rig.transaction_id(2);
        let mut frames = Frames::new(&rig.station);
        reset(&rig, 2, "Immediate", "Accepted").await;
        let ended = rig.wait_event("Ended").await;
        assert_eq!(ended["transactionInfo"]["transactionId"], second);
        assert_eq!(ended["transactionInfo"]["chargingState"], "EVConnected");
        assert_eq!(ended["transactionInfo"]["stoppedReason"], "ImmediateReset");
        assert_eq!(ended["triggerReason"], "ResetCommand");
        assert!(ended.get("idToken").is_none());
        frames.log_containing("EVSE 2 reset finished").await;
        check_link(&rig).await;
        assert_eq!(rig.events_of("Ended").len(), 1);
        assert_eq!(rig.transaction_id(1), first);
        let snapshot = rig.station.snapshot();
        let evse = snapshot.evse(2).unwrap();
        assert!(evse.transaction.is_none());
        assert!(evse.connectors[0].ev_connected);
        rig.stop().await;
    }
}

#[tokio::test]
async fn an_immediate_evse_reset_keeps_a_scheduled_station_reset() {
    let rig = station(Protocol::V201).await;
    rig.start_transaction(1).await;
    rig.start_transaction(2).await;
    let first = rig.transaction_id(1);
    let second = rig.transaction_id(2);
    assert_eq!(
        rig.status_of("Reset", json!({"type": "OnIdle"})).await,
        "Scheduled"
    );
    reset(&rig, 1, "OnIdle", "Scheduled").await;
    reset(&rig, 1, "Immediate", "Accepted").await;
    let ended = rig.wait_event("Ended").await;
    assert_eq!(ended["transactionInfo"]["transactionId"], first);
    assert_eq!(ended["triggerReason"], "ResetCommand");
    check_link(&rig).await;
    assert_eq!(rig.transaction_id(2), second);
    rig.send(Command2::StopTransaction {
        evse: 2,
        reason: StopReason::Local,
    })
    .await;
    let boots = rig.wait_calls("BootNotification", 2).await;
    assert_eq!(boots[1]["reason"], "ScheduledReset");
    rig.stop().await;
}

#[tokio::test]
async fn reset_discards_only_the_target_evse_pending_token() {
    let rig = station(Protocol::V201).await;
    rig.set_variable("TxCtrlr", "TxStartPoint", "PowerPathClosed")
        .await;
    for evse in [1, 2] {
        rig.send(Command2::PresentToken {
            evse: Some(evse),
            id_token: format!("TOKEN-{evse}"),
            token_type: IdTokenType::Central,
        })
        .await;
    }
    let mut frames = Frames::new(&rig.station);
    reset(&rig, 1, "Immediate", "Accepted").await;
    frames.log_containing("EVSE 1 reset finished").await;
    for evse in [1, 2] {
        rig.send(Command2::PlugIn { evse }).await;
    }
    check_link(&rig).await;
    let snapshot = rig.station.snapshot();
    assert!(snapshot.evse(1).unwrap().transaction.is_none());
    assert!(snapshot.evse(2).unwrap().transaction.is_some());
    rig.stop().await;
}

#[tokio::test]
async fn reset_releases_a_cable_held_by_a_pending_authorization() {
    let rig = Rig::start("Accepted", |config| {
        config.hardware.evse_reset = true;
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
    check_link(&rig).await;
    let cable = || rig.station.snapshot().evse(1).unwrap().connectors[0].socket_cable;
    assert_eq!(cable(), Some(SocketCable::Locked));
    let before = rig.station.snapshot();
    assert!(before.evse(1).unwrap().transaction.is_none());
    let mut frames = Frames::new(&rig.station);
    reset(&rig, 1, "OnIdle", "Accepted").await;
    frames.log_containing("EVSE 1 reset finished").await;
    check_link(&rig).await;
    assert_eq!(cable(), Some(SocketCable::Unlocked));
    rig.stop().await;
}

#[tokio::test]
async fn immediate_and_resume_only_suspends_the_target_and_honors_energy_policy() {
    for allow in [true, false] {
        let dir = tempfile::tempdir().expect("station state directory");
        let rig = Rig::start_with_mock(v21_csms().await, Protocol::V21, "Accepted", |config| {
            config.hardware.evse_reset = true;
            config.persist = true;
            config.state_dir = Some(dir.path().to_owned());
        })
        .await;
        rig.start_transaction(1).await;
        rig.start_transaction(2).await;
        let first = rig.transaction_id(1);
        let second = rig.transaction_id(2);
        reset(&rig, 1, "ImmediateAndResume", "Rejected").await;
        rig.set_variable("TxCtrlr", "TxResumptionTimeout", "60")
            .await;
        rig.set_variable(
            "TxCtrlr",
            "TxAllowEnergyTransferResumption",
            &allow.to_string(),
        )
        .await;
        reset(&rig, 1, "ImmediateAndResume", "Accepted").await;
        let updates = rig
            .csms
            .wait_for_call_count_after(
                0,
                "TransactionEvent",
                2,
                |event| {
                    matches!(
                        event["triggerReason"].as_str(),
                        Some("ResetCommand" | "TxResumed")
                    )
                },
                STEP,
            )
            .await
            .expect("suspension and resumption");
        for update in &updates {
            assert_eq!(update["eventType"], "Updated");
            assert_eq!(update["transactionInfo"]["transactionId"], first);
        }
        assert_eq!(updates[0]["triggerReason"], "ResetCommand");
        assert_eq!(
            updates[0]["transactionInfo"]["chargingState"],
            "SuspendedEVSE"
        );
        assert_eq!(updates[1]["triggerReason"], "TxResumed");
        assert_eq!(
            updates[1]["transactionInfo"]["chargingState"],
            if allow { "Charging" } else { "SuspendedEVSE" }
        );
        check_link(&rig).await;
        assert_eq!(rig.transaction_id(2), second);
        let snapshot = rig.station.snapshot();
        let other = snapshot.evse(2).unwrap().transaction.as_ref().unwrap();
        assert_eq!(other.charging_state, ChargingState::Charging);
        rig.stop().await;
    }
}
