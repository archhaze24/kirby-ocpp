//! A scripted outage affects one station and keeps its history across the reconnect.

use std::time::Duration;

use futures_util::FutureExt;
use kirby_csms_core::{CsmsError, CsmsEvent, Frame};
use serde_json::json;
use tokio::time::timeout;

use crate::v201_support::{
    Client, STEP, boot_payload, handshake, result_of, start, transaction_event,
};

const V201: &str = "ocpp2.0.1";
const V21: &str = "ocpp2.1";

#[tokio::test]
async fn hold_closes_only_the_selected_station_and_keeps_its_boot_and_history() {
    let csms = start(|_| {}).await;
    let mut cp = Client::connect(&csms, "CP", V201).await;
    let mut other = Client::connect(&csms, "OTHER", V201).await;
    result_of(cp.call("BootNotification", boot_payload()).await);
    let original = csms.connected_session("CP").unwrap();
    let history = csms.history("CP").unwrap();
    let mut events = csms.subscribe();
    let hold = csms.hold_offline("CP", STEP).await.unwrap();
    assert_eq!(hold.station(), "CP");
    assert!(csms.connected_session("CP").is_none());
    assert!(matches!(
        timeout(STEP, events.recv()).await.unwrap().unwrap(),
        CsmsEvent::Disconnected { station, .. } if station == "CP"
    ));
    for token in [V201, V21] {
        assert_eq!(
            timeout(STEP, handshake(&csms, "C%50", token))
                .await
                .unwrap()
                .err(),
            Some(503)
        );
    }
    assert!(csms.hold_offline("CP", STEP).await.is_err());
    assert!(csms.hold_offline("missing", STEP).await.is_err());
    assert!(result_of(other.call("Heartbeat", json!({})).await)["currentTime"].is_string());
    let mut resumed = Box::pin(hold.reconnect(STEP));
    assert!(resumed.as_mut().now_or_never().is_none());
    let _next = Client::connect(&csms, "CP", V201).await;
    let token = resumed.await.unwrap();
    assert_ne!(token, original);
    assert_eq!(Some(token), csms.connected_session("CP"));
    assert!(csms.state("CP").unwrap().boot.is_some());
    assert_eq!(csms.history("CP").unwrap(), history);
    csms.shutdown().await;
}

#[tokio::test]
async fn reconnect_timing_refuses_one_matching_upgrade_and_ignores_other_protocols() {
    let csms = start(|_| {}).await;
    let mut cp = Client::connect(&csms, "CP", V201).await;
    result_of(cp.call("BootNotification", boot_payload()).await);
    let mut session = csms.connected_session("CP").unwrap();
    for refuse_first in [false, true] {
        let mut events = csms.subscribe();
        let mut probe = Box::pin(csms.measure_reconnect(&session, refuse_first, STEP));
        assert!(probe.as_mut().now_or_never().is_none());
        timeout(STEP, async {
            while !matches!(events.recv().await.unwrap(), CsmsEvent::Disconnected { station, .. } if station == "CP") {}
        }).await.unwrap();
        assert_eq!(
            timeout(STEP, handshake(&csms, "CP", V21))
                .await
                .unwrap()
                .err(),
            Some(503)
        );
        if refuse_first {
            assert_eq!(
                timeout(STEP, handshake(&csms, "CP", V201))
                    .await
                    .unwrap()
                    .err(),
                Some(503)
            );
            assert!(probe.as_mut().now_or_never().is_none());
        }
        cp = Client::connect(&csms, "CP", V201).await;
        let timing = probe.await.unwrap();
        assert_eq!(timing.retry.is_some(), refuse_first);
        assert_ne!(timing.session, session);
        assert_eq!(csms.connected_session("CP").as_ref(), Some(&timing.session));
        assert!(csms.measure_reconnect(&session, true, STEP).await.is_err());
        result_of(cp.call("Heartbeat", json!({})).await);
        session = timing.session;
    }
    let mut probe = Box::pin(csms.measure_reconnect(&session, true, STEP));
    assert!(probe.as_mut().now_or_never().is_none());
    drop(probe);
    let mut replacement = Client::connect(&csms, "CP", V201).await;
    result_of(replacement.call("Heartbeat", json!({})).await);
    csms.shutdown().await;
}

