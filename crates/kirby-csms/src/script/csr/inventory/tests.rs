use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsHandle, CsmsServer, Direction, Frame, SigningCa};
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::{Command2, Snapshot2, Station2, Station2Handle, StationConfig, SystemClock};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use tokio::time::timeout;

use super::*;
use crate::script::security_tests::{STATION, assert_failure, listener, mtls};
use crate::script::{Action, Script, run};

fn ca(name: &str, parent: Option<&Issuer<'_, KeyPair>>) -> (String, CertificateParams, KeyPair) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let cert = match parent {
        Some(parent) => params.signed_by(&key, parent),
        None => params.self_signed(&key),
    };
    (cert.unwrap().pem(), params, key)
}

fn v2g_signer(intermediate: bool) -> (String, SigningCa) {
    let (root, params, key) = ca("V2G root", None);
    let (pem, key) = if intermediate {
        let (sub, _, sub_key) = ca("Issuer", Some(&Issuer::new(params, key)));
        (format!("{sub}{root}"), sub_key)
    } else {
        (root.clone(), key)
    };
    (
        root,
        SigningCa::from_pem(&pem, &key.serialize_pem()).unwrap(),
    )
}

#[test]
fn station_listing_requires_one_test_root_and_no_other_use_of_the_leaf_id() {
    let (root, params, key) = ca("Root", None);
    let leaf = CertificateParams::new(Vec::new())
        .unwrap()
        .signed_by(&KeyPair::generate().unwrap(), &Issuer::new(params, key))
        .unwrap()
        .pem();
    let chain = IssuedChain::parse(&format!("{leaf}{root}")).unwrap();
    let entry = json!({"certificateType":ROOT,"certificateHashData":chain.root.sha256()});
    assert!(chain.has_test_root(std::slice::from_ref(&entry)));
    assert!(!chain.has_test_root(&[entry.clone(), entry.clone()]));
    let mut other = json!({
        "certificateType":V2G, "certificateHashData":chain.leaf.sha256()
    });
    assert!(!chain.has_test_root(&[entry.clone(), other.clone()]));
    other["certificateHashData"] = json!(chain.root.sha256());
    other["childCertificateHashData"] = json!([chain.leaf.sha256()]);
    assert!(!chain.has_test_root(&[entry, other]));
}

