//! Exercise the real credential update on disposable Basic Auth sessions.

use std::sync::Arc;
use std::time::Duration;

use kirby_csms_core::{
    CsmsConfig, CsmsHandle, CsmsServer, Fault, PasswordChange, Reply, SecurityProfile,
    SubprotocolPolicy,
};
use kirby_ocpp_core::scenario::{
    Action, Action2, CancelToken, Scenario, ScenarioProgress, StepStatus, Vars,
    run_scenario_subscribed,
};
use kirby_ocpp_core::{Station2, SystemClock};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::{RUN_WAIT, checks_dir, config, station_id, test_password};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Update,
    FixedUrl,
    DifferentProtocol,
    Unchanged,
    RejectedBoot,
    MissingStatusAck,
}

async fn operator(
    csms: &CsmsHandle,
    id: &str,
    old: &str,
    next: &str,
    case: Case,
    mut progress: mpsc::UnboundedReceiver<ScenarioProgress>,
) {
    let mut sent = false;
    while let Some(event) = progress.recv().await {
        let line = serde_json::to_string(&event).unwrap();
        assert!(!line.contains(old) && !line.contains(next));
        if let ScenarioProgress::ManualAction { call, example, .. } = event {
            assert!(example.is_none());
            assert!(!sent);
            assert_eq!(call, "SetVariables");
            let session = csms.connected_session(id).unwrap();
            match case {
                Case::RejectedBoot => csms.inject(Fault::reply(
                    "BootNotification",
                    Reply::Result(json!({
                        "status": "Rejected", "interval": 300, "currentTime": "2026-12-01T00:00:00Z"
                    })),
                )),
                Case::MissingStatusAck => csms.inject(Fault::call_error("StatusNotification")),
                _ => {}
            }
            if case == Case::Unchanged {
                let payload = json!({"setVariableData": [{
                    "component":{"name":"SecurityCtrlr"}, "variable":{"name":"BasicAuthPassword"}, "attributeValue":old
                }]});
                let reply = csms
                    .call_session_timeout(&session, &call, payload, Duration::from_secs(5))
                    .await
                    .unwrap();
                assert!(reply.to_json_string().contains("Accepted"));
            } else {
                let outcome = csms
                    .rotate_basic_password(&session, next, Duration::from_secs(5))
                    .await
                    .unwrap();
                assert_eq!(outcome, PasswordChange::Accepted);
            }
            sent = true;
        }
    }
    assert_eq!(
        sent,
        !matches!(case, Case::FixedUrl | Case::DifferentProtocol)
    );
}

async fn exercise(set: &str, case: Case) {
    let mut scenario = Scenario::load(&checks_dir(set).join("TC_A_09_CSMS.toml")).unwrap();
    // Bound the waits that intentionally cannot match on the negative paths.
    for step in &mut scenario.steps {
        match &mut step.action {
            Action::V201(action) if matches!(case, Case::Unchanged | Case::FixedUrl) => {
                if let Action2::WaitFor { timeout_ms, .. } = &mut **action {
                    *timeout_ms = 1000;
                }
            }
            Action::ExpectReply {
                call, timeout_ms, ..
            } if matches!(case, Case::RejectedBoot | Case::MissingStatusAck)
                && call != "SetVariables" =>
            {
                *timeout_ms = 1000;
            }
            _ => {}
        }
    }
    let id = station_id();
    let old = test_password();
    let replacement = test_password();
    let protocol = scenario.protocol();
    let mut server = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    let negotiated = if case == Case::DifferentProtocol {
        if protocol == kirby_csms_core::Protocol::V21 {
            "ocpp2.0.1"
        } else {
            "ocpp2.1"
        }
    } else {
        protocol.token()
    };
    server.subprotocol = SubprotocolPolicy::Require(negotiated.to_owned());
    server.security.profile = SecurityProfile::BasicAuth;
    server.security.keys.insert(id.clone(), old.clone());
    let csms = CsmsServer::start(server).await.unwrap();
    let mut station = config(&csms.local_addr().to_string(), protocol, &id);
    station.url = format!("ws://{id}:{old}@{}/ocpp", csms.local_addr());
    station.bootstrap_basic_auth = case != Case::FixedUrl;
    negotiated.clone_into(&mut station.ws_subprotocol);
    let (handle, task) = Station2::spawn(station, Arc::new(SystemClock));
    let events = handle.subscribe();
    let frames = handle.subscribe();
    handle.connect().await.unwrap();
    super::auth::first_status(frames).await;
    let first = csms.connected_session(&id).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let run = async {
        let report = run_scenario_subscribed(
            &handle,
            &scenario,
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
    let (report, ()) = tokio::join!(run, operator(&csms, &id, &old, &replacement, case, rx));
    let history = csms.history(&id).unwrap();
    let encoded = serde_json::to_string(&report).unwrap();
    for key in [&old, &replacement] {
        assert!(!encoded.contains(key));
        assert!(
            history
                .iter()
                .all(|entry| !entry.frame.to_json_string().contains(key))
        );
        assert!(!format!("{:?}", handle.snapshot()).contains(key));
    }
    let expected = match case {
        Case::Update => None,
        Case::FixedUrl | Case::Unchanged | Case::DifferentProtocol => Some("wait_for"),
        Case::RejectedBoot => Some("BootNotification"),
        Case::MissingStatusAck => Some("StatusNotification"),
    };
    let failure = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)));
    assert_eq!(
        failure.map(|s| s.detail.action.as_str()),
        expected,
        "{set} {case:?}: {encoded}"
    );
    assert_eq!(report.passed, expected.is_none());
    if case == Case::Update {
        assert_ne!(csms.connected_session(&id).unwrap(), first);
        assert!(handle.snapshot().booted());
    }
    handle.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn password_rotation_covers_the_new_boot_and_the_real_login() {
    for set in ["v201/security/manual", "v21/security/manual"] {
        for case in [
            Case::Update,
            Case::FixedUrl,
            Case::DifferentProtocol,
            Case::Unchanged,
            Case::RejectedBoot,
            Case::MissingStatusAck,
        ] {
            timeout(RUN_WAIT, exercise(set, case))
                .await
                .expect("password check deadline");
        }
    }
}
