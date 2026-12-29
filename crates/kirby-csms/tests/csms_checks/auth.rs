//! Basic authentication checks run against a fresh loopback listener for each station.

use std::sync::Arc;

use kirby_csms_core::{
    CsmsConfig, CsmsHandle, CsmsServer, Fault, Frame, Reply, SecurityProfile, SubprotocolPolicy,
    server_config_from_pem,
};
use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::scenario::{
    Action, CancelToken, Scenario, ScenarioProgress, ScenarioReport, StepStatus, Vars,
    run_scenario_subscribed,
};
use kirby_ocpp_core::station::{Direction, Event};
use kirby_ocpp_core::station2::{Command2, Station2Handle};
use kirby_ocpp_core::ws::ConnectionState;
use kirby_ocpp_core::{Station2, SystemClock};
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;

use super::{RUN_WAIT, checks_dir, config, station_id, test_password};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setup {
    Url,
    DeviceModelTls,
    Unauthenticated,
    RejectedBoot,
    StatusError,
    Resumed,
    SecondBootRejected,
    SecondStatusError,
    FreshBoot,
}

fn reject_boot(csms: &CsmsHandle) {
    csms.inject(Fault::reply(
        "BootNotification",
        Reply::Result(json!({
            "status": "Rejected", "interval": 300, "currentTime": "2026-12-01T00:00:00Z"
        })),
    ));
}

async fn set_password(station: &Station2Handle, password: &str) {
    station
        .send(Command2::SetVariable {
            component: serde_json::from_value(json!({"name": "SecurityCtrlr"})).unwrap(),
            variable: serde_json::from_value(json!({"name": "BasicAuthPassword"})).unwrap(),
            value: password.to_owned(),
        })
        .await
        .unwrap();
}

// Keep the entire first exchange in the scenario subscription.
pub(super) async fn first_status(mut frames: broadcast::Receiver<Event>) {
    loop {
        if let Event::Frame(frame) = frames.recv().await.unwrap()
            && frame.direction == Direction::In
            && frame.action.as_deref() == Some("StatusNotification")
        {
            return;
        }
    }
}

async fn next_session(
    csms: &CsmsHandle,
    station: &Station2Handle,
    setup: Setup,
    frames: broadcast::Receiver<Event>,
) {
    first_status(frames).await;
    let id = &station.config().charge_point_id;
    let hold = csms.hold_offline(id, RUN_WAIT).await.unwrap();
    hold.reconnect(RUN_WAIT).await.unwrap();
    station
        .watch_snapshot()
        .wait_for(|s| s.basic_auth && s.last_heartbeat_at.is_some())
        .await
        .unwrap();
    assert!(csms.accepted_boot(id, station.config().protocol).is_none());
    match setup {
        Setup::Resumed => return,
        Setup::SecondBootRejected => reject_boot(csms),
        Setup::SecondStatusError => {
            // This status is on the current socket but precedes the boot under test.
            station
                .send(Command2::StatusNotification {
                    evse: 1,
                    connector: 1,
                })
                .await
                .unwrap();
            csms.inject(Fault::call_error("StatusNotification"));
        }
        Setup::FreshBoot => {}
        _ => unreachable!(),
    }
    station.send(Command2::Boot).await.unwrap();
}

async fn run(scenario: &Scenario, setup: Setup) -> ScenarioReport {
    let id = station_id();
    let password = test_password();
    let protocol = scenario.protocol();
    let mut server = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    server.subprotocol = SubprotocolPolicy::Require(protocol.token().to_owned());
    if setup != Setup::Unauthenticated {
        server.security.profile = SecurityProfile::BasicAuth;
        server.security.keys.insert(id.clone(), password.clone());
    }
    let public_cert = if setup == Setup::DeviceModelTls {
        let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = pair.cert.pem();
        server.tls = Some(
            server_config_from_pem(cert.as_bytes(), pair.signing_key.serialize_pem().as_bytes())
                .unwrap(),
        );
        server.security.profile = SecurityProfile::BasicAuthTls;
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), cert).unwrap();
        Some(file)
    } else {
        None
    };
    let profile = server.security.profile;
    let csms = CsmsServer::start(server).await.unwrap();
    let mut station = config(&csms.local_addr().to_string(), protocol, &id);
    station.reconnect.initial_delay_ms = 25;
    if let Some(cert) = &public_cert {
        station.url = format!("{}/ocpp", csms.url());
        station.tls.ca_file = Some(cert.path().to_owned());
    } else if setup != Setup::Unauthenticated {
        let mut url = url::Url::parse(&station.url).unwrap();
        url.set_username(&id).unwrap();
        url.set_password(Some(&password)).unwrap();
        station.url = url.into();
    }
    if setup == Setup::RejectedBoot {
        reject_boot(&csms);
    }
    if setup == Setup::StatusError {
        csms.inject(Fault::call_error("StatusNotification"));
    }
    let (handle, task) = Station2::spawn(station, Arc::new(SystemClock));
    if setup == Setup::DeviceModelTls {
        set_password(&handle, &password).await;
    }
    let events = handle.subscribe();
    let first = handle.subscribe();
    handle.connect().await.unwrap();
    handle
        .watch_snapshot()
        .wait_for(LinkSnapshot::boot_answered)
        .await
        .unwrap();
    if matches!(
        setup,
        Setup::Resumed | Setup::SecondBootRejected | Setup::SecondStatusError | Setup::FreshBoot
    ) {
        next_session(&csms, &handle, setup, first).await;
    }
    let session = csms.connected_session(&id).unwrap();
    assert_eq!(session.protocol_kind(), Some(protocol));
    assert_eq!(csms.security_profile(), profile);
    assert_eq!(handle.snapshot().security_profile, profile.number());
    let report = run_scenario_subscribed(
        &handle,
        scenario,
        &CancelToken::new(),
        None,
        &Vars::default(),
        1,
        events,
    )
    .await;
    assert_eq!(csms.connected_session(&id), Some(session));
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    let snapshot = serde_json::to_value(handle.snapshot()).unwrap();
    assert!(snapshot.get("basic_auth_boot").is_none());
    assert!(!format!("{handle:?}").contains(&password));
    assert!(!format!("{:?}", handle.snapshot()).contains(&password));
    handle.disconnect().await.unwrap();
    handle
        .watch_snapshot()
        .wait_for(|s| s.connection == ConnectionState::Disconnected)
        .await
        .unwrap();
    assert!(!handle.snapshot().basic_auth);
    handle.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    report
}

