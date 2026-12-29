//! Authentication and TLS profile checks on loopback.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{
    CsmsConfig, CsmsEvent, CsmsHandle, CsmsServer, Direction, Frame, SecurityProfile,
    SubprotocolPolicy, server_config_from_pem,
};
use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::{Command2, Station2, StationConfig, SystemClock};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use serde_json::json;
use tokio::time::timeout;

use super::{Action, Script, run};

#[path = "../../tests/common/auth.rs"]
pub(super) mod auth_fixture;

const BOUND: Duration = Duration::from_secs(30);

/// The test holds the signing keys in memory. Only the public root goes to the station.
pub(super) fn secondary() -> (CsmsConfig, String) {
    let mut root = CertificateParams::new(Vec::<String>::new()).unwrap();
    root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let pem = root.self_signed(&key).unwrap().pem();
    let ca = Issuer::new(root, key);
    let server_key = KeyPair::generate().unwrap();
    let server = CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .signed_by(&server_key, &ca)
        .unwrap();
    let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    config.tls = Some(
        server_config_from_pem(
            server.pem().as_bytes(),
            server_key.serialize_pem().as_bytes(),
        )
        .unwrap(),
    );
    (config, pem)
}

pub(super) fn load(set: &str, file: &str) -> Script {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/station")
        .join(set)
        .join("security")
        .join(file);
    Script::load(&path).unwrap()
}

async fn primary(script: &Script, password: &str) -> (CsmsHandle, StationConfig) {
    let id = "CP-1";
    let mut primary = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    primary.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
    primary.security.profile = SecurityProfile::BasicAuth;
    primary
        .security
        .keys
        .insert(id.to_owned(), password.to_owned());
    let csms = CsmsServer::start(primary).await.unwrap();
    let mut url = url::Url::parse(&format!("{}/ocpp", csms.url())).unwrap();
    url.set_username(id).unwrap();
    url.set_password(Some(password)).unwrap();
    let mut config = StationConfig::new(url.as_str())
        .with_charge_point_id(id)
        .without_persistence();
    config.protocol = script.protocol;
    script
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    (csms, config)
}

#[tokio::test]
async fn basic_auth_does_not_reuse_reports_from_a_previous_boot() {
    timeout(BOUND, async {
        let mut script = load("v201", "TC_A_01_CS.toml");
        for step in &mut script.steps {
            if let Action::WaitCall {timeout_ms,..} = &mut step.action {
                *timeout_ms = 250;
            }
        }
        let (csms,config) = primary(&script,&auth_fixture::test_password()).await;
        let events = csms.subscribe();
        let mut sync = csms.subscribe();
        let (station,task) = Station2::spawn(config,Arc::new(SystemClock));
        station.connect().await.unwrap();
        // Keep the first boot's reports in the script backlog. A new boot on
        // this socket does not raise a second startup event.
        for action in ["SecurityEventNotification", "BootNotification"] {
            loop {
                let event = sync.recv().await.unwrap();
                if matches!(event,CsmsEvent::Frame { direction: Direction::In, frame: Frame::Call { action: name,.. }, .. } if name == action) {
                    break;
                }
            }
            if action == "SecurityEventNotification" {
                station.send(Command2::Boot).await.unwrap();
            }
        }
        let report = run(&script,&csms,events,Instant::now()+BOUND).await;
        assert!(!report.passed);
        assert!(matches!(report.steps[0].status,super::StepStatus::Passed));
        station.shutdown().await.unwrap();
        task.await.unwrap();
        csms.shutdown().await;
    }).await.unwrap();
}

