//! Network connection profiles of the 2.x station: `SetNetworkProfile` (B09), the priority
//! list and the migration to another CSMS (B10), and on 2.1 the `NetworkConfiguration`
//! component. Migration tests run two mock CSMS instances; waits are on recorded CALLs,
//! connections and snapshots, each with a deadline.

use std::sync::Arc;

use chrono::Utc;
use kirby_ocpp_core::config::ReconnectConfig;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::frame::Frame;
use kirby_ocpp_core::station::Event;
use kirby_ocpp_core::{ManualClock, Station2, Station2Handle, StationConfig};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy, refused_url};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::station2_support::{STEP, wait_booted, wait_snapshot};

const SECRET: &str = "network-secret-0123456789";

async fn csms(protocol: Protocol) -> MockCsms {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require(protocol.token().to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .expect("mock CSMS starts");
    csms.respond("BootNotification", |_| {
        Reply::Result(json!({
            "status": "Accepted", "currentTime": Utc::now().to_rfc3339(), "interval": 3600,
        }))
    });
    csms.respond("Heartbeat", |_| {
        Reply::Result(json!({"currentTime": Utc::now().to_rfc3339()}))
    });
    for action in [
        "StatusNotification",
        "SecurityEventNotification",
        "NotifyReport",
        "NotifyEvent",
    ] {
        csms.respond(action, |_| Reply::Result(json!({})));
    }
    csms
}

fn config(url: &str, protocol: Protocol) -> StationConfig {
    let mut config = StationConfig::new(url)
        .with_connectors(1)
        .with_call_timeout_ms(2_000)
        .with_heartbeat_interval_secs(3600)
        .with_reconnect(ReconnectConfig {
            enabled: true,
            initial_delay_ms: 30,
            max_delay_ms: 100,
            max_attempts: 0,
        })
        .without_persistence();
    config.ws_ping_interval_secs = 0;
    protocol.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = protocol;
    config
}

fn spawn(config: StationConfig) -> (Station2Handle, JoinHandle<()>) {
    Station2::spawn(config, Arc::new(ManualClock::new(Utc::now())))
}

async fn booted(csms: &MockCsms, protocol: Protocol) -> (Station2Handle, JoinHandle<()>) {
    let (station, task) = spawn(config(csms.url(), protocol));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    (station, task)
}

async fn stop(station: Station2Handle, task: JoinHandle<()>) {
    timeout(STEP, station.shutdown()).await.unwrap().unwrap();
    timeout(STEP, task).await.unwrap().unwrap();
}

async fn call(csms: &MockCsms, action: &str, payload: Value) -> Value {
    match timeout(STEP, csms.send_call_timeout(action, payload, STEP))
        .await
        .expect("call deadline")
        .expect("call answered")
    {
        Frame::CallResult { payload, .. } => payload,
        other => panic!("{action}: unexpected answer {other:?}"),
    }
}

/// The connection data of a `ws` profile with security profile `profile`.
fn connection(url: &str, profile: u8) -> Value {
    json!({
        "ocppVersion": "OCPP20", "ocppTransport": "JSON", "ocppInterface": "Wired0",
        "ocppCsmsUrl": url, "messageTimeout": 30, "securityProfile": profile,
    })
}

async fn set_profile(csms: &MockCsms, slot: i64, data: Value) -> Value {
    call(
        csms,
        "SetNetworkProfile",
        json!({"configurationSlot": slot, "connectionData": data}),
    )
    .await
}

async fn set_variable(csms: &MockCsms, component: Value, variable: &str, value: &str) -> Value {
    let answer = call(
        csms,
        "SetVariables",
        json!({"setVariableData": [{
            "component": component, "variable": {"name": variable}, "attributeValue": value,
        }]}),
    )
    .await;
    answer["setVariableResult"][0].clone()
}

async fn set_priority(csms: &MockCsms, value: &str) -> Value {
    set_variable(
        csms,
        json!({"name": "OCPPCommCtrlr"}),
        "NetworkConfigurationPriority",
        value,
    )
    .await
}

async fn assert_priority_on_slot_zero(csms: &MockCsms, expected: &str) {
    let answer = call(
        csms,
        "GetVariables",
        json!({"getVariableData": [
            {"component": {"name": "OCPPCommCtrlr"}, "variable": {"name": "NetworkConfigurationPriority"}},
            {"component": {"name": "OCPPCommCtrlr"}, "variable": {"name": "ActiveNetworkProfile"}},
        ]}),
    )
    .await;
    assert_eq!(answer["getVariableResult"][0]["attributeValue"], expected);
    assert_eq!(
        answer["getVariableResult"][1]["attributeValue"], "0",
        "the open link is still the one of slot 0"
    );
}

async fn reset(csms: &MockCsms) {
    let answer = call(csms, "Reset", json!({"type": "Immediate"})).await;
    assert_eq!(answer["status"], "Accepted");
}

async fn wait_boot(csms: &MockCsms, mark: usize) -> Value {
    csms.wait_for_call_after(mark, "BootNotification", |_| true, STEP)
        .await
        .expect("boot on this CSMS")
}

#[tokio::test]
async fn set_network_profile_checks_the_profile_before_storing_it() {
    let protocol = Protocol::V201;
    let csms = csms(protocol).await;
    let (station, task) = booted(&csms, protocol).await;
    let url = csms.url().to_owned();
    let wss = url.replacen("ws://", "wss://", 1);
    let cases = [
        (3, connection(&url, 0), "InvalidConfSlot"),
        (-1, connection(&url, 0), "InvalidConfSlot"),
        (1, connection(&wss, 1), "InvalidNetworkConf"),
        (1, connection(&url, 2), "InvalidNetworkConf"),
        // Security profile 1 without any password the station could send (B09.FR.16).
        (1, connection(&url, 1), "InvalidNetworkConf"),
        // An active slot cannot be replaced with an unusable TLS profile.
        (0, connection(&wss, 3), "InvalidNetworkConf"),
        (1, connection("not a url", 0), "InvalidNetworkConf"),
        (1, connection("http://host/ocpp", 0), "InvalidNetworkConf"),
        (
            1,
            connection("ws://user:pw@host/ocpp", 0),
            "InvalidNetworkConf",
        ),
        (
            1,
            json!({"ocppVersion": "OCPP16", "ocppTransport": "JSON", "ocppInterface": "Wired0",
                "ocppCsmsUrl": url, "messageTimeout": 30, "securityProfile": 0}),
            "InvalidNetworkConf",
        ),
        (
            1,
            json!({"ocppVersion": "OCPP20", "ocppTransport": "SOAP", "ocppInterface": "Wired0",
                "ocppCsmsUrl": url, "messageTimeout": 30, "securityProfile": 0}),
            "InvalidNetworkConf",
        ),
        (
            1,
            json!({"ocppVersion": "OCPP20", "ocppTransport": "JSON", "ocppInterface": "Wired0",
                "ocppCsmsUrl": url, "messageTimeout": 0, "securityProfile": 0}),
            "InvalidNetworkConf",
        ),
        (
            1,
            json!({"ocppVersion": "OCPP20", "ocppTransport": "JSON", "ocppInterface": "Wired0",
                "ocppCsmsUrl": url, "messageTimeout": 30, "securityProfile": 0,
                "apn": {"apn": "apn.example", "apnAuthentication": "AUTO"}}),
            "InvalidNetworkConf",
        ),
    ];
    for (slot, data, reason) in cases {
        let answer = set_profile(&csms, slot, data.clone()).await;
        assert_eq!(answer["status"], "Rejected", "{slot} {data}");
        assert_eq!(answer["statusInfo"]["reasonCode"], reason, "{slot} {data}");
    }
    let answer = set_profile(&csms, 2, connection("ws://other.example/ocpp", 0)).await;
    assert_eq!(answer["status"], "Accepted");
    let snapshot = wait_snapshot(&station, "slot 2 stored", |s| {
        s.network.profiles.iter().any(|p| p.slot == 2)
    })
    .await;
    // The snapshot of the accepted write comes after every rejected one.
    assert!(
        snapshot.network.profiles.iter().all(|p| p.slot != 1),
        "nothing was stored in slot 1: {:?}",
        snapshot.network.profiles
    );
    assert_eq!(snapshot.network.profiles.len(), 2);
    let stored = snapshot
        .network
        .profiles
        .iter()
        .find(|p| p.slot == 2)
        .unwrap();
    assert_eq!(stored.url, "ws://other.example/ocpp");
    assert!(!stored.command_line);
    assert_eq!(snapshot.network.priority, [0], "the priority is unchanged");
    stop(station, task).await;
}

#[tokio::test]
async fn a_lower_security_profile_is_refused() {
    let protocol = Protocol::V201;
    let csms = csms(protocol).await;
    let (station, task) = spawn(config(
        &csms
            .url()
            .replacen("ws://", "ws://CP-001:station-password-123@", 1),
        protocol,
    ));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    let snapshot = wait_booted(&station).await;
    assert_eq!(snapshot.security_profile, 1);
    let answer = set_profile(&csms, 1, connection(csms.url(), 0)).await;
    assert_eq!(answer["status"], "Rejected");
    assert_eq!(answer["statusInfo"]["reasonCode"], "NoSecurityDowngrade");
    let answer = set_profile(&csms, 1, connection(csms.url(), 1)).await;
    assert_eq!(answer["status"], "Accepted");
    stop(station, task).await;
}

#[tokio::test]
async fn the_priority_list_accepts_configured_slots_only() {
    let protocol = Protocol::V201;
    let csms = csms(protocol).await;
    let (station, task) = booted(&csms, protocol).await;
    let result = set_priority(&csms, "1,0").await;
    assert_eq!(result["attributeStatus"], "Rejected");
    assert_eq!(
        result["attributeStatusInfo"]["reasonCode"],
        "InvalidNetworkConf"
    );
    let result = set_priority(&csms, "0,0").await;
    assert_eq!(result["attributeStatus"], "Rejected");
    let answer = set_profile(&csms, 1, connection("ws://other.example/ocpp", 0)).await;
    assert_eq!(answer["status"], "Accepted");
    let result = set_priority(&csms, "1,0").await;
    assert_eq!(result["attributeStatus"], "RebootRequired");
    // On 2.0.1 only removals need no reboot.
    let result = set_priority(&csms, "1").await;
    assert_eq!(result["attributeStatus"], "Accepted");
    assert_priority_on_slot_zero(&csms, "1").await;
    // The 2.0.1 station has no NetworkConfiguration component.
    let result = set_variable(
        &csms,
        json!({"name": "NetworkConfiguration", "instance": "2"}),
        "OcppCsmsUrl",
        "ws://x/ocpp",
    )
    .await;
    assert_eq!(result["attributeStatus"], "UnknownComponent");
    stop(station, task).await;
}

/// B09.FR.20, FR.33 and FR.34. An added slot can take over on link loss without a reset.
#[tokio::test]
async fn a_valid_standby_slot_needs_no_reset_on_2_1() {
    let protocol = Protocol::V21;
    let primary = csms(protocol).await;
    let standby = csms(protocol).await;
    let (station, task) = booted(&primary, protocol).await;
    let slot = json!({"name": "NetworkConfiguration", "instance": "1"});

    // A profile 0 slot needs a plain WebSocket URL.
    let invalid = standby.url().replacen("ws://", "wss://", 1);
    let write = set_variable(&primary, slot.clone(), "OcppCsmsUrl", &invalid).await;
    assert_eq!(write["attributeStatus"], "Accepted");
    let refused = set_priority(&primary, "0,1").await;
    assert_eq!(refused["attributeStatus"], "Rejected");
    assert_eq!(
        refused["attributeStatusInfo"]["reasonCode"],
        "InvalidNetworkConf"
    );
    assert_priority_on_slot_zero(&primary, "0").await;

    let write = set_variable(&primary, slot, "OcppCsmsUrl", standby.url()).await;
    assert_eq!(write["attributeStatus"], "Accepted");
    for value in ["0,1", "0", "0,1"] {
        let result = set_priority(&primary, value).await;
        assert_eq!(result["attributeStatus"], "Accepted", "{value}");
        assert_priority_on_slot_zero(&primary, value).await;
    }
    assert_eq!(primary.connections(), 1);
    assert_eq!(standby.connections(), 0);
    let mark = standby.mark();
    timeout(STEP, primary.shutdown()).await.unwrap();
    let boot = wait_boot(&standby, mark).await;
    assert_eq!(boot["reason"], "PowerUp");
    wait_snapshot(&station, "booted on the standby slot", |s| {
        s.booted() && s.network.active_slot == 1
    })
    .await;
    stop(station, task).await;
}

/// B10: the new slot comes first, a reset makes the station boot at the new CSMS, and the old
/// one sees no further connection.
async fn migrates_after_a_reset(protocol: Protocol) {
    let old = csms(protocol).await;
    let new = csms(protocol).await;
    let (station, task) = booted(&old, protocol).await;
    let mut data = connection(new.url(), 0);
    if protocol == Protocol::V21 {
        data["ocppVersion"] = json!("OCPP21");
    }
    assert_eq!(set_profile(&old, 1, data).await["status"], "Accepted");
    assert_eq!(
        set_priority(&old, "1,0").await["attributeStatus"],
        if protocol == Protocol::V21 {
            "Accepted"
        } else {
            "RebootRequired"
        }
    );
    let mark = new.mark();
    reset(&old).await;
    let boot = wait_boot(&new, mark).await;
    assert_eq!(boot["reason"], "RemoteReset");
    wait_snapshot(&station, "booted on slot 1", |s| {
        s.booted() && s.network.active_slot == 1
    })
    .await;
    // The old CSMS goes away: the station stays with the new one.
    old.shutdown().await;
    let answer = call(
        &new,
        "GetVariables",
        json!({"getVariableData": [{"component": {"name": "OCPPCommCtrlr"},
            "variable": {"name": "ActiveNetworkProfile"}}]}),
    )
    .await;
    assert_eq!(answer["getVariableResult"][0]["attributeValue"], "1");
    assert_eq!(old.connections(), 1, "no new connection to the old CSMS");
    assert_eq!(new.connections(), 1);
    stop(station, task).await;
}

#[tokio::test]
async fn migration_to_a_new_csms_after_a_reset_2_0_1() {
    migrates_after_a_reset(Protocol::V201).await;
}

#[tokio::test]
async fn migration_to_a_new_csms_after_a_reset_2_1() {
    migrates_after_a_reset(Protocol::V21).await;
}

#[tokio::test]
async fn a_slot_that_fails_its_attempts_falls_back_to_the_next_entry() {
    let protocol = Protocol::V201;
    let csms = csms(protocol).await;
    let (station, task) = booted(&csms, protocol).await;
    assert_eq!(
        set_profile(&csms, 1, connection(&refused_url(), 0)).await["status"],
        "Accepted"
    );
    let result = set_variable(
        &csms,
        json!({"name": "OCPPCommCtrlr"}),
        "NetworkProfileConnectionAttempts",
        "2",
    )
    .await;
    assert_eq!(result["attributeStatus"], "Accepted");
    assert_eq!(
        set_priority(&csms, "1,0").await["attributeStatus"],
        "RebootRequired"
    );
    let mut logs = station.subscribe();
    let mark = csms.mark();
    reset(&csms).await;
    let boot = wait_boot(&csms, mark).await;
    assert_eq!(boot["reason"], "RemoteReset");
    assert_eq!(csms.connections(), 2);
    wait_snapshot(&station, "booted on slot 0", |s| {
        s.booted() && s.network.active_slot == 0
    })
    .await;
    let mut failures = 0;
    while let Ok(event) = logs.try_recv() {
        if let Event::Log(record) = event
            && record.text.starts_with("connection failed")
        {
            failures += 1;
        }
    }
    assert_eq!(failures, 2, "two attempts on slot 1 before slot 0");
    stop(station, task).await;
}

/// B10.FR.10: a reconnect over another slot boots although the registration was accepted.
#[tokio::test]
async fn a_reconnect_over_another_slot_boots_again() {
    let protocol = Protocol::V201;
    let old = csms(protocol).await;
    let new = csms(protocol).await;
    let (station, task) = booted(&old, protocol).await;
    assert_eq!(
        set_profile(&old, 1, connection(new.url(), 0)).await["status"],
        "Accepted"
    );
    assert_eq!(
        set_priority(&old, "1,0").await["attributeStatus"],
        "RebootRequired"
    );
    let mark = new.mark();
    old.drop_connection().expect("drop the link");
    let boot = wait_boot(&new, mark).await;
    assert_eq!(boot["reason"], "PowerUp");
    wait_snapshot(&station, "booted on slot 1", |s| {
        s.booted() && s.network.active_slot == 1
    })
    .await;
    // A lost link over the same slot does not boot.
    let mark = new.mark();
    new.drop_connection().expect("drop the link");
    new.wait_for_call_after(mark, "Heartbeat", |_| true, STEP)
        .await
        .expect("the reconnect resumes with a heartbeat");
    assert!(
        new.calls_since(mark)
            .iter()
            .all(|call| call.action != "BootNotification"),
        "no boot on the same slot"
    );
    stop(station, task).await;
}

/// The `NetworkConfiguration` rows of a full base report.
async fn full_report_network_rows(csms: &MockCsms) -> Vec<Value> {
    let mark = csms.mark();
    let answer = call(
        csms,
        "GetBaseReport",
        json!({"requestId": 4, "reportBase": "FullInventory"}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted");
    // The last chunk has no `tbc`.
    csms.wait_for_call_after(
        mark,
        "NotifyReport",
        |report| report["requestId"] == 4 && report.get("tbc").is_none(),
        STEP,
    )
    .await
    .expect("the last report chunk");
    csms.calls_since(mark)
        .into_iter()
        .filter(|call| call.action == "NotifyReport")
        .flat_map(|call| {
            call.payload["reportData"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|row| row["component"]["name"] == "NetworkConfiguration")
        .collect()
}

#[tokio::test]
async fn network_configuration_slots_are_device_model_variables_on_2_1() {
    let protocol = Protocol::V21;
    let old = csms(protocol).await;
    let new = csms(protocol).await;
    let (station, task) = booted(&old, protocol).await;
    let slot = |n: &str| json!({"name": "NetworkConfiguration", "instance": n});
    // Slot 0 is in the priority list: it cannot be changed (B09.FR.22).
    let result = set_variable(&old, slot("0"), "OcppCsmsUrl", new.url()).await;
    assert_eq!(result["attributeStatus"], "Rejected");
    assert_eq!(
        result["attributeStatusInfo"]["reasonCode"],
        "PriorityNetworkConf"
    );
    for (variable, value) in [
        ("OcppCsmsUrl", new.url()),
        ("SecurityProfile", "1"),
        ("Identity", "CP-NEW"),
        ("BasicAuthPassword", SECRET),
    ] {
        let result = set_variable(&old, slot("2"), variable, value).await;
        assert_eq!(result["attributeStatus"], "Accepted", "{variable}");
    }
    for (component, variable, status) in [
        (slot("2"), "VpnEnabled", "Rejected"),
        (slot("3"), "OcppCsmsUrl", "UnknownComponent"),
        (slot("2"), "Nope", "UnknownVariable"),
    ] {
        let result = set_variable(&old, component, variable, "true").await;
        assert_eq!(result["attributeStatus"], status, "{variable}");
    }
    let answer = call(
        &old,
        "GetVariables",
        json!({"getVariableData": [
            {"component": slot("2"), "variable": {"name": "OcppCsmsUrl"}},
            {"component": slot("2"), "variable": {"name": "BasicAuthPassword"}},
            {"component": slot("2"), "variable": {"name": "ApnEnabled"}},
            {"component": slot("0"), "variable": {"name": "OcppCsmsUrl"}},
        ]}),
    )
    .await;
    let results = &answer["getVariableResult"];
    assert_eq!(results[0]["attributeValue"], new.url());
    assert_eq!(results[1]["attributeStatus"], "Rejected");
    assert_eq!(results[1].get("attributeValue"), None);
    assert_eq!(results[2]["attributeValue"], "false");
    assert_eq!(results[3]["attributeValue"], old.url());
    // B09.FR.08: a full report lists the three slots.
    let rows = full_report_network_rows(&old).await;
    assert_eq!(rows.len(), 30, "{rows:?}");
    let password = rows
        .iter()
        .find(|row| {
            row["component"]["instance"] == "2" && row["variable"]["name"] == "BasicAuthPassword"
        })
        .expect("the password row");
    assert_eq!(password["variableAttribute"][0]["mutability"], "WriteOnly");
    assert_eq!(password["variableAttribute"][0].get("value"), None);
    assert_eq!(password["variableCharacteristics"]["minLimit"], 16.0);
    assert_eq!(password["variableCharacteristics"]["maxLimit"], 64.0);
    // The new slot enters the priority list and a reset moves the station there, with the
    // identity as the last path segment.
    assert_eq!(
        set_priority(&old, "2,0").await["attributeStatus"],
        "Accepted"
    );
    let mark = new.mark();
    reset(&old).await;
    wait_boot(&new, mark).await;
    let path = new
        .connection_log()
        .last()
        .expect("a connection")
        .path
        .clone();
    assert!(path.ends_with("/CP-NEW"), "{path}");
    let snapshot = wait_snapshot(&station, "booted on slot 2", |s| {
        s.booted() && s.network.active_slot == 2
    })
    .await;
    assert_eq!(snapshot.charge_point_id, "CP-001", "the station id stays");
    assert_eq!(snapshot.security_profile, 1);
    stop(station, task).await;
}

/// A URL with credentials would put a password into the state file and the snapshot.
#[tokio::test]
async fn a_slot_url_with_credentials_is_refused() {
    let protocol = Protocol::V21;
    let csms = csms(protocol).await;
    let (station, task) = booted(&csms, protocol).await;
    // The second one does not parse as a URL.
    for url in [
        format!("ws://CP-001:{SECRET}@host.example/ocpp"),
        format!("ws://CP-001:{SECRET}@[::1/ocpp"),
        format!("CP-001:{SECRET}@host.example"),
    ] {
        let result = set_variable(
            &csms,
            json!({"name": "NetworkConfiguration", "instance": "1"}),
            "OcppCsmsUrl",
            &url,
        )
        .await;
        assert_eq!(result["attributeStatus"], "Rejected", "{url}");
        assert_eq!(
            result["attributeStatusInfo"]["reasonCode"], "InvalidValue",
            "{url}"
        );
    }
    let answer = call(
        &csms,
        "GetVariables",
        json!({"getVariableData": [{"component": {"name": "NetworkConfiguration", "instance": "1"},
            "variable": {"name": "OcppCsmsUrl"}}]}),
    )
    .await;
    assert_eq!(answer["getVariableResult"][0]["attributeValue"], "");
    assert!(!format!("{:?}", station.snapshot()).contains(SECRET));
    stop(station, task).await;
}

#[tokio::test]
async fn invalid_network_password_writes_keep_the_previous_credential() {
    use crate::ws_support::{Negotiate, RawServer};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    let protocol = Protocol::V21;
    let old = csms(protocol).await;
    let mut new = RawServer::start(Negotiate::Select(protocol.token().to_owned())).await;
    let (station, task) = booted(&old, protocol).await;
    let mut data = connection(&new.url("/ocpp"), 1);
    let original = "aB7.".repeat(4);
    data["basicAuthPassword"] = json!(original);
    assert_eq!(
        set_profile(&old, 1, data.clone()).await["status"],
        "Accepted"
    );
    let slot = json!({"name": "NetworkConfiguration", "instance": "1"});
    let current = "aZ9*-_=:+|@.1234".repeat(4);
    let result = set_variable(&old, slot.clone(), "BasicAuthPassword", &current).await;
    assert_eq!(result["attributeStatus"], "Accepted");
    for (password, reason) in [
        ("s".repeat(15), "ValueOutOfRange"),
        (format!("{}!", "p".repeat(15)), "InvalidValue"),
        ("é".repeat(16), "InvalidValue"),
    ] {
        data["basicAuthPassword"] = json!(password);
        let response = set_profile(&old, 1, data.clone()).await;
        assert_eq!(response["status"], "Rejected");
        assert_eq!(response["statusInfo"]["reasonCode"], "InvalidNetworkConf");
        let result = set_variable(&old, slot.clone(), "BasicAuthPassword", &password).await;
        assert_eq!(result["attributeStatus"], "Rejected");
        assert_eq!(result["attributeStatusInfo"]["reasonCode"], reason);
        for reply in [response, result] {
            let text = reply.to_string();
            assert!(!text.contains(&password));
            assert!(!text.contains(&current));
        }
    }

    assert_eq!(
        set_priority(&old, "1").await["attributeStatus"],
        "RebootRequired"
    );
    reset(&old).await;
    let peer = new.next_peer().await;
    let expected = format!("Basic {}", STANDARD.encode(format!("CP-001:{current}")));
    assert!(peer.authorization.is_some_and(|header| header == expected));
    stop(station, task).await;
}

/// Secrets of a profile never reach the frame events or the log lines.
#[tokio::test]
async fn network_passwords_are_masked_in_frames_and_logs() {
    let protocol = Protocol::V21;
    let csms = csms(protocol).await;
    let (station, task) = booted(&csms, protocol).await;
    let mut events = station.subscribe();
    let mut data = connection(csms.url(), 1);
    data["ocppVersion"] = json!("OCPP21");
    data["basicAuthPassword"] = json!(SECRET);
    assert_eq!(set_profile(&csms, 1, data).await["status"], "Accepted");
    let result = set_variable(
        &csms,
        json!({"name": "NetworkConfiguration", "instance": "2"}),
        "BasicAuthPassword",
        SECRET,
    )
    .await;
    assert_eq!(result["attributeStatus"], "Accepted");
    // A last call: every frame and log line of the two above came before its answer.
    call(
        &csms,
        "GetVariables",
        json!({"getVariableData": [{
        "component": {"name": "OCPPCommCtrlr"}, "variable": {"name": "ActiveNetworkProfile"}}]}),
    )
    .await;
    let mut masked = 0;
    loop {
        let event = timeout(STEP, events.recv())
            .await
            .expect("events until the last answer")
            .expect("the station runs");
        let (text, last) = match &event {
            Event::Frame(record) => {
                let text = record.frame.to_string();
                let last = record.frame[0] == 3 && text.contains("ActiveNetworkProfile");
                (text, last)
            }
            Event::Log(record) => (record.text.clone(), false),
            Event::StateChanged => continue,
        };
        assert!(!text.contains(SECRET), "{text}");
        if text.contains("\"***\"") {
            masked += 1;
        }
        if last {
            break;
        }
    }
    assert_eq!(masked, 2, "both CALLs carried a masked password");
    assert!(format!("{:?}", station.snapshot()).find(SECRET).is_none());
    stop(station, task).await;
}

#[tokio::test]
async fn profiles_survive_a_restart_with_the_password_in_the_secrets_file() {
    let protocol = Protocol::V21;
    let csms = csms(protocol).await;
    let dir = tempfile::tempdir().expect("state directory");
    let persistent = || {
        let mut config = config(csms.url(), protocol);
        config.persist = true;
        config.with_state_dir(dir.path())
    };
    let (station, task) = spawn(persistent());
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    let mut data = connection("ws://other.example/ocpp", 1);
    data["ocppVersion"] = json!("OCPP21");
    data["identity"] = json!("CP-OTHER");
    data["basicAuthPassword"] = json!(SECRET);
    assert_eq!(set_profile(&csms, 1, data).await["status"], "Accepted");
    stop(station, task).await;

    let mut state_text = String::new();
    let mut secrets_text = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        if name.ends_with(".station2.secrets.json") {
            secrets_text = text;
        } else if name.ends_with(".station2.json") {
            state_text = text;
        }
    }
    assert!(
        state_text.contains("ws://other.example/ocpp"),
        "{state_text}"
    );
    assert!(state_text.contains("CP-OTHER"));
    assert!(
        !state_text.contains(SECRET),
        "no password in the state file"
    );
    assert!(secrets_text.contains(SECRET), "the password is a secret");

    let (station, task) = spawn(persistent());
    let snapshot = station.snapshot();
    let restored = snapshot
        .network
        .profiles
        .iter()
        .find(|profile| profile.slot == 1)
        .expect("slot 1 restored");
    assert_eq!(restored.identity.as_deref(), Some("CP-OTHER"));
    assert_eq!(restored.security_profile, 1);
    assert!(restored.has_password);
    stop(station, task).await;
}