#[tokio::test]
async fn reconnect_probe_precedes_the_answer_to_an_immediate_station_call() {
    let csms = start(|c| c.validate_inbound = true).await;
    for protocol in [V201, V21] {
        let _cp = Client::connect(&csms, "CP", protocol).await;
        let hold = csms.hold_offline("CP", STEP).await.unwrap();
        let payload = json!({"transactionId":"tx"});
        let mut probe =
            Box::pin(hold.reconnect_call("GetTransactionStatus", payload.clone(), STEP));
        assert!(probe.as_mut().now_or_never().is_none());
        assert_eq!(
            timeout(STEP, handshake(&csms, "CP", "ocpp1.6"))
                .await
                .unwrap()
                .err(),
            Some(503)
        );
        let mut cp = Client::connect(&csms, "CP", protocol).await;
        let event = transaction_event("Updated", 1, 1, "tx", json!({"offline":true}));
        cp.send_text(Frame::call("queued", "TransactionEvent", event).to_json_string())
            .await;
        let answer = json!({"ongoingIndicator":true, "messagesInQueue":true});
        assert_eq!(
            cp.serve_next_call(answer.clone()).await,
            ("GetTransactionStatus".to_owned(), payload)
        );
        assert_eq!(cp.recv().await.id(), "queued");
        assert_eq!(result_of(probe.await.unwrap()), answer);
    }
    csms.shutdown().await;
}

#[tokio::test]
async fn cancellation_and_timeout_leave_no_refusal_or_pending_call() {
    let csms = start(|_| {}).await;
    let _cp = Client::connect(&csms, "CP", V201).await;
    drop(csms.hold_offline("CP", STEP).await.unwrap());
    let _next = Client::connect(&csms, "CP", V201).await;
    let hold = csms.hold_offline("CP", STEP).await.unwrap();
    let mut probe = Box::pin(hold.reconnect_call("Reset", json!({"type":"Immediate"}), STEP));
    assert!(probe.as_mut().now_or_never().is_none());
    drop(probe);
    let mut cp = Client::connect(&csms, "CP", V21).await;
    result_of(cp.call("Heartbeat", json!({})).await);
    let hold = csms.hold_offline("CP", STEP).await.unwrap();
    let error = hold
        .reconnect_call("GetTransactionStatus", json!({}), Duration::from_millis(5))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "station CP did not reconnect within 5ms");
    assert!(matches!(
        error,
        CsmsError::ConnectionTimeout {
            operation: "reconnect",
            ..
        }
    ));
    let mut cp = Client::connect(&csms, "CP", V21).await;
    result_of(cp.call("Heartbeat", json!({})).await);
    csms.shutdown().await;
}

#[tokio::test]
async fn forgetting_a_station_invalidates_its_hold_without_affecting_a_new_one() {
    let csms = start(|_| {}).await;
    let _cp = Client::connect(&csms, "CP", V201).await;
    let old = csms.hold_offline("CP", STEP).await.unwrap();
    assert_eq!(csms.forget_if_disconnected("CP"), Some(true));
    let _next = Client::connect(&csms, "CP", V201).await;
    let current = csms.hold_offline("CP", STEP).await.unwrap();
    assert!(old.reconnect(STEP).await.is_err());
    assert_eq!(
        timeout(STEP, handshake(&csms, "CP", V201))
            .await
            .unwrap()
            .err(),
        Some(503)
    );
    drop(current);
    let _next = Client::connect(&csms, "CP", V201).await;
    csms.shutdown().await;
}