async fn check(set: &str, with_root: bool) {
    let file = if with_root {
        "TC_A_21_CS.toml"
    } else {
        "TC_A_20_CS.toml"
    };
    let mut script = load(set, file);
    let id = "CP-1";
    let password = auth_fixture::test_password();
    let (csms, config) = primary(&script, &password).await;
    let (other, root) = secondary();
    let backup = CsmsServer::start(other).await.unwrap();
    script
        .vars
        .insert("secondary_url", json!(format!("{}/ocpp", backup.url())))
        .unwrap();
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();
    let session = csms.connected_session(id).unwrap();
    if with_root {
        let reply = csms
            .call(
                id,
                "InstallCertificate",
                json!({
                    "certificateType":"CSMSRootCertificate","certificate":root
                }),
            )
            .await
            .unwrap();
        assert!(matches!(reply, Frame::CallResult{payload,..} if payload["status"] == "Accepted"));
    }
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + BOUND).await;
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    for step in &report.steps {
        if let super::StepStatus::Failed(reason) = &step.status {
            panic!(
                "{} {}: {reason}{}",
                script.name,
                step.name,
                step.comparison()
            );
        }
    }
    assert!(report.passed);
    assert_eq!(csms.connected_session(id), Some(session));
    assert_eq!(backup.station_counts(), (0, 0));
    assert_eq!(station.snapshot().network.priority, [0]);
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    backup.shutdown().await;
}

#[tokio::test]
async fn a_provisioned_profile_upgrades_and_drops_the_old_slot() {
    for version in ["v201", "v21"] {
        timeout(BOUND, upgrade(version)).await.unwrap();
    }
}

async fn upgrade(version: &str) {
    let password = auth_fixture::test_password();
    let mut script = load(version, "TC_A_20_CS.toml");
    let (csms, config) = primary(&script, &password).await;
    let (mut other, root) = secondary();
    let id = "CP-1";
    other.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
    other.security.profile = SecurityProfile::BasicAuthTls;
    other.security.keys.insert(id.to_owned(), password);
    let secure = CsmsServer::start(other).await.unwrap();
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();

    let reply = csms
        .call(
            id,
            "InstallCertificate",
            json!({
                "certificateType":"CSMSRootCertificate","certificate":root
            }),
        )
        .await
        .unwrap();
    assert!(matches!(reply, Frame::CallResult{payload,..} if payload["status"] == "Accepted"));
    let data = json!({"configurationSlot":1,"connectionData":{
        "messageTimeout":30, "ocppCsmsUrl":format!("{}/ocpp",secure.url()),"ocppInterface":"Wired0",
        "ocppVersion":"OCPP20","ocppTransport":"JSON","securityProfile":2
    }});
    let reply = csms.call(id, "SetNetworkProfile", data).await.unwrap();
    assert!(matches!(reply,Frame::CallResult{payload,..} if payload["status"]=="Accepted"));
    // Reuse the rejection check as a negative control with its root precondition
    // removed. Its verdict must change now that activation is possible.
    script.steps.retain(|step| !matches!(&step.action,Action::Call { call,.. } if call == "GetInstalledCertificateIds" || call == "SetNetworkProfile"));
    let report = run(&script, &csms, csms.subscribe(), Instant::now() + BOUND).await;
    assert!(!report.passed);
    let rejected = report
        .steps
        .iter()
        .find(|step| matches!(&step.status, super::StepStatus::Failed(_)))
        .unwrap();
    let response: serde_json::Value =
        serde_json::from_str(rejected.detail.actual.as_deref().unwrap()).unwrap();
    assert_eq!(
        response["setVariableResult"][0]["attributeStatus"],
        if version == "v21" {
            "Accepted"
        } else {
            "RebootRequired"
        }
    );
    let reply = csms
        .call(id, "Reset", json!({"type":"OnIdle"}))
        .await
        .unwrap();
    assert!(matches!(reply,Frame::CallResult{payload,..} if payload["status"]=="Accepted"));
    station
        .watch_snapshot()
        .wait_for(|state| {
            state.booted() && state.security_profile == 2 && state.network.priority == [1]
        })
        .await
        .unwrap();
    assert!(secure.accepted_boot(id, script.protocol).is_some());
    assert_eq!(secure.security_profile(), SecurityProfile::BasicAuthTls);
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    secure.shutdown().await;
}

#[tokio::test]
async fn profile_upgrade_requires_a_csms_root() {
    for version in ["v201", "v21"] {
        timeout(BOUND, check(version, false)).await.unwrap();
    }
}

#[tokio::test]
async fn profile_upgrade_requires_a_client_certificate() {
    for version in ["v201", "v21"] {
        timeout(BOUND, check(version, true)).await.unwrap();
    }
}
