//! The registration gate of OCPP 2.x sessions (B02.FR.09, B03.FR.07), seen from a raw station.

use kirby_csms_core::{Fault, Scope};
use serde_json::{Value, json};

use crate::v201_support::{Client, at, boot_payload, error_code_of, result_of, start};

fn answer(status: &str) -> Value {
    json!({"status": status, "interval": 300, "currentTime": at(0)})
}

fn status_notification() -> Value {
    json!({"timestamp": at(1), "connectorStatus": "Available", "evseId": 1, "connectorId": 1})
}

fn notify_report() -> Value {
    json!({"requestId": 1, "generatedAt": at(2), "seqNo": 0})
}

#[tokio::test]
async fn pending_admits_the_boot_reports_and_triggered_messages_only() {
    for version in ["ocpp2.0.1", "ocpp2.1"] {
        let csms = start(|_| {}).await;
        csms.inject_scoped(
            Fault::invalid_payload("BootNotification", answer("Pending")),
            Scope::station("CP-1"),
        );
        let mut station = Client::connect(&csms, "CP-1", version).await;
        let boot = result_of(station.call("BootNotification", boot_payload()).await);
        assert_eq!(boot["status"], "Pending");

        let refused = station
            .call("StatusNotification", status_notification())
            .await;
        assert_eq!(error_code_of(&refused), "SecurityError", "{version}");
        let refused = station.call("Heartbeat", json!({})).await;
        assert_eq!(error_code_of(&refused), "SecurityError", "{version}");
        result_of(station.call("NotifyReport", notify_report()).await);

        // The CSMS asks for a StatusNotification: that one passes now.
        let (sent, served) = tokio::join!(
            csms.call(
                "CP-1",
                "TriggerMessage",
                json!({"requestedMessage": "StatusNotification", "evse": {"id": 1, "connectorId": 1}})
            ),
            station.serve_next_call(json!({"status": "Accepted"}))
        );
        sent.unwrap();
        assert_eq!(served.0, "TriggerMessage");
        result_of(
            station
                .call("StatusNotification", status_notification())
                .await,
        );
        let refused = station.call("Heartbeat", json!({})).await;
        assert_eq!(error_code_of(&refused), "SecurityError", "{version}");

        // The next boot gets the default answer, Accepted, and opens the session.
        let boot = result_of(station.call("BootNotification", boot_payload()).await);
        assert_eq!(boot["status"], "Accepted");
        result_of(station.call("Heartbeat", json!({})).await);
        csms.shutdown().await;
    }
}

#[tokio::test]
async fn rejected_admits_only_the_boot() {
    let csms = start(|_| {}).await;
    csms.inject_scoped(
        Fault::invalid_payload("BootNotification", answer("Rejected")),
        Scope::station("CP-1"),
    );
    let mut station = Client::connect(&csms, "CP-1", "ocpp2.0.1").await;
    assert_eq!(
        result_of(station.call("BootNotification", boot_payload()).await)["status"],
        "Rejected"
    );
    for (action, payload) in [
        ("NotifyReport", notify_report()),
        ("StatusNotification", status_notification()),
    ] {
        let refused = station.call(action, payload).await;
        assert_eq!(error_code_of(&refused), "SecurityError", "{action}");
    }
    assert_eq!(
        result_of(station.call("BootNotification", boot_payload()).await)["status"],
        "Accepted"
    );
    result_of(
        station
            .call("StatusNotification", status_notification())
            .await,
    );
    csms.shutdown().await;
}

#[tokio::test]
async fn a_fault_wins_and_1_6_or_a_disabled_gate_pass_everything() {
    // A fault on the action is applied before the gate.
    let csms = start(|_| {}).await;
    csms.inject_scoped(
        Fault::invalid_payload("BootNotification", answer("Pending")),
        Scope::station("CP-1"),
    );
    csms.inject_scoped(Fault::call_error("Heartbeat"), Scope::station("CP-1"));
    let mut station = Client::connect(&csms, "CP-1", "ocpp2.0.1").await;
    result_of(station.call("BootNotification", boot_payload()).await);
    let answer_to_heartbeat = station.call("Heartbeat", json!({})).await;
    assert_ne!(error_code_of(&answer_to_heartbeat), "SecurityError");
    csms.shutdown().await;

    // OCPP 1.6 sessions are not gated.
    let csms = start(|_| {}).await;
    csms.inject_scoped(
        Fault::invalid_payload("BootNotification", answer("Pending")),
        Scope::station("CP-1"),
    );
    let mut station = Client::connect(&csms, "CP-1", "ocpp1.6").await;
    result_of(
        station
            .call(
                "BootNotification",
                json!({"chargePointVendor": "V", "chargePointModel": "M"}),
            )
            .await,
    );
    result_of(station.call("Heartbeat", json!({})).await);
    csms.shutdown().await;

    // The library can switch the gate off.
    let csms = start(|config| config.registration_gate = false).await;
    csms.inject_scoped(
        Fault::invalid_payload("BootNotification", answer("Rejected")),
        Scope::station("CP-1"),
    );
    let mut station = Client::connect(&csms, "CP-1", "ocpp2.0.1").await;
    result_of(station.call("BootNotification", boot_payload()).await);
    result_of(station.call("Heartbeat", json!({})).await);
    csms.shutdown().await;
}
