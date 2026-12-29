//! Run the certificate checks with a fresh station and an in-memory test CA.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kirby_csms_core::{
    CsmsConfig, CsmsEvent, CsmsHandle, CsmsServer, Direction, ErrorCode, Frame, Reply,
    SecurityProfile, SigningCa, SubprotocolPolicy, server_config_from_pem,
};
use kirby_ocpp_core::scenario::{
    Action, Action2, CancelToken, Scenario, ScenarioProgress, StepStatus, Vars,
    run_scenario_subscribed,
};
use kirby_ocpp_core::{Snapshot2, Station2, SystemClock};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType, IsCa, Issuer,
    KeyPair, KeyUsagePurpose,
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;

use super::{RUN_WAIT, checks_dir, config, mtls::MutualTls, station_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Renewed,
    NoClientRequest,
    V2g,
    Untrusted,
    WrongKey,
    DifferentCsr,
    OtherV2gRoot,
    OtherClientRoot,
    Invalid,
    RefusedCsr,
    EventError,
    EarlierEvent,
}

impl Case {
    fn v2g(self) -> bool {
        matches!(
            self,
            Self::V2g | Self::Untrusted | Self::WrongKey | Self::DifferentCsr | Self::OtherV2gRoot
        )
    }

    fn client(self) -> bool {
        matches!(
            self,
            Self::Renewed | Self::NoClientRequest | Self::OtherClientRoot
        )
    }

    fn failure(self) -> Option<&'static str> {
        match self {
            Self::Renewed | Self::V2g | Self::Invalid => None,
            Self::NoClientRequest
            | Self::Untrusted
            | Self::WrongKey
            | Self::DifferentCsr
            | Self::OtherV2gRoot
            | Self::OtherClientRoot => Some("wait_for"),
            Self::RefusedCsr => Some("SignCertificate"),
            Self::EventError | Self::EarlierEvent => Some("SecurityEventNotification"),
        }
    }
}

fn ca_params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params
}

/// Issue a subordinate CA and a valid chain for a different key under the same test root.
fn test_ca() -> (String, SigningCa, String) {
    let root = ca_params("V2G test root");
    let root_key = KeyPair::generate().unwrap();
    let root_pem = root.self_signed(&root_key).unwrap().pem();
    let issuer = Issuer::new(root, root_key);
    let sub = ca_params("V2G test issuer");
    let key = KeyPair::generate().unwrap();
    let sub_pem = sub.signed_by(&key, &issuer).unwrap().pem();
    let signing_ca = SigningCa::from_pem(&sub_pem, &key.serialize_pem()).unwrap();
    let mut leaf = CertificateParams::default();
    leaf.distinguished_name
        .push(DnType::CommonName, "TEST-SECC");
    let wrong = leaf
        .signed_by(&KeyPair::generate().unwrap(), &Issuer::new(sub, key))
        .unwrap();
    (root_pem, signing_ca, wrong.pem() + &sub_pem)
}

async fn command(csms: &CsmsHandle, id: &str, action: &str, payload: Value, status: &str) {
    let answer = csms.call(id, action, payload).await.unwrap();
    let Frame::CallResult { payload, .. } = answer else {
        panic!("{action} did not receive a CALLRESULT");
    };
    assert_eq!(payload["status"], status, "{action}");
}

/// Observe the actual answer to the automatic CertificateSigned CALL, paired by ID.
async fn check_signing(
    csms: &CsmsHandle,
    id: &str,
    case: Case,
    mut events: broadcast::Receiver<CsmsEvent>,
    wrong_chain: String,
) {
    if case == Case::NoClientRequest {
        return;
    }
    let mut pending = None;
    let mut first = (case == Case::DifferentCsr).then(|| csms.defer_signing(id).unwrap());
    loop {
        let CsmsEvent::Frame {
            station,
            direction,
            frame,
            ..
        } = events.recv().await.unwrap()
        else {
            continue;
        };
        assert_eq!(station, id);
        if case == Case::EarlierEvent {
            match (direction, frame) {
                (
                    Direction::In,
                    Frame::Call {
                        id,
                        action,
                        payload,
                    },
                ) if action == "SecurityEventNotification"
                    && payload["type"] == "InvalidChargingStationCertificate" =>
                {
                    pending = Some(id);
                }
                (Direction::Out, Frame::CallError { id, .. }) if pending.as_ref() == Some(&id) => {
                    return;
                }
                _ => {}
            }
            continue;
        }
        match (direction, frame) {
            (
                Direction::In,
                Frame::Call {
                    action, payload, ..
                },
            ) if action == "SignCertificate" => {
                let csr = payload["csr"].as_str().expect("CSR");
                CertificateSigningRequestParams::from_pem(csr).expect("a signed CSR");
                if !case.v2g() && !case.client() {
                    return;
                }
                if case == Case::WrongKey || first.is_some() {
                    let mut signed =
                        json!({"certificateType":"V2GCertificate", "certificateChain":wrong_chain});
                    if let Some(request) = payload.get("requestId") {
                        signed["requestId"] = request.clone();
                    }
                    command(csms, id, "CertificateSigned", signed, "Rejected").await;
                    if first.take().is_none() {
                        return;
                    }
                    // Sign only the second request. Its accepted certificate must not
                    // satisfy the check for the first key.
                    command(
                        csms,
                        id,
                        "TriggerMessage",
                        json!({"requestedMessage":"SignV2GCertificate"}),
                        "Accepted",
                    )
                    .await;
                    pending = None;
                }
            }
            (Direction::Out, Frame::Call { id, action, .. })
                if action == "CertificateSigned" && (case.v2g() || case.client()) =>
            {
                pending = Some(id);
            }
            (Direction::In, Frame::CallResult { id, payload }) if pending.as_ref() == Some(&id) => {
                if case == Case::DifferentCsr && payload["status"] == "Rejected" {
                    continue;
                }
                let expected = if case == Case::Untrusted {
                    "Rejected"
                } else {
                    "Accepted"
                };
                assert_eq!(payload["status"], expected);
                return;
            }
            _ => {}
        }
    }
}

