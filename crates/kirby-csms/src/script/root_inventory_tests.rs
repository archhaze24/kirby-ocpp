//! Root certificate checks on disposable stations. The listener has a separate CA.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsHandle, CsmsServer, Frame};
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Snapshot2, Station2, Station2Handle, StationConfig, SystemClock};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::security_tests::{STATION, assert_failure, listener, mtls};
use super::{Script, run};

const CSMS: &str = "CSMSRootCertificate";
const OEM: &str = "OEMRootCertificate";
const LIST: &str = "GetInstalledCertificateIds";

fn load(set: &str, case: &str) -> Script {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../conformance/station/{set}/{case}.toml"));
    Script::load(&path).unwrap()
}

async fn call(csms: &CsmsHandle, action: &str, request: Value) -> Value {
    match csms.call(STATION, action, request).await.unwrap() {
        Frame::CallResult { payload, .. } => payload,
        _ => panic!("{action} did not return a CALLRESULT"),
    }
}

async fn install(csms: &CsmsHandle, kind: &str, certificate: &Value) {
    let request = json!({"certificateType":kind, "certificate":certificate});
    assert_eq!(
        call(csms, "InstallCertificate", request).await["status"],
        "Accepted"
    );
}

async fn seed_root(csms: &CsmsHandle, set: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../conformance/setup/{set}/seed-csms-root.toml"));
    let script = Script::load(&path).unwrap();
    let report = run(
        &script,
        csms,
        csms.subscribe(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(report.passed, "{report:#?}");
}

async fn reply(station: &Station2Handle, action: &str, payload: Value) {
    station
        .send(Command2::ArmScriptedReply {
            reply: ScriptedReply {
                tag: 1,
                action: action.to_owned(),
                answer: ScriptedAnswer::Result { payload },
                remaining: 1,
                delay_ms: 0,
            },
        })
        .await
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trial {
    Plain,
    CheckDisabled,
    MissingRoot,
    CandidateInstalled,
    ExtraRoot,
    OtherRootKind,
    RootWithChild,
    ChildAfterRejection,
    AcceptsCandidate,
    ChangedHash,
    RejectsCandidate,
    Existing(&'static str),
    WrongOemHash,
    FreshOem,
}

async fn check(set: &str, trial: Trial) {
    timeout(Duration::from_secs(15), exercise(set, trial))
        .await
        .unwrap_or_else(|_| panic!("{set} {trial:?} timed out"));
}

async fn exercise(set: &str, trial: Trial) {
    let oem = matches!(
        trial,
        Trial::Existing(_) | Trial::WrongOemHash | Trial::FreshOem
    );
    let mut script = load(
        set,
        if oem {
            "security/TC_M_101_CS"
        } else {
            "security/TC_M_09_CS"
        },
    );
    let mut server = listener(&script);
    let tls = (!oem && trial != Trial::Plain)
        .then(|| mtls::MutualTls::configure(&mut server, STATION, false));
    let csms = CsmsServer::start(server).await.unwrap();
    let mut config = StationConfig::new(csms.url())
        .with_charge_point_id(STATION)
        .without_persistence();
    config.protocol = script.protocol;
    script
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.additional_root_certificate_check = !oem && trial != Trial::CheckDisabled;
    let m01 = load(set, "TC_M_01_CS");
    let old = m01.vars.get("csms_root_certificate").unwrap();
    let m02 = load(set, "TC_M_02_CS");
    let candidate = m02.vars.get("manufacturer_root_certificate").unwrap();
    if let Some(tls) = &tls {
        assert_ne!(old, &tls.root_pem());
        config.tls = tls.station_tls();
    }
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(Snapshot2::booted)
        .await
        .unwrap();
    let session = csms.connected_session(STATION).unwrap();
    match trial {
        Trial::Existing(kind) => {
            let certificate = script.vars.get("oem_root_certificate").unwrap();
            install(&csms, kind, certificate).await;
        }
        Trial::WrongOemHash => script
            .set_var("oem_root_issuer_key_hash", json!("00"), "00")
            .unwrap(),
        Trial::FreshOem | Trial::MissingRoot => {}
        Trial::CandidateInstalled => install(&csms, CSMS, candidate).await,
        Trial::RejectsCandidate => seed_root(&csms, set).await,
        Trial::OtherRootKind => {
            install(&csms, CSMS, old).await;
            let m03 = load(set, "TC_M_03_CS");
            let v2g = m03.vars.get("v2g_root_certificate").unwrap();
            install(&csms, "V2GRootCertificate", v2g).await;
        }
        _ => install(&csms, CSMS, old).await,
    }
    let before = call(&csms, LIST, json!({})).await;
    prepare_replies(&station, trial, &before).await;
    let cursor = csms.frame_cursor();
    let report = run(
        &script,
        &csms,
        csms.subscribe(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert_eq!(csms.connected_session(STATION), Some(session));
    assert_writes(&csms, cursor, trial, (!oem).then_some(candidate));
    let after = call(&csms, LIST, json!({})).await;
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
    if trial == Trial::WrongOemHash {
        assert_eq!(after["certificateHashDataChain"][0]["certificateType"], OEM);
    } else {
        assert_eq!(before, after);
    }
    match trial {
        Trial::FreshOem | Trial::RejectsCandidate => assert!(report.passed, "{report:#?}"),
        Trial::Plain | Trial::CheckDisabled => {
            assert_failure(&report, "call", "GetVariables: payload");
        }
        Trial::AcceptsCandidate => assert_failure(
            &report,
            "call",
            "InstallCertificate: expected status Rejected",
        ),
        _ => assert_failure(&report, "call", "GetInstalledCertificateIds: payload"),
    }
}

async fn prepare_replies(station: &Station2Handle, trial: Trial, before: &Value) {
    match trial {
        Trial::AcceptsCandidate => {
            reply(station, "InstallCertificate", json!({"status":"Accepted"})).await;
        }
        Trial::ChangedHash => {
            // Report the original hash before installation and change only the issuer key after it.
            reply(station, LIST, before.clone()).await;
            let mut changed = before.clone();
            changed["certificateHashDataChain"][0]["certificateHashData"]["issuerKeyHash"] =
                json!("0".repeat(64));
            reply(station, LIST, changed).await;
        }
        Trial::ExtraRoot => {
            let entry = &before["certificateHashDataChain"][0];
            let pair = json!({"status":"Accepted", "certificateHashDataChain":[entry, entry]});
            reply(station, LIST, pair).await;
        }
        Trial::RootWithChild | Trial::ChildAfterRejection => {
            if trial == Trial::ChildAfterRejection {
                reply(station, LIST, before.clone()).await;
            }
            let mut changed = before.clone();
            let entry = &mut changed["certificateHashDataChain"][0];
            entry["childCertificateHashData"] = json!([entry["certificateHashData"]]);
            reply(station, LIST, changed).await;
        }
        _ => {}
    }
}

fn assert_writes(csms: &CsmsHandle, cursor: u64, trial: Trial, candidate: Option<&Value>) {
    let history = csms.history_since(STATION, Some(cursor)).unwrap();
    let mut writes = Vec::new();
    let mut listings = Vec::new();
    for (_, entry) in &history.frames {
        let Frame::Call {
            action, payload, ..
        } = &entry.frame
        else {
            continue;
        };
        if action == LIST {
            listings.push(payload);
        } else if matches!(action.as_str(), "InstallCertificate" | "DeleteCertificate") {
            if let Some(candidate) = candidate {
                assert_eq!(
                    payload,
                    &json!({"certificateType":CSMS, "certificate":candidate})
                );
            }
            writes.push(action.as_str());
        }
    }
    let expected_writes: &[&str] = match trial {
        Trial::FreshOem => &["InstallCertificate", "DeleteCertificate"],
        Trial::WrongOemHash
        | Trial::AcceptsCandidate
        | Trial::ChangedHash
        | Trial::ChildAfterRejection
        | Trial::RejectsCandidate => &["InstallCertificate"],
        _ => &[],
    };
    assert_eq!(writes, expected_writes, "{trial:?}");
    if trial == Trial::RejectsCandidate {
        assert_eq!(listings, [&json!({}), &json!({})]);
    }
}

#[tokio::test]
async fn m09_checks_the_profile_setting_and_single_original_root_before_installation() {
    for trial in [
        Trial::Plain,
        Trial::CheckDisabled,
        Trial::MissingRoot,
        Trial::CandidateInstalled,
        Trial::ExtraRoot,
    ] {
        check("v201", trial).await;
    }
}

#[tokio::test]
async fn m09_rejects_another_root_kind_or_a_child_of_the_original_root() {
    for set in ["v201", "v21"] {
        for trial in [
            Trial::OtherRootKind,
            Trial::RootWithChild,
            Trial::ChildAfterRejection,
        ] {
            check(set, trial).await;
        }
    }
}

#[tokio::test]
async fn m09_requires_rejection_and_the_original_hash() {
    for set in ["v201", "v21"] {
        for trial in [
            Trial::AcceptsCandidate,
            Trial::ChangedHash,
            Trial::RejectsCandidate,
        ] {
            check(set, trial).await;
        }
    }
}

#[tokio::test]
async fn m101_never_deletes_an_existing_or_unverified_root() {
    for trial in [
        Trial::Existing(OEM),
        Trial::Existing(CSMS),
        Trial::WrongOemHash,
    ] {
        check("v21", trial).await;
    }
}

#[tokio::test]
async fn m101_installs_lists_and_removes_the_oem_root() {
    check("v21", Trial::FreshOem).await;
}