#[test]
fn v2g_listing_checks_each_issuer_once_in_any_order_and_excludes_the_root() {
    let (root, params, key) = ca("Root", None);
    let (sub, params, key) = ca("Issuer", Some(&Issuer::new(params, key)));
    let (intermediate, params, key) = ca("Sub CA", Some(&Issuer::new(params, key)));
    let leaf = CertificateParams::new(Vec::new())
        .unwrap()
        .signed_by(&KeyPair::generate().unwrap(), &Issuer::new(params, key))
        .unwrap()
        .pem();
    let full = format!("{leaf}{intermediate}{sub}{root}");
    let chain = IssuedChain::parse(&full).unwrap();
    let certs = parse_pem_chain(&full).unwrap();
    let [station, first, second, ca_cert] = certs.as_slice() else {
        panic!("expected four certificates");
    };
    let hash = |cert, issuer, algorithm| hash_data(cert, Some(issuer), algorithm);
    let mut id = hash(station, first, HashAlgorithm::Sha384);
    id.serial_number = id.serial_number.to_uppercase();
    let first_id = hash(first, second, HashAlgorithm::Sha256);
    let second_id = hash(second, ca_cert, HashAlgorithm::Sha512);
    let entry = json!({
        "certificateType":V2G,
        "certificateHashData":id,
        "childCertificateHashData":[second_id,first_id]
    });
    assert!(chain.lists_v2g(std::slice::from_ref(&entry)));
    let extra =
        json!({"certificateType":"V2GRootCertificate","certificateHashData":chain.root.sha256()});
    assert!(!chain.lists_v2g(&[entry.clone(), extra]));
    assert!(!chain.lists_v2g(&[entry.clone(), entry.clone()]));
    assert!(!chain.lists_v2g(&[]));
    for (path, bad) in [
        ("/certificateType", json!(ROOT)),
        ("/certificateHashData/issuerKeyHash", json!("00")),
        ("/certificateHashData/serialNumber", json!("ff")),
        ("/childCertificateHashData", json!([first_id])),
        ("/childCertificateHashData/0", json!(first_id)),
        ("/childCertificateHashData/0/issuerNameHash", json!("00")),
        ("/childCertificateHashData/1/issuerKeyHash", json!("00")),
        ("/childCertificateHashData/1/serialNumber", json!("ff")),
        (
            "/childCertificateHashData/0",
            json!(ca_cert.hash_data(HashAlgorithm::Sha256)),
        ),
    ] {
        let mut wrong = entry.clone();
        *wrong.pointer_mut(path).unwrap() = bad;
        assert!(!chain.lists_v2g(&[wrong]), "{path}");
    }
    let other = ca("Root", None).0;
    for broken in [
        format!("{leaf}{intermediate}{sub}{other}"),
        format!("{leaf}{intermediate}{sub}"),
        format!("{leaf}{root}"),
        format!("{full}{root}"),
    ] {
        assert!(IssuedChain::parse(&broken).is_err());
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Trial {
    V2g,
    NoIntermediate,
    StaleV2g,
    Fresh,
    ExistingRoot,
    LargeListing,
    OtherRoot,
    MissingRoot,
    NoNewLeaf,
    NotFound,
    Deleted,
}

impl Trial {
    fn v2g(self) -> bool {
        matches!(self, Self::V2g | Self::NoIntermediate | Self::StaleV2g)
    }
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

async fn prepare(trial: Trial, csms: &CsmsHandle, station: &Station2Handle, root: &str) {
    if matches!(trial, Trial::ExistingRoot | Trial::OtherRoot) || trial.v2g() {
        let kind = if trial.v2g() {
            "V2GRootCertificate"
        } else {
            ROOT
        };
        let cert = if trial == Trial::OtherRoot {
            ca("Other root", None).0
        } else {
            root.to_owned()
        };
        let result = csms
            .call(
                STATION,
                "InstallCertificate",
                json!({
                    "certificateType":kind, "certificate":cert
                }),
            )
            .await
            .unwrap();
        assert!(
            matches!(result, Frame::CallResult {payload, ..} if payload["status"] == "Accepted")
        );
    }
    match trial {
        Trial::LargeListing => {
            let root_id = parse_pem_chain(root).unwrap()[0].hash_data(HashAlgorithm::Sha384);
            reply(station, LIST, json!({"status":"NotFound"})).await;
            reply(station, LIST, json!({
                "status":"Accepted",
                "certificateHashDataChain":[{"certificateType":ROOT, "certificateHashData":root_id}],
                "customData":{"vendorId":"test", "padding":"a".repeat(8192)}
            })).await;
        }
        Trial::StaleV2g => {
            let stale = parse_pem_chain(root).unwrap()[0].hash_data(HashAlgorithm::Sha256);
            reply(station, LIST, json!({"status":"Accepted","certificateHashDataChain":[{
                "certificateType":V2G, "certificateHashData":stale, "childCertificateHashData":[stale]
            }]})).await;
        }
        Trial::MissingRoot => {
            reply(station, "InstallCertificate", json!({"status":"Accepted"})).await;
        }
        Trial::NoNewLeaf => reply(station, "CertificateSigned", json!({"status":"Accepted"})).await,
        Trial::NotFound => reply(station, "DeleteCertificate", json!({"status":"NotFound"})).await,
        Trial::Deleted => reply(station, "DeleteCertificate", json!({"status":"Accepted"})).await,
        _ => {}
    }
}

async fn exercise(set: &str, trial: Trial) {
    let case = if trial.v2g() {
        "TC_M_15_CS"
    } else {
        "TC_M_23_CS"
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../conformance/station/{set}/security/{case}.toml"
    ));
    let mut script = Script::load(&path).unwrap();
    let mut server = listener(&script);
    if trial == Trial::LargeListing {
        server.history_bytes_cap = 4096;
    }
    let (tls, root) = if trial.v2g() {
        let (root, signer) = v2g_signer(trial != Trial::NoIntermediate);
        server.signing_ca = Some(Arc::new(signer));
        (None, root)
    } else {
        let tls = mtls::MutualTls::configure(&mut server, STATION, true);
        let root = tls.root_pem();
        (Some(tls), root)
    };
    let csms = CsmsServer::start(server).await.unwrap();
    let events = csms.subscribe();
    let mut config = StationConfig::new(csms.url())
        .with_charge_point_id(STATION)
        .without_persistence();
    config.protocol = script.protocol;
    script
        .protocol
        .token()
        .clone_into(&mut config.ws_subprotocol);
    if let Some(tls) = &tls {
        config.tls = tls.station_tls();
    }
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(Snapshot2::booted)
        .await
        .unwrap();
    let original = csms.connected_session(STATION).unwrap();
    prepare(trial, &csms, &station, &root).await;
    if trial == Trial::NoNewLeaf {
        for step in &mut script.steps {
            if let Action::WaitCall { timeout_ms, .. } = &mut step.action {
                *timeout_ms = 1500;
            }
        }
    }
    let cursor = csms.frame_cursor();
    let report = run(
        &script,
        &csms,
        events,
        Instant::now() + Duration::from_secs(10),
    )
    .await;
    match trial {
        Trial::StaleV2g => assert_failure(&report, "wait_call", "issued V2G leaf"),
        Trial::NoIntermediate => assert_failure(&report, "wait_call", "intermediate CA"),
        Trial::Deleted => assert_failure(&report, "wait_call", "Failed or NotFound"),
        Trial::OtherRoot => assert_failure(&report, "wait_call", "empty CSMS root store"),
        Trial::MissingRoot => assert_failure(&report, "wait_call", "expected status Accepted"),
        Trial::NoNewLeaf => assert_failure(&report, "wait_call", "no mutual TLS reconnect"),
        _ => assert!(report.passed, "{trial:?} {:?}", report.steps),
    }
    let history = csms.history_since(STATION, Some(cursor)).unwrap();
    let calls = history
        .frames
        .iter()
        .filter_map(|(seq, entry)| match &entry.frame {
            Frame::Call {
                action, payload, ..
            } if entry.direction == Direction::Out => Some((*seq, action.as_str(), payload)),
            _ => None,
        })
        .collect::<Vec<_>>();
    if trial.v2g() {
        assert_eq!(csms.connected_session(STATION).as_ref(), Some(&original));
        check_v2g_calls(trial, &station.snapshot(), &calls);
    } else if trial == Trial::LargeListing {
        assert!(history.frames.iter().any(|(_, entry)| matches!(
            &entry.frame, Frame::CallResult {payload,..} if payload["truncated"] == true
        )));
        assert!(
            calls
                .iter()
                .any(|(_, action, _)| *action == "DeleteCertificate")
        );
    } else {
        check_station_calls(trial, &csms, &original, &calls);
    }
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

fn check_v2g_calls(trial: Trial, snapshot: &Snapshot2, calls: &[(u64, &str, &Value)]) {
    let restored = snapshot
        .variables
        .iter()
        .find(|row| row.component == "ISO15118Ctrlr" && row.variable == "SeccId");
    assert_eq!(restored.and_then(|row| row.value.as_deref()), Some(""));
    let mut listings = calls.iter().filter(|(_, action, _)| *action == LIST);
    if trial == Trial::NoIntermediate {
        assert!(listings.next().is_none());
    } else {
        assert_eq!(
            listings.next().unwrap().2,
            &json!({"certificateType":[V2G]})
        );
        assert!(listings.next().is_none());
        assert!(
            snapshot
                .certificates
                .iter()
                .any(|row| row.kind == "V2GSubCACertificate")
        );
    }
}

fn check_station_calls(
    trial: Trial,
    csms: &CsmsHandle,
    original: &ConnectedSession,
    calls: &[(u64, &str, &Value)],
) {
    let named = |name| {
        calls
            .iter()
            .copied()
            .filter(|(_, action, _)| *action == name)
            .collect::<Vec<_>>()
    };
    let lists = named(LIST);
    assert_eq!(lists[0].2, &json!({"certificateType":[ROOT]}));
    assert_eq!(csms.frame_session(STATION, lists[0].0), Some(original.id()));
    let install = named("InstallCertificate");
    assert_eq!(
        install.len(),
        usize::from(!matches!(trial, Trial::ExistingRoot | Trial::OtherRoot))
    );
    let deleted = named("DeleteCertificate");
    if matches!(
        trial,
        Trial::OtherRoot | Trial::MissingRoot | Trial::NoNewLeaf
    ) {
        assert_eq!(deleted.len(), 0);
        if trial == Trial::OtherRoot {
            assert_eq!(named("CertificateSigned").len(), 0);
        }
        return;
    }
    let signed = named("CertificateSigned");
    assert_eq!(signed.len(), 1);
    let pem = signed[0].2["certificateChain"].as_str().unwrap();
    let certs = parse_pem_chain(pem).unwrap();
    let [leaf, issuer] = certs.as_slice() else {
        panic!("expected a leaf and root");
    };
    let fresh = csms
        .session_with_certificate(STATION, original.protocol_kind().unwrap(), signed[0].0, pem)
        .unwrap();
    assert_ne!(&fresh, original);
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[1].2, &json!({}));
    assert_eq!(deleted.len(), 1);
    assert!(signed[0].0 < lists[1].0 && lists[1].0 < deleted[0].0);
    for seq in [lists[1].0, deleted[0].0] {
        assert_eq!(csms.frame_session(STATION, seq), Some(fresh.id()));
    }
    let expected = hash_data(leaf, Some(issuer), HashAlgorithm::Sha256);
    assert_ne!(expected, issuer.hash_data(HashAlgorithm::Sha256));
    assert_eq!(deleted[0].2, &json!({"certificateHashData":expected}));
}

async fn both_versions(trials: &[Trial]) {
    for set in ["v201", "v21"] {
        for &trial in trials {
            timeout(Duration::from_secs(20), exercise(set, trial))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn m15_requires_a_real_intermediate_and_the_issued_v2g_certificate() {
    both_versions(&[Trial::V2g, Trial::NoIntermediate, Trial::StaleV2g]).await;
}

#[tokio::test]
async fn m23_only_targets_the_new_tls_leaf_after_an_unfiltered_listing() {
    both_versions(&[
        Trial::Fresh,
        Trial::ExistingRoot,
        Trial::NotFound,
        Trial::Deleted,
    ])
    .await;
}

#[tokio::test]
async fn m23_reads_the_actual_listing_even_when_history_truncates_it() {
    both_versions(&[Trial::LargeListing]).await;
}

#[tokio::test]
async fn m23_does_not_replace_another_root_or_delete_without_the_expected_root() {
    both_versions(&[Trial::OtherRoot, Trial::MissingRoot]).await;
}

#[tokio::test]
async fn m23_cannot_delete_after_an_acknowledged_but_unused_renewal() {
    both_versions(&[Trial::NoNewLeaf]).await;
}