fn scenario(set: &str, case: Case) -> Scenario {
    let file = if case.client() {
        "TC_A_11_CSMS.toml"
    } else if case.v2g() {
        "TC_A_12_CSMS.toml"
    } else {
        "TC_A_14_CSMS.toml"
    };
    let mut check = Scenario::load(&checks_dir(set).join("security/manual").join(file)).unwrap();
    for step in &mut check.steps {
        match &mut step.action {
            Action::ExpectReply {
                call, timeout_ms, ..
            } if Some(call.as_str()) == case.failure() => {
                *timeout_ms = 1_000;
            }
            Action::V201(action) if case.failure() == Some("wait_for") => {
                if let Action2::WaitFor { timeout_ms, .. } = action.as_mut() {
                    *timeout_ms = 1_000;
                }
            }
            _ => {}
        }
    }
    check
}

fn v2g_signing(case: Case, server: &mut CsmsConfig, vars: &mut Vars) -> (String, String) {
    let (root, signer, wrong) = test_ca();
    let trusted = if matches!(case, Case::Untrusted | Case::OtherV2gRoot) {
        test_ca().0
    } else {
        root.clone()
    };
    vars.insert("v2g_root_certificate", Value::String(trusted))
        .unwrap();
    if case != Case::WrongKey {
        server.signing_ca = Some(Arc::new(signer));
    }
    (wrong, root)
}

/// A verified server connection with a client identity available but never requested.
fn server_only_tls(server: &mut CsmsConfig) -> tempfile::NamedTempFile {
    let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let certificate = pair.cert.pem();
    server.tls = Some(
        server_config_from_pem(
            certificate.as_bytes(),
            pair.signing_key.serialize_pem().as_bytes(),
        )
        .unwrap(),
    );
    server.security.profile = SecurityProfile::None;
    let public = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(public.path(), certificate).unwrap();
    public
}

async fn run_operator(
    csms: &CsmsHandle,
    id: &str,
    mut rx: mpsc::UnboundedReceiver<ScenarioProgress>,
    case: Case,
    other_root: &str,
) {
    while let Some(event) = rx.recv().await {
        if let ScenarioProgress::ManualAction { call, example, .. } = event {
            if call == "TriggerMessage" && case == Case::EarlierEvent {
                command(
                    csms,
                    id,
                    "CertificateSigned",
                    json!({"certificateChain":"earlier invalid chain"}),
                    "Rejected",
                )
                .await;
            }
            if call == "TriggerMessage"
                && matches!(case, Case::OtherV2gRoot | Case::OtherClientRoot)
            {
                let kind = if case.v2g() {
                    "V2GRootCertificate"
                } else {
                    "CSMSRootCertificate"
                };
                command(
                    csms,
                    id,
                    "InstallCertificate",
                    json!({"certificateType":kind, "certificate":other_root}),
                    "Accepted",
                )
                .await;
            }
            let expected = if call == "CertificateSigned" {
                "Rejected"
            } else {
                "Accepted"
            };
            command(csms, id, &call, example.unwrap(), expected).await;
        }
    }
}

fn scripted_results(csms: &CsmsHandle, case: Case) {
    if case == Case::RefusedCsr {
        csms.respond("SignCertificate", |_| {
            Reply::Result(json!({"status":"Rejected"}))
        });
    }
    if matches!(case, Case::EventError | Case::EarlierEvent) {
        let seen = AtomicBool::new(case == Case::EventError);
        csms.respond("SecurityEventNotification", move |request| {
            if request["type"] == "InvalidChargingStationCertificate"
                && seen.swap(true, Ordering::Relaxed)
            {
                Reply::Error(ErrorCode::InternalError, "test error".to_owned())
            } else {
                Reply::Result(json!({}))
            }
        });
    }
}