fn scenarios() -> impl Iterator<Item = Scenario> {
    ["v201/security", "v21/security"]
        .map(|set| Scenario::load(&checks_dir(set).join("TC_A_01_CSMS.toml")).unwrap())
        .into_iter()
}

#[tokio::test]
async fn basic_auth_uses_the_url_or_the_station_password_over_verified_tls() {
    for scenario in scenarios() {
        for setup in [Setup::Url, Setup::DeviceModelTls] {
            let report = timeout(RUN_WAIT, run(&scenario, setup)).await.unwrap();
            assert!(report.passed);
        }
    }
}

#[tokio::test]
async fn basic_auth_requires_credentials_an_accepted_boot_and_a_status_reply() {
    for mut scenario in scenarios() {
        // A mismatched reply keeps the step waiting in case another reply matches.
        for step in &mut scenario.steps {
            if let Action::ExpectReply { timeout_ms, .. } = &mut step.action {
                *timeout_ms = 1000;
            }
        }
        for (setup, step) in [
            (Setup::Unauthenticated, 0),
            (Setup::RejectedBoot, 1),
            (Setup::StatusError, 2),
        ] {
            let report = timeout(RUN_WAIT, run(&scenario, setup)).await.unwrap();
            assert!(!report.passed);
            assert!(matches!(report.steps[step].status, StepStatus::Failed(_)));
            if step > 0 {
                assert!(report.steps[step].detail.actual.is_some());
            }
        }
    }
}

#[tokio::test]
async fn basic_auth_requires_a_boot_and_status_on_the_current_connection() {
    for mut scenario in scenarios() {
        for step in &mut scenario.steps {
            if let Action::ExpectReply { timeout_ms, .. } = &mut step.action {
                *timeout_ms = 250;
            }
        }
        for (setup, failed) in [
            (Setup::Resumed, 0),
            (Setup::SecondBootRejected, 1),
            (Setup::SecondStatusError, 2),
        ] {
            let report = timeout(RUN_WAIT, run(&scenario, setup)).await.unwrap();
            assert!(!report.passed, "an earlier session supplied the answer");
            assert!(matches!(report.steps[failed].status, StepStatus::Failed(_)));
            if failed > 0 {
                assert!(report.steps[failed].detail.actual.is_some());
            }
        }
        let report = timeout(RUN_WAIT, run(&scenario, Setup::FreshBoot))
            .await
            .unwrap();
        assert!(report.passed);
    }
}

#[tokio::test]
async fn basic_auth_without_a_boot_constraint_preserves_the_subscribed_history() {
    let scenario = Scenario::from_toml(
        r#"
name = "reconnect"
ocpp_version = "2.0.1"
[[steps]]
action = "wait_for"
condition = { kind = "basic_auth" }
[[steps]]
action = "expect_reply"
call = "BootNotification"
match = { status = "Accepted" }
"#,
    )
    .unwrap();
    let report = timeout(RUN_WAIT, run(&scenario, Setup::Resumed))
        .await
        .unwrap();
    assert!(report.passed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Update {
    Rejected,
    Unauthenticated,
    WrongVariable,
    WrongAttribute,
    HeartbeatError,
    RejectedBoot,
    StatusError,
}

impl Update {
    fn failure(self) -> Option<&'static str> {
        match self {
            Self::Rejected => None,
            Self::Unauthenticated => Some("wait_for"),
            Self::WrongVariable | Self::WrongAttribute => Some("manual_action"),
            Self::HeartbeatError => Some("heartbeat"),
            Self::RejectedBoot => Some("BootNotification"),
            Self::StatusError => Some("StatusNotification"),
        }
    }
}

async fn request_update(
    csms: &CsmsHandle,
    id: &str,
    password: &str,
    case: Update,
    mut progress: mpsc::UnboundedReceiver<ScenarioProgress>,
) {
    let mut sent = false;
    while let Some(event) = progress.recv().await {
        assert!(!serde_json::to_string(&event).unwrap().contains(password));
        if let ScenarioProgress::ManualAction { call, example, .. } = event {
            assert!(!sent);
            assert_eq!(call, "SetVariables");
            let mut request = example.unwrap();
            assert_eq!(request["setVariableData"].as_array().unwrap().len(), 1);
            let data = &mut request["setVariableData"][0];
            assert_eq!(data["component"]["name"], "SecurityCtrlr");
            assert_eq!(data["variable"]["name"], "BasicAuthPassword");
            assert!(matches!(data["attributeValue"].as_str(), Some("")));
            match case {
                Update::WrongVariable => data["variable"]["name"] = json!("Identity"),
                Update::WrongAttribute => data["attributeType"] = json!("MinSet"),
                _ => {}
            }
            let reply = csms.call(id, &call, request).await.unwrap();
            let Frame::CallResult { payload, .. } = reply else {
                panic!("SetVariables must return a CALLRESULT");
            };
            let result = &payload["setVariableResult"][0];
            assert_eq!(result["component"]["name"], "SecurityCtrlr");
            assert_eq!(result["variable"]["name"], "BasicAuthPassword");
            assert_eq!(result["attributeStatus"], "Rejected");
            sent = true;
        }
    }
    assert_eq!(sent, case != Update::Unauthenticated);
}

async fn password_update(set: &str, case: Update) {
    let mut check = Scenario::load(&checks_dir(set).join("TC_A_10_CSMS.toml")).unwrap();
    for step in &mut check.steps {
        match &mut step.action {
            Action::ManualAction { timeout_ms, .. } if case.failure() == Some("manual_action") => {
                *timeout_ms = 500;
            }
            Action::ExpectReply {
                call, timeout_ms, ..
            } if Some(call.as_str()) == case.failure() => *timeout_ms = 500,
            _ => {}
        }
    }
    let id = station_id();
    let password = test_password();
    let protocol = check.protocol();
    let mut server = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    server.subprotocol = SubprotocolPolicy::Require(protocol.token().to_owned());
    if case != Update::Unauthenticated {
        server.security.profile = SecurityProfile::BasicAuth;
        server.security.keys.insert(id.clone(), password.clone());
    }
    let csms = CsmsServer::start(server).await.unwrap();
    let station = config(&csms.local_addr().to_string(), protocol, &id);
    let (handle, task) = Station2::spawn(station, Arc::new(SystemClock));
    if case != Update::Unauthenticated {
        set_password(&handle, &password).await;
    }
    let events = handle.subscribe();
    let frames = handle.subscribe();
    handle.connect().await.unwrap();
    first_status(frames).await;
    let first = csms.connected_session(&id).unwrap();
    match case {
        Update::RejectedBoot => reject_boot(&csms),
        Update::StatusError => csms.inject(Fault::call_error("StatusNotification")),
        Update::HeartbeatError => csms.inject(Fault::call_error("Heartbeat")),
        _ => {}
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let operator = request_update(&csms, &id, &password, case, rx);
    let run = async {
        let report = run_scenario_subscribed(
            &handle,
            &check,
            &CancelToken::new(),
            Some(&tx),
            &Vars::default(),
            1,
            events,
        )
        .await;
        drop(tx);
        report
    };
    let (report, ()) = tokio::join!(run, operator);
    let current = csms.connected_session(&id).unwrap();
    assert_eq!(
        current != first,
        matches!(
            case,
            Update::Rejected | Update::RejectedBoot | Update::StatusError
        ),
        "{set} {case:?}"
    );
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    handle.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    let failure = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)));
    assert_eq!(
        failure.map(|step| step.detail.action.as_str()),
        case.failure(),
        "{set} {case:?}"
    );
    if case == Update::WrongAttribute {
        let actual = failure.unwrap().detail.actual.as_deref().unwrap();
        assert!(actual.contains(kirby_ocpp_core::ocpp::REDACTED));
    }
    assert_eq!(report.passed, case.failure().is_none(), "{set} {case:?}");
}

#[tokio::test]
async fn rejected_password_update_requires_communication_and_a_fresh_authenticated_boot() {
    for set in ["v201/security/manual", "v21/security/manual"] {
        for case in [
            Update::Rejected,
            Update::Unauthenticated,
            Update::WrongVariable,
            Update::WrongAttribute,
            Update::HeartbeatError,
            Update::RejectedBoot,
            Update::StatusError,
        ] {
            timeout(RUN_WAIT, password_update(set, case))
                .await
                .unwrap_or_else(|_| panic!("{set} {case:?} timed out"));
        }
    }
}