async fn exercise(set: &str, case: Case) {
    let check = scenario(set, case);
    let id = station_id();
    let protocol = check.protocol();
    let mut vars = Vars::new();
    let mut server = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    server.subprotocol = SubprotocolPolicy::Require(protocol.token().to_owned());
    let (mut wrong_chain, mut other_root) = (String::new(), String::new());
    if case.v2g() {
        (wrong_chain, other_root) = v2g_signing(case, &mut server, &mut vars);
    }
    let tls = case
        .client()
        .then(|| MutualTls::configure(&mut server, &id, true));
    let server_only = (case == Case::NoClientRequest).then(|| server_only_tls(&mut server));
    let csms = CsmsServer::start(server).await.unwrap();
    scripted_results(&csms, case);
    let mut station = config(&csms.local_addr().to_string(), protocol, &id);
    if let Some(tls) = &tls {
        station.url = format!("{}/ocpp", csms.url());
        station.tls = tls.station_tls();
        let trusted = if case == Case::OtherClientRoot {
            other_root = tls.root_pem();
            test_ca().0
        } else {
            tls.root_pem()
        };
        vars.insert("csms_root_certificate", Value::String(trusted))
            .unwrap();
        if let Some(public) = &server_only {
            station.tls.ca_file = Some(public.path().to_owned());
        }
    }
    let (handle, task) = Station2::spawn(station, Arc::new(SystemClock));
    let events = handle.subscribe();
    let signing = check_signing(&csms, &id, case, csms.subscribe(), wrong_chain);
    handle.connect().await.unwrap();
    handle
        .watch_snapshot()
        .wait_for(Snapshot2::booted)
        .await
        .unwrap();
    let initial = csms.connected_session(&id).unwrap();
    assert!(
        handle.snapshot().certificates.is_empty(),
        "start with an empty certificate store"
    );
    if tls.is_some() {
        assert_eq!(handle.snapshot().security_profile, 3);
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let operator = run_operator(&csms, &id, rx, case, &other_root);
    let run = async {
        let cancel = CancelToken::new();
        let report =
            run_scenario_subscribed(&handle, &check, &cancel, Some(&tx), &vars, 1, events).await;
        drop(tx);
        report
    };
    let (report, (), ()) = tokio::join!(run, operator, signing);
    if case == Case::Renewed {
        assert_ne!(initial, csms.connected_session(&id).unwrap());
        assert_eq!(handle.snapshot().security_profile, 3);
        let snapshot = serde_json::to_value(handle.snapshot()).unwrap();
        assert!(snapshot.get("client_certificate").is_none());
        assert!(snapshot.get("installed_client_certificate").is_none());
    } else if case == Case::NoClientRequest {
        assert!(matches!(report.steps[0].status, StepStatus::Failed(_)));
        assert_eq!(initial, csms.connected_session(&id).unwrap());
    }
    handle.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    let failed = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)));
    assert_eq!(
        report.passed,
        case.failure().is_none(),
        "{case:?} {protocol:?}: {failed:?}"
    );
    assert_eq!(
        failed.map(|step| step.detail.action.as_str()),
        case.failure(),
        "{case:?}: {failed:?}"
    );
}

#[tokio::test]
async fn renewal_requires_a_new_connection_authenticated_with_the_issued_certificate() {
    both_editions(&[Case::Renewed, Case::NoClientRequest]).await;
}

async fn both_editions(cases: &[Case]) {
    for set in ["v201", "v21"] {
        for &case in cases {
            timeout(RUN_WAIT, exercise(set, case))
                .await
                .unwrap_or_else(|_| panic!("{set} {case:?} timed out"));
        }
    }
}

#[tokio::test]
async fn v2g_requires_the_requested_key_and_a_trusted_issuer() {
    both_editions(&[Case::V2g, Case::WrongKey, Case::Untrusted]).await;
}

#[tokio::test]
async fn rejected_certificate_requires_an_accepted_csr_and_event_acknowledgment() {
    both_editions(&[Case::Invalid, Case::RefusedCsr, Case::EventError]).await;
}

#[tokio::test]
async fn installing_another_v2g_certificate_cannot_satisfy_the_check() {
    both_editions(&[Case::DifferentCsr]).await;
}

#[tokio::test]
async fn an_earlier_event_acknowledgment_cannot_hide_a_later_error() {
    both_editions(&[Case::EarlierEvent]).await;
}

#[tokio::test]
async fn the_issued_certificate_must_lead_to_the_configured_root() {
    both_editions(&[Case::OtherV2gRoot, Case::OtherClientRoot]).await;
}
