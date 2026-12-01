//! Certificate management of the OCPP 2.x station: certificate requests and `CertificateSigned`
//! (A02, A03), the security events of A04, `InstallCertificate`, `GetInstalledCertificateIds`
//! and `DeleteCertificate` (M03 to M05), `GetCertificateStatus` (M06), `Get15118EVCertificate`
//! (M01, M02) and the TLS side: the stored client certificate, its rotation and the fallback
//! root.
//!
//! Certificates are made with rcgen in the test; a small TLS front records the client
//! certificate each connection presents and forwards to a plain mock CSMS.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use kirby_ocpp_core::Command2;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::CertificateAction;
use kirby_ocpp_core::station2::{CertificateKeys, CertificateRequestKind};
use kirby_ocpp_core::store::{FileKind, LoadOutcome2, StationSecrets2, StationStore};
use kirby_ocpp_core::{Outcome2, StationError};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, Reply, SubprotocolPolicy};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, CustomExtension,
    DistinguishedName, DnType, DnValue, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
};
use rustls::DistinguishedName as TlsDistinguishedName;
use rustls::SignatureScheme;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

use super::station2_remote::Rig;
use super::station2_support::{STEP, wait_snapshot};

type Ca = (rcgen::Certificate, Issuer<'static, KeyPair>);

fn ca_params(name: &str, days: i64) -> CertificateParams {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, name);
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(days);
    params
}

/// A self-signed CA.
fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().unwrap();
    let params = ca_params(name, 60);
    let cert = params.self_signed(&key).unwrap();
    (cert, Issuer::new(params, key))
}

/// A CA signed by `issuer`.
fn sub_ca(name: &str, issuer: &Ca) -> Ca {
    let key = KeyPair::generate().unwrap();
    let params = ca_params(name, 60);
    let cert = params.signed_by(&key, &issuer.1).unwrap();
    (cert, Issuer::new(params, key))
}

/// DER of an Authority Information Access extension with one OCSP URI (short URIs only).
fn aia_ocsp(uri: &str) -> Vec<u8> {
    let mut description = vec![0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];
    description.push(0x86);
    description.push(u8::try_from(uri.len()).unwrap());
    description.extend_from_slice(uri.as_bytes());
    let mut body = vec![0x30, u8::try_from(description.len()).unwrap()];
    body.extend(description);
    let mut out = vec![0x30, u8::try_from(body.len()).unwrap()];
    out.extend(body);
    out
}

/// The leaf signed for `csr` by `issuer` (valid for `days`; with an OCSP URL when given).
fn leaf(csr: &str, issuer: &Ca, days: i64, ocsp: Option<&str>) -> String {
    let mut request = CertificateSigningRequestParams::from_pem(csr).unwrap();
    let now = time::OffsetDateTime::now_utc();
    request.params.not_before = now - time::Duration::days(1);
    request.params.not_after = now + time::Duration::days(days);
    if let Some(uri) = ocsp {
        request.params.custom_extensions = vec![CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 5, 5, 7, 1, 1],
            aia_ocsp(uri),
        )];
    }
    request.signed_by(&issuer.1).unwrap().pem()
}

/// The chain leaf + issuer for `csr`.
fn chain(csr: &str, issuer: &Ca) -> String {
    format!("{}{}", leaf(csr, issuer, 365, None), issuer.0.pem())
}

fn subject(csr: &str) -> DistinguishedName {
    CertificateSigningRequestParams::from_pem(csr)
        .unwrap()
        .params
        .distinguished_name
}

fn text_of(dn: &DistinguishedName, kind: &DnType) -> String {
    match dn.get(kind) {
        Some(DnValue::Utf8String(text)) => text.clone(),
        Some(DnValue::PrintableString(text)) => text.as_str().to_owned(),
        other => panic!("{kind:?}: {other:?}"),
    }
}

fn first_der(pem: &str) -> Vec<u8> {
    CertificateDer::from_pem_slice(pem.as_bytes())
        .unwrap()
        .as_ref()
        .to_vec()
}

impl Rig {
    /// Waits for the `n`-th `SignCertificate` (1-based) and returns it.
    async fn sign_request(&self, n: usize) -> Value {
        self.wait_calls("SignCertificate", n).await.remove(n - 1)
    }

    async fn trigger_message(&self, message: &str) -> String {
        self.status_of("TriggerMessage", json!({"requestedMessage": message}))
            .await
    }

    async fn certificate_signed(&self, payload: Value) -> Value {
        self.call("CertificateSigned", payload).await
    }

    async fn dm_value(&self, component: &str, variable: &str) -> String {
        let answer = self
            .call(
                "GetVariables",
                json!({"getVariableData": [{"component": {"name": component}, "variable": {"name": variable}}]}),
            )
            .await;
        answer["getVariableResult"][0]["attributeValue"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn install_root(&self, kind: &str, pem: &str) -> String {
        self.status_of(
            "InstallCertificate",
            json!({"certificateType": kind, "certificate": pem}),
        )
        .await
    }

    async fn installed_ids(&self, types: Value) -> Value {
        let payload = if types.is_null() {
            json!({})
        } else {
            json!({"certificateType": types})
        };
        self.call("GetInstalledCertificateIds", payload).await
    }
}

/// A 2.1 station against a mock CSMS that speaks 2.1.
async fn rig21(tweak: impl FnOnce(&mut kirby_ocpp_core::StationConfig)) -> Rig {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    Rig::start_with_mock(csms, Protocol::V21, "Accepted", tweak).await
}

fn kinds(rig: &Rig) -> Vec<String> {
    rig.station
        .snapshot()
        .certificates
        .into_iter()
        .map(|c| c.kind)
        .collect()
}

// ---- A02 ------------------------------------------------------------------------------

#[tokio::test]
async fn a_triggered_request_is_signed_stored_and_listed() {
    let rig = Rig::new().await;
    let authority = ca("Signing CA");
    assert_eq!(
        rig.trigger_message("SignChargingStationCertificate").await,
        "Accepted"
    );
    let request = rig.sign_request(1).await;
    assert_eq!(request["certificateType"], "ChargingStationCertificate");
    assert!(request.get("requestId").is_none(), "2.0.1 has no requestId");
    let csr = request["csr"].as_str().unwrap();
    let dn = subject(csr);
    let id = rig.station.snapshot().charge_point_id;
    assert_eq!(text_of(&dn, &DnType::CommonName), id);
    assert_eq!(text_of(&dn, &DnType::OrganizationName), "kirby-ocpp");
    assert_eq!(rig.station.snapshot().pending_certificate_requests, 1);
    let answer = rig
        .certificate_signed(json!({
            "certificateChain": chain(csr, &authority),
            "certificateType": "ChargingStationCertificate",
        }))
        .await;
    assert_eq!(answer["status"], "Accepted");
    let snapshot = wait_snapshot(&rig.station, "the stored certificate", |s| {
        s.certificates
            .iter()
            .any(|c| c.kind == "ChargingStationCertificate")
            && s.pending_certificate_requests == 0
    })
    .await;
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("PRIVATE"),
        "no key in the snapshot"
    );
    // ws: no TLS identity, so the profile stays.
    assert_eq!(snapshot.security_profile, 0);
    // M04.FR.06: the charging station certificate cannot be deleted.
    let hash = snapshot
        .certificates
        .iter()
        .find(|c| c.kind == "ChargingStationCertificate")
        .unwrap()
        .hash
        .clone();
    let delete = rig
        .call(
            "DeleteCertificate",
            json!({"certificateHashData": {
                "hashAlgorithm": "SHA256",
                "issuerNameHash": hash.issuer_name_hash,
                "issuerKeyHash": hash.issuer_key_hash,
                "serialNumber": hash.serial_number,
            }}),
        )
        .await;
    assert_eq!(delete["status"], "Failed");
    rig.stop().await;
}

#[tokio::test]
async fn an_invalid_chain_is_rejected_reported_and_ends_the_series() {
    let rig = Rig::new().await;
    rig.set_variable("SecurityCtrlr", "CertSigningWaitMinimum", "1")
        .await;
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    rig.sign_request(1).await;
    // A chain for some other key.
    let (other_csr, _) =
        kirby_ocpp_core::pki::x509::generate_csr(&kirby_ocpp_core::pki::x509::CsrSubject {
            common_name: "x",
            organization: "y",
            country: None,
        })
        .unwrap();
    let answer = rig
        .certificate_signed(json!({"certificateChain": chain(&other_csr, &ca("Other"))}))
        .await;
    assert_eq!(answer["status"], "Rejected");
    assert_eq!(answer["statusInfo"]["reasonCode"], "InvalidCertificate");
    let event = rig
        .wait_security_event("InvalidChargingStationCertificate")
        .await;
    assert!(
        event["techInfo"]
            .as_str()
            .unwrap()
            .contains("does not match"),
        "{event}"
    );
    wait_snapshot(&rig.station, "the series ended", |s| {
        s.pending_certificate_requests == 0
    })
    .await;
    // A02.FR.20: no resend after a rejected CertificateSigned (the wait was one second).
    rig.trigger_message("Heartbeat").await;
    rig.wait_calls("Heartbeat", 1).await;
    assert_eq!(rig.calls("SignCertificate").len(), 1);
    rig.stop().await;
}

#[tokio::test]
async fn repeat_times_one_gives_two_resends_then_silence() {
    let rig = Rig::new().await;
    rig.set_variable("SecurityCtrlr", "CertSigningWaitMinimum", "1")
        .await;
    rig.set_variable("SecurityCtrlr", "CertSigningRepeatTimes", "1")
        .await;
    assert_eq!(
        rig.trigger_message("SignChargingStationCertificate").await,
        "Accepted"
    );
    let first = rig.sign_request(1).await;
    // TC_A_23: resent after W and after 2W with the same CSR, then nothing.
    for n in 2..=3 {
        assert_eq!(rig.sign_request(n).await["csr"], first["csr"]);
    }
    wait_snapshot(&rig.station, "the series gave up", |s| {
        s.pending_certificate_requests == 0
    })
    .await;
    assert_eq!(rig.calls("SignCertificate").len(), 3);
    rig.stop().await;
}

#[tokio::test]
async fn a_second_trigger_replaces_the_series_and_combined_has_no_type() {
    let rig = Rig::new().await;
    assert_eq!(
        rig.trigger_message("SignCombinedCertificate").await,
        "Accepted"
    );
    let combined = rig.sign_request(1).await;
    assert!(combined.get("certificateType").is_none(), "{combined}");
    assert_eq!(
        rig.trigger_message("SignCombinedCertificate").await,
        "Accepted"
    );
    let second = rig.sign_request(2).await;
    assert_ne!(second["csr"], combined["csr"], "a new key pair");
    assert_eq!(rig.station.snapshot().pending_certificate_requests, 1);
    // The CSMS signs the newer request without naming the type: it is the station's
    // certificate.
    let answer = rig
        .certificate_signed(json!({
            "certificateChain": chain(second["csr"].as_str().unwrap(), &ca("C"))
        }))
        .await;
    assert_eq!(answer["status"], "Accepted");
    assert!(kinds(&rig).contains(&"ChargingStationCertificate".to_owned()));
    rig.stop().await;
}

#[tokio::test]
async fn the_chain_must_lead_to_an_installed_csms_root() {
    let rig = Rig::new().await;
    let trusted = ca("Trusted CSMS root");
    let stranger = ca("Unknown CA");
    assert_eq!(
        rig.install_root("CSMSRootCertificate", &trusted.0.pem())
            .await,
        "Accepted"
    );
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    let csr = rig.sign_request(1).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    let refused = rig
        .certificate_signed(json!({"certificateChain": chain(&csr, &stranger)}))
        .await;
    assert_eq!(refused["status"], "Rejected");
    assert!(
        refused["statusInfo"]["additionalInfo"]
            .as_str()
            .unwrap()
            .contains("CSMSRootCertificate")
    );
    // Signed by a sub-CA of the installed root: accepted.
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    let csr = rig.sign_request(2).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    let issuing = sub_ca("Issuing CA", &trusted);
    let accepted = rig
        .certificate_signed(json!({"certificateChain": chain(&csr, &issuing)}))
        .await;
    assert_eq!(accepted["status"], "Accepted");
    rig.stop().await;
}

#[tokio::test]
async fn the_2_1_request_id_must_be_known() {
    let rig = rig21(|_| {}).await;
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    let request = rig.sign_request(1).await;
    let id = request["requestId"].as_i64().expect("a requestId on 2.1");
    let csr = request["csr"].as_str().unwrap();
    let authority = ca("CA 21");
    let unknown = rig
        .certificate_signed(
            json!({"certificateChain": chain(csr, &authority), "requestId": id + 1000}),
        )
        .await;
    assert_eq!(unknown["status"], "Rejected");
    assert_eq!(unknown["statusInfo"]["reasonCode"], "UnknownRequestId");
    // The series is still running and the right id is accepted.
    assert_eq!(rig.station.snapshot().pending_certificate_requests, 1);
    let known = rig
        .certificate_signed(json!({"certificateChain": chain(csr, &authority), "requestId": id}))
        .await;
    assert_eq!(known["status"], "Accepted");
    rig.stop().await;
}

// ---- V2G, M03, M04, M06 ---------------------------------------------------------------

#[tokio::test]
async fn the_v2g_certificate_needs_a_secc_id_and_lists_its_sub_ca() {
    let rig = Rig::new().await;
    assert_eq!(rig.trigger_message("SignV2GCertificate").await, "Rejected");
    rig.set_variable("ISO15118Ctrlr", "SeccId", "SECC-7").await;
    let v2g_root = ca("V2G root");
    assert_eq!(
        rig.install_root("V2GRootCertificate", &v2g_root.0.pem())
            .await,
        "Accepted"
    );
    assert_eq!(rig.trigger_message("SignV2GCertificate").await, "Accepted");
    let request = rig.sign_request(1).await;
    assert_eq!(request["certificateType"], "V2GCertificate");
    let csr = request["csr"].as_str().unwrap();
    let dn = subject(csr);
    assert_eq!(text_of(&dn, &DnType::CommonName), "SECC-7");
    assert_eq!(text_of(&dn, &DnType::CountryName), "NL");
    let sub = sub_ca("V2G sub-CA", &v2g_root);
    let chain = format!(
        "{}{}",
        leaf(csr, &sub, 365, Some("http://ocsp.example/")),
        sub.0.pem()
    );
    rig.csms.respond("GetCertificateStatus", |_| {
        Reply::Result(json!({"status": "Accepted", "ocspResult": "AAEC"}))
    });
    let answer = rig
        .certificate_signed(json!({"certificateChain": chain, "certificateType": "V2GCertificate"}))
        .await;
    assert_eq!(answer["status"], "Accepted");
    // M06.FR.07: the leaf names an OCSP responder, the sub-CA does not.
    let status = rig.wait_calls("GetCertificateStatus", 1).await.remove(0);
    assert_eq!(
        status["ocspRequestData"]["responderURL"],
        "http://ocsp.example/"
    );
    // M03.FR.05: the leaf with the sub-CA as its child.
    let ids = rig.installed_ids(json!(["V2GCertificateChain"])).await;
    assert_eq!(ids["status"], "Accepted");
    let entry = &ids["certificateHashDataChain"][0];
    assert_eq!(entry["certificateType"], "V2GCertificateChain");
    assert_eq!(
        entry["childCertificateHashData"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        entry["certificateHashData"]["serialNumber"],
        status["ocspRequestData"]["serialNumber"]
    );
    // The leaf cannot be deleted; the sub-CA goes with the chain below it.
    let leaf_hash = entry["certificateHashData"].clone();
    let child_hash = entry["childCertificateHashData"][0].clone();
    assert_eq!(
        rig.status_of(
            "DeleteCertificate",
            json!({"certificateHashData": leaf_hash})
        )
        .await,
        "Failed"
    );
    assert_eq!(
        rig.status_of(
            "DeleteCertificate",
            json!({"certificateHashData": child_hash})
        )
        .await,
        "Accepted"
    );
    assert_eq!(
        rig.installed_ids(json!(["V2GCertificateChain"])).await["status"],
        "NotFound"
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_v2g_chain_that_ends_with_the_installed_root_keeps_root_and_chain_apart() {
    let rig = Rig::new().await;
    rig.set_variable("ISO15118Ctrlr", "SeccId", "SECC-8").await;
    let v2g_root = ca("V2G root");
    assert_eq!(
        rig.install_root("V2GRootCertificate", &v2g_root.0.pem())
            .await,
        "Accepted"
    );
    assert_eq!(rig.trigger_message("SignV2GCertificate").await, "Accepted");
    let csr = rig.sign_request(1).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    let sub = sub_ca("V2G sub-CA", &v2g_root);
    // leaf + sub-CA + the installed root itself.
    let chain = format!(
        "{}{}{}",
        leaf(&csr, &sub, 365, None),
        sub.0.pem(),
        v2g_root.0.pem()
    );
    let answer = rig
        .certificate_signed(json!({"certificateChain": chain, "certificateType": "V2GCertificate"}))
        .await;
    assert_eq!(answer["status"], "Accepted");
    // M03.FR.05: only the sub-CA is a child; the root is listed as a root.
    let ids = rig.installed_ids(json!(["V2GCertificateChain"])).await;
    let children = ids["certificateHashDataChain"][0]["childCertificateHashData"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(children.len(), 1, "{ids}");
    let roots = rig.installed_ids(json!(["V2GRootCertificate"])).await;
    let root_hash = roots["certificateHashDataChain"][0]["certificateHashData"].clone();
    assert!(!children.contains(&root_hash), "{ids}");
    // Deleting the root deletes the root, not the V2G chain.
    assert_eq!(
        rig.status_of(
            "DeleteCertificate",
            json!({"certificateHashData": root_hash})
        )
        .await,
        "Accepted"
    );
    assert_eq!(
        rig.installed_ids(json!(["V2GRootCertificate"])).await["status"],
        "NotFound"
    );
    assert_eq!(
        rig.installed_ids(json!(["V2GCertificateChain"])).await["status"],
        "Accepted"
    );
    rig.stop().await;
}

#[tokio::test]
async fn roots_of_every_kind_install_list_and_delete() {
    let rig = Rig::new().await;
    let kinds = [
        "V2GRootCertificate",
        "MORootCertificate",
        "CSMSRootCertificate",
        "ManufacturerRootCertificate",
    ];
    let roots: Vec<Ca> = kinds.iter().map(|k| ca(k)).collect();
    for (kind, root) in kinds.iter().zip(&roots) {
        assert_eq!(rig.install_root(kind, &root.0.pem()).await, "Accepted");
        // M05.FR.17: installing it again changes nothing.
        assert_eq!(rig.install_root(kind, &root.0.pem()).await, "Accepted");
    }
    assert_eq!(
        rig.dm_value("SecurityCtrlr", "CertificateEntries").await,
        "4"
    );
    let all = rig.installed_ids(Value::Null).await;
    assert_eq!(all["certificateHashDataChain"].as_array().unwrap().len(), 4);
    let csms = rig.installed_ids(json!(["CSMSRootCertificate"])).await;
    assert_eq!(
        csms["certificateHashDataChain"].as_array().unwrap().len(),
        1
    );
    // Garbage and a certificate that is not a root are rejected (M05.FR.07).
    assert_eq!(
        rig.install_root("MORootCertificate", "junk").await,
        "Rejected"
    );
    let sub = sub_ca("Not a root", &roots[0]);
    assert_eq!(
        rig.install_root("MORootCertificate", &sub.0.pem()).await,
        "Rejected"
    );
    // The store holds 8 (M05.FR.06).
    for n in 0..4 {
        assert_eq!(
            rig.install_root("MORootCertificate", &ca(&format!("Extra {n}")).0.pem())
                .await,
            "Accepted"
        );
    }
    let full = rig
        .call(
            "InstallCertificate",
            json!({"certificateType": "MORootCertificate", "certificate": ca("One too many").0.pem()}),
        )
        .await;
    assert_eq!(full["status"], "Rejected");
    assert_eq!(full["statusInfo"]["reasonCode"], "OutOfStorage");
    // The last CSMS root can be deleted on 2.x; the hash algorithm of the request is used.
    let hash = csms["certificateHashDataChain"][0]["certificateHashData"].clone();
    assert_eq!(
        rig.status_of("DeleteCertificate", json!({"certificateHashData": hash}))
            .await,
        "Accepted"
    );
    assert_eq!(
        rig.status_of("DeleteCertificate", json!({"certificateHashData": hash}))
            .await,
        "NotFound"
    );
    assert_eq!(
        rig.installed_ids(json!(["CSMSRootCertificate"])).await["status"],
        "NotFound"
    );
    assert_eq!(
        rig.dm_value("SecurityCtrlr", "CertificateEntries").await,
        "7"
    );
    rig.stop().await;
}

#[tokio::test]
async fn oem_roots_are_2_1_and_may_be_long() {
    let rig = rig21(|_| {}).await;
    let oem = ca("OEM root");
    assert_eq!(
        rig.install_root("OEMRootCertificate", &oem.0.pem()).await,
        "Accepted"
    );
    let ids = rig.installed_ids(json!(["OEMRootCertificate"])).await;
    assert_eq!(ids["status"], "Accepted");
    assert_eq!(
        ids["certificateHashDataChain"][0]["certificateType"],
        "OEMRootCertificate"
    );
    rig.stop().await;
}

// ---- M01 / M02 ------------------------------------------------------------------------

#[tokio::test]
async fn ev_certificates_repeat_while_contracts_remain_on_2_1() {
    let rig = rig21(|_| {}).await;
    let left = Arc::new(Mutex::new(2_i32));
    let counter = Arc::clone(&left);
    rig.csms.respond("Get15118EVCertificate", move |_| {
        let mut left = counter.lock().unwrap();
        let answer =
            json!({"status": "Accepted", "exiResponse": "BBBB", "remainingContracts": *left});
        *left -= 1;
        Reply::Result(answer)
    });
    let outcome = rig
        .send(Command2::EvCertificate {
            action: CertificateAction::Install,
            exi_request: "AAAA".to_owned(),
            schema_version: None,
            max_chains: Some(3),
        })
        .await;
    let Outcome2::Response { payload } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(payload["remainingContracts"], 0);
    let calls = rig.calls("Get15118EVCertificate");
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[0]["iso15118SchemaVersion"],
        "urn:iso:15118:2:2013:MsgDef"
    );
    assert_eq!(calls[0]["maximumContractCertificateChains"], 3);
    // Disabled: refused without a CALL.
    rig.set_variable(
        "ISO15118Ctrlr",
        "ContractCertificateInstallationEnabled",
        "false",
    )
    .await;
    let refused = rig
        .send_result(Command2::EvCertificate {
            action: CertificateAction::Update,
            exi_request: "AAAA".to_owned(),
            schema_version: None,
            max_chains: None,
        })
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("ContractCertificateInstallationEnabled"),
        "{refused}"
    );
    assert_eq!(rig.calls("Get15118EVCertificate").len(), 3);
    rig.stop().await;
}

#[tokio::test]
async fn an_iso_15118_2_request_is_not_repeated_on_2_1() {
    let rig = rig21(|_| {}).await;
    rig.csms.respond("Get15118EVCertificate", |_| {
        Reply::Result(json!({"status": "Accepted", "exiResponse": "BBBB", "remainingContracts": 2}))
    });
    // M01.FR.06 applies to ISO 15118-20 only, which `maximumContractCertificateChains` marks.
    let outcome = rig
        .send(Command2::EvCertificate {
            action: CertificateAction::Install,
            exi_request: "AAAA".to_owned(),
            schema_version: None,
            max_chains: None,
        })
        .await;
    let Outcome2::Response { payload } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(payload["remainingContracts"], 2);
    assert_eq!(rig.calls("Get15118EVCertificate").len(), 1);
    rig.stop().await;
}

#[tokio::test]
async fn certificate_status_needs_a_v2g_chain_and_ev_chains_need_2_1() {
    let rig = Rig::new().await;
    let error = rig
        .send_result(Command2::CertificateStatus)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no V2G certificate"), "{error}");
    let error = rig
        .send_result(Command2::EvCertificate {
            action: CertificateAction::Install,
            exi_request: "AAAA".to_owned(),
            schema_version: None,
            max_chains: Some(1),
        })
        .await
        .unwrap_err();
    assert!(matches!(error, StationError::InvalidArgument(_)), "{error}");
    rig.stop().await;
}

// ---- scenario steps -------------------------------------------------------------------

#[tokio::test]
async fn the_certificate_steps_run_in_a_scenario() {
    use kirby_ocpp_core::scenario::{CancelToken, RunStatus, Scenario, run_scenario};
    let rig = Rig::new().await;
    let scenario = Scenario::from_toml(
        r#"
name = "certificates"
ocpp_version = "2.0.1"

[[steps]]
action = "request_certificate"
certificate_type = "ChargingStationCertificate"
expect = { status = "Accepted" }

[[steps]]
action = "wait_for"
condition = { kind = "certificate_installed" }
timeout_ms = 8000

[[steps]]
action = "certificate_status"
expect = { error = true }
"#,
    )
    .unwrap();
    let csms_side = async {
        let csr = rig.sign_request(1).await["csr"]
            .as_str()
            .unwrap()
            .to_owned();
        rig.certificate_signed(json!({"certificateChain": chain(&csr, &ca("Step CA"))}))
            .await
    };
    let cancel = CancelToken::new();
    let (report, answer) = tokio::join!(
        timeout(STEP, run_scenario(&rig.station, &scenario, &cancel, None)),
        csms_side
    );
    let report = report.expect("the scenario ends");
    assert_eq!(answer["status"], "Accepted");
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
    rig.stop().await;
}

#[tokio::test]
async fn unanswered_security_events_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    let mut config = kirby_ocpp_core::StationConfig::new(csms.url())
        .with_charge_point_id("CP-A04")
        .with_state_dir(dir.path());
    config.protocol = Protocol::V201;
    Protocol::V201
        .token()
        .clone_into(&mut config.ws_subprotocol);
    // A start without a connection: StartupOfTheDevice waits in the outbox.
    let (station, task) = kirby_ocpp_core::Station2::spawn(
        config,
        Arc::new(kirby_ocpp_core::ManualClock::new(chrono::Utc::now())),
    );
    wait_snapshot(&station, "the startup event waits", |s| {
        s.pending_security_events == 1
    })
    .await;
    station.shutdown().await.unwrap();
    timeout(STEP, task).await.unwrap().unwrap();
    let store = store_of(dir.path(), "CP-A04");
    let LoadOutcome2::Loaded(state) = store.load2().unwrap() else {
        panic!("state file");
    };
    assert_eq!(state.security_events.len(), 1);
    assert_eq!(state.security_events[0].kind, "StartupOfTheDevice");
    // The next start sends the kept event first, then its own.
    let path = dir.path().to_owned();
    let rig = Rig::start_with_mock(csms, Protocol::V201, "Accepted", move |config| {
        config.persist = true;
        config.state_dir = Some(path);
        "CP-A04".clone_into(&mut config.charge_point_id);
    })
    .await;
    let events = rig.wait_calls("SecurityEventNotification", 2).await;
    assert!(events.iter().all(|e| e["type"] == "StartupOfTheDevice"));
    assert!(events[0]["timestamp"].as_str() <= events[1]["timestamp"].as_str());
    wait_snapshot(&rig.station, "the outbox emptied", |s| {
        s.pending_security_events == 0
    })
    .await;
    rig.stop().await;
}

// ---- device model ---------------------------------------------------------------------

#[tokio::test]
async fn the_certificate_variables_are_reported() {
    let rig = Rig::start("Accepted", |config| {
        config.additional_root_certificate_check = true;
    })
    .await;
    for (component, variable, value) in [
        ("SecurityCtrlr", "CertificateEntries", "0"),
        ("SecurityCtrlr", "MaxCertificateChainSize", "10000"),
        ("SecurityCtrlr", "CertSigningWaitMinimum", "20"),
        ("SecurityCtrlr", "CertSigningRepeatTimes", "5"),
        ("SecurityCtrlr", "AdditionalRootCertificateCheck", "true"),
        ("ISO15118Ctrlr", "SeccId", ""),
        ("ISO15118Ctrlr", "CountryName", "NL"),
        ("ISO15118Ctrlr", "OrganizationName", "kirby-ocpp"),
        ("ISO15118Ctrlr", "PnCEnabled", "false"),
        ("ISO15118Ctrlr", "V2GCertificateInstallationEnabled", "true"),
        (
            "ISO15118Ctrlr",
            "ContractCertificateInstallationEnabled",
            "true",
        ),
    ] {
        assert_eq!(rig.dm_value(component, variable).await, value, "{variable}");
    }
    let set = rig
        .call(
            "SetVariables",
            json!({"setVariableData": [{"attributeValue": "0", "component": {"name": "SecurityCtrlr"}, "variable": {"name": "CertSigningWaitMinimum"}}]}),
        )
        .await;
    assert_eq!(set["setVariableResult"][0]["attributeStatus"], "Rejected");
    rig.stop().await;
}

// ---- persistence and A03 --------------------------------------------------------------

fn store_of(dir: &Path, id: &str) -> StationStore {
    StationStore::new_for(FileKind::V2, dir, id)
}

#[tokio::test]
async fn certificates_survive_a_restart_and_keys_stay_in_the_secrets_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    let persist = move |config: &mut kirby_ocpp_core::StationConfig| {
        config.persist = true;
        config.state_dir = Some(path.clone());
    };
    let rig = Rig::start("Accepted", persist.clone()).await;
    let id = rig.station.snapshot().charge_point_id;
    let root = ca("Kept root");
    assert_eq!(
        rig.install_root("ManufacturerRootCertificate", &root.0.pem())
            .await,
        "Accepted"
    );
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    let csr = rig.sign_request(1).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        rig.certificate_signed(json!({"certificateChain": chain(&csr, &ca("CA"))}))
            .await["status"],
        "Accepted"
    );
    rig.stop().await;

    let store = store_of(dir.path(), &id);
    let state_text = std::fs::read_to_string(store.path()).unwrap();
    assert!(state_text.contains("BEGIN CERTIFICATE"));
    assert!(!state_text.contains("PRIVATE KEY"), "keys stay out");
    let secrets: StationSecrets2 = store.load_secrets2().unwrap();
    assert!(secrets.certificate_keys.charging_station.is_some());
    let LoadOutcome2::Loaded(state) = store.load2().unwrap() else {
        panic!("state file");
    };
    assert!(state.certificates.charging_station_chain.is_some());

    let rig = Rig::start("Accepted", persist).await;
    let names = kinds(&rig);
    assert!(
        names.contains(&"ManufacturerRootCertificate".to_owned())
            && names.contains(&"ChargingStationCertificate".to_owned()),
        "{names:?}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_certificate_that_expires_soon_is_renewed_after_the_boot() {
    let dir = tempfile::tempdir().unwrap();
    let id = "CP-A03";
    // A stored certificate valid for ten more days.
    store_with_cs_certificate(dir.path(), id, 10);
    let path = dir.path().to_owned();
    let rig = Rig::start("Accepted", move |config| {
        config.persist = true;
        config.state_dir = Some(path);
        id.clone_into(&mut config.charge_point_id);
    })
    .await;
    // A03.FR.02
    let request = rig.sign_request(1).await;
    assert_eq!(request["certificateType"], "ChargingStationCertificate");
    rig.stop().await;
}

/// A state directory with a charging station certificate of `id` valid for `days` more days.
fn store_with_cs_certificate(dir: &Path, id: &str, days: i64) {
    let (csr, key) =
        kirby_ocpp_core::pki::x509::generate_csr(&kirby_ocpp_core::pki::x509::CsrSubject {
            common_name: id,
            organization: "kirby-ocpp",
            country: None,
        })
        .unwrap();
    let authority = ca("Old CA");
    let short = format!(
        "{}{}",
        leaf(&csr, &authority, days, None),
        authority.0.pem()
    );
    let store = store_of(dir, id);
    let mut state = kirby_ocpp_core::store::PersistedStation2::new(id);
    state.certificates.charging_station_chain = Some(short);
    store.save2(&state).unwrap();
    store
        .save_secrets2(&StationSecrets2 {
            certificate_keys: CertificateKeys {
                charging_station: Some(key),
                ..CertificateKeys::default()
            },
            ..StationSecrets2::default()
        })
        .unwrap();
}

#[tokio::test]
async fn a_refused_renewal_is_not_restarted_by_a_reconnect_until_triggered() {
    let dir = tempfile::tempdir().unwrap();
    let id = "CP-A03-HOLD";
    store_with_cs_certificate(dir.path(), id, 10);
    let path = dir.path().to_owned();
    let rig = Rig::start("Accepted", move |config| {
        config.persist = true;
        config.state_dir = Some(path);
        id.clone_into(&mut config.charge_point_id);
    })
    .await;
    rig.sign_request(1).await;
    // A chain for some other key: Rejected, the series ends.
    let (other_csr, _) =
        kirby_ocpp_core::pki::x509::generate_csr(&kirby_ocpp_core::pki::x509::CsrSubject {
            common_name: "x",
            organization: "y",
            country: None,
        })
        .unwrap();
    let answer = rig
        .certificate_signed(json!({"certificateChain": chain(&other_csr, &ca("Other"))}))
        .await;
    assert_eq!(answer["status"], "Rejected");
    wait_snapshot(&rig.station, "the series ended", |s| {
        s.pending_certificate_requests == 0
    })
    .await;
    // A reconnect runs the expiry check again (A03.FR.19: no new request until triggered).
    let heartbeats = rig.calls("Heartbeat").len();
    rig.csms.drop_connection().unwrap();
    rig.csms.wait_for_connection_count(2, STEP).await.unwrap();
    rig.wait_calls("Heartbeat", heartbeats + 1).await;
    // Calls go out in order: anything the reconnect started is sent before this heartbeat.
    assert_eq!(rig.trigger_message("Heartbeat").await, "Accepted");
    rig.wait_calls("Heartbeat", heartbeats + 2).await;
    assert_eq!(rig.calls("SignCertificate").len(), 1);
    // A trigger asks again.
    assert_eq!(
        rig.trigger_message("SignChargingStationCertificate").await,
        "Accepted"
    );
    rig.sign_request(2).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_stale_ocsp_cache_is_refreshed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let id = "CP-M06";
    let (csr, key) =
        kirby_ocpp_core::pki::x509::generate_csr(&kirby_ocpp_core::pki::x509::CsrSubject {
            common_name: "SECC-9",
            organization: "kirby-ocpp",
            country: Some("NL"),
        })
        .unwrap();
    let authority = ca("V2G CA");
    let v2g = format!(
        "{}{}",
        leaf(&csr, &authority, 365, Some("http://ocsp.example/")),
        authority.0.pem()
    );
    let store = store_of(dir.path(), id);
    let mut state = kirby_ocpp_core::store::PersistedStation2::new(id);
    state.certificates.v2g_chain = Some(v2g);
    // Fetched eight days ago: older than the weekly refresh (M06.FR.10).
    state
        .certificates
        .ocsp
        .push(kirby_ocpp_core::station2::OcspEntry {
            hash: kirby_ocpp_core::ocpp::messages::CertificateHashData {
                hash_algorithm: kirby_ocpp_core::ocpp::messages::HashAlgorithm::Sha256,
                issuer_name_hash: "aa".to_owned(),
                issuer_key_hash: "bb".to_owned(),
                serial_number: "1".to_owned(),
            },
            result: "AAEC".to_owned(),
            fetched_at: chrono::Utc::now() - chrono::Duration::days(8),
        });
    store.save2(&state).unwrap();
    store
        .save_secrets2(&StationSecrets2 {
            certificate_keys: CertificateKeys {
                v2g: Some(key),
                ..CertificateKeys::default()
            },
            ..StationSecrets2::default()
        })
        .unwrap();
    let path = dir.path().to_owned();
    let rig = Rig::start("Accepted", move |config| {
        config.persist = true;
        config.state_dir = Some(path);
        id.clone_into(&mut config.charge_point_id);
    })
    .await;
    let status = rig.wait_calls("GetCertificateStatus", 1).await.remove(0);
    assert_eq!(
        status["ocspRequestData"]["responderURL"],
        "http://ocsp.example/"
    );
    rig.stop().await;
}

// ---- TLS: stored certificate, rotation, fallback root -----------------------------------

/// Accepts any client certificate; handshake signatures are still checked.
#[derive(Debug)]
struct AnyClientCertificate(Arc<rustls::crypto::CryptoProvider>);

impl ClientCertVerifier for AnyClientCertificate {
    fn root_hint_subjects(&self) -> &[TlsDistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// A TLS front for a plain mock CSMS: records the client certificate of every connection and
/// closes the ones that present `refused`; forwards the others.
struct Gate {
    url: String,
    authority: Ca,
    presented: watch::Receiver<Vec<Option<Vec<u8>>>>,
}

async fn gate(upstream: &MockCsms, refused: Arc<Mutex<Option<Vec<u8>>>>) -> Gate {
    let upstream: SocketAddr = upstream
        .url()
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let authority = ca("Gate CA");
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.signed_by(&key, &authority.1).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(Arc::new(AnyClientCertificate(provider)))
        .with_single_cert(
            vec![cert.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen, presented) = watch::channel(Vec::new());
    let seen = Arc::new(seen);
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let seen = Arc::clone(&seen);
            let refused = Arc::clone(&refused);
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(tcp).await else {
                    return;
                };
                let der = stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .map(|c| c.as_ref().to_vec());
                seen.send_modify(|all| all.push(der.clone()));
                if der.is_some() && *refused.lock().unwrap() == der {
                    use tokio::io::AsyncWriteExt;
                    let _ = stream.shutdown().await;
                    return;
                }
                if let Ok(mut plain) = tokio::net::TcpStream::connect(upstream).await {
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut plain).await;
                }
            });
        }
    });
    Gate {
        url: format!("wss://127.0.0.1:{port}/ocpp"),
        authority,
        presented,
    }
}

/// Waits until the gate saw a connection presenting `der`.
async fn wait_presented(gate: &Gate, der: &[u8]) {
    let mut presented = gate.presented.clone();
    timeout(
        STEP,
        presented.wait_for(|all| all.iter().any(|seen| seen.as_deref() == Some(der))),
    )
    .await
    .expect("the certificate is presented")
    .expect("the gate runs");
}

fn write(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[tokio::test]
async fn a_signed_certificate_replaces_the_command_line_one_after_a_reconnect() {
    let csms = kirby_ocpp_testkit::MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    let refused = Arc::new(Mutex::new(None));
    let gate = gate(&csms, Arc::clone(&refused)).await;
    let dir = tempfile::tempdir().unwrap();
    // The `--tls-cert` pair.
    let cli_authority = ca("CLI CA");
    let cli_key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, "CLI");
    let cli_cert = params.signed_by(&cli_key, &cli_authority.1).unwrap();
    let cert_file = write(dir.path(), "cli.pem", &cli_cert.pem());
    let key_file = write(dir.path(), "cli.key", &cli_key.serialize_pem());
    let ca_file = write(dir.path(), "gate.pem", &gate.authority.0.pem());
    let url = gate.url.clone();
    let rig = Rig::start_with_mock(csms, Protocol::V201, "Accepted", move |config| {
        config.url = url;
        config.tls.server_name = Some("localhost".to_owned());
        config.tls.cert_file = Some(cert_file);
        config.tls.key_file = Some(key_file);
        config.tls.ca_file = Some(ca_file);
    })
    .await;
    assert_eq!(rig.station.snapshot().security_profile, 3);
    wait_presented(&gate, cli_cert.der()).await;
    assert_eq!(
        rig.trigger_message("SignChargingStationCertificate").await,
        "Accepted"
    );
    let csr = rig.sign_request(1).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    let signed = chain(&csr, &ca("Station CA"));
    assert_eq!(
        rig.certificate_signed(
            json!({"certificateChain": signed, "certificateType": "ChargingStationCertificate"})
        )
        .await["status"],
        "Accepted"
    );
    // TC_A_11: the station reconnects and presents the new certificate, without a new boot.
    wait_presented(&gate, &first_der(&signed)).await;
    rig.wait_calls("Heartbeat", 1).await;
    assert_eq!(rig.calls("BootNotification").len(), 1);
    assert_eq!(rig.station.snapshot().security_profile, 3);
    rig.stop().await;
}

#[tokio::test]
async fn a_renewed_certificate_that_is_refused_falls_back_to_the_previous_one() {
    let csms = kirby_ocpp_testkit::MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    let refused = Arc::new(Mutex::new(None));
    let gate = gate(&csms, Arc::clone(&refused)).await;
    let dir = tempfile::tempdir().unwrap();
    let ca_file = write(dir.path(), "gate.pem", &gate.authority.0.pem());
    let url = gate.url.clone();
    let path = dir.path().to_owned();
    let id = "CP-ROT";
    // A working stored certificate.
    let (old_csr, old_key) =
        kirby_ocpp_core::pki::x509::generate_csr(&kirby_ocpp_core::pki::x509::CsrSubject {
            common_name: id,
            organization: "kirby-ocpp",
            country: None,
        })
        .unwrap();
    let authority = ca("Station CA");
    let old_chain = chain(&old_csr, &authority);
    let store = store_of(dir.path(), id);
    let mut state = kirby_ocpp_core::store::PersistedStation2::new(id);
    state.certificates.charging_station_chain = Some(old_chain.clone());
    store.save2(&state).unwrap();
    store
        .save_secrets2(&StationSecrets2 {
            certificate_keys: CertificateKeys {
                charging_station: Some(old_key),
                ..CertificateKeys::default()
            },
            ..StationSecrets2::default()
        })
        .unwrap();
    let rig = Rig::start_with_mock(csms, Protocol::V201, "Accepted", move |config| {
        config.url = url;
        config.tls.server_name = Some("localhost".to_owned());
        config.tls.ca_file = Some(ca_file);
        config.persist = true;
        config.state_dir = Some(path);
        id.clone_into(&mut config.charge_point_id);
    })
    .await;
    assert_eq!(rig.station.snapshot().security_profile, 3);
    wait_presented(&gate, &first_der(&old_chain)).await;
    rig.send(Command2::RequestCertificate {
        certificate_type: CertificateRequestKind::ChargingStation,
    })
    .await;
    let csr = rig.sign_request(1).await["csr"]
        .as_str()
        .unwrap()
        .to_owned();
    let new_chain = chain(&csr, &authority);
    // The CSMS will not accept the new certificate.
    *refused.lock().unwrap() = Some(first_der(&new_chain));
    assert_eq!(
        rig.certificate_signed(json!({"certificateChain": new_chain}))
            .await["status"],
        "Accepted"
    );
    // A02.FR.28 / A02.FR.29
    let event = rig
        .wait_security_event("DiscardedRenewedClientCertificate")
        .await;
    assert!(event["techInfo"].is_string());
    let snapshot = wait_snapshot(&rig.station, "the previous certificate back", |s| {
        !s.certificates
            .iter()
            .any(|c| c.kind == "PreviousChargingStationCertificate")
    })
    .await;
    let current = snapshot
        .certificates
        .iter()
        .find(|c| c.kind == "ChargingStationCertificate")
        .unwrap();
    let old_serial = &kirby_ocpp_core::pki::x509::parse_pem_chain(&old_chain).unwrap()[0].serial;
    assert_eq!(&current.serial_number, old_serial);
    rig.stop().await;
}

#[tokio::test]
async fn a_refused_csms_certificate_is_reported_once_and_the_fallback_root_is_tried() {
    let csms = kirby_ocpp_testkit::MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .unwrap();
    let gate = gate(&csms, Arc::new(Mutex::new(None))).await;
    let url = gate.url.clone();
    // The gate's CA is the installed CSMS root; no --tls-ca, so only installed roots count.
    let dir = tempfile::tempdir().unwrap();
    let id = "CP-ARCC";
    let store = store_of(dir.path(), id);
    let mut state = kirby_ocpp_core::store::PersistedStation2::new(id);
    state
        .certificates
        .roots
        .roots
        .push(kirby_ocpp_core::pki::root_store::StoredRoot {
            kind: kirby_ocpp_core::ocpp::v2::messages::InstallCertificateUse::CsmsRootCertificate,
            pem: gate.authority.0.pem(),
            fallback: false,
        });
    store.save2(&state).unwrap();
    let path = dir.path().to_owned();
    let rig = Rig::start_with_mock(csms, Protocol::V201, "Accepted", move |config| {
        config.url = url;
        config.tls.server_name = Some("localhost".to_owned());
        config.persist = true;
        config.state_dir = Some(path);
        config.additional_root_certificate_check = true;
        id.clone_into(&mut config.charge_point_id);
    })
    .await;
    // M05.FR.09: a successor root signed by the installed one replaces it; the old one stays
    // as the fallback.
    let successor = sub_ca("Successor root", &gate.authority);
    assert_eq!(
        rig.install_root("CSMSRootCertificate", &successor.0.pem())
            .await,
        "Accepted"
    );
    // A root not signed by the installed one is refused.
    assert_eq!(
        rig.install_root("CSMSRootCertificate", &ca("Stranger").0.pem())
            .await,
        "Rejected"
    );
    let boots = rig.calls("BootNotification").len();
    rig.send(Command2::Reconnect).await;
    // The gate's certificate does not chain to the successor: refused once, reported once
    // (A00.FR.310), then the fallback root connects (M05.FR.14).
    let event = rig.wait_security_event("InvalidCsmsCertificate").await;
    assert!(event["techInfo"].is_string());
    rig.csms
        .wait_for_call_count_after(0, "BootNotification", boots + 1, |_| true, STEP)
        .await
        .expect("connected again");
    let events = rig
        .calls("SecurityEventNotification")
        .into_iter()
        .filter(|event| event["type"] == "InvalidCsmsCertificate")
        .count();
    assert_eq!(events, 1);
    // Connected through the fallback: it stays.
    assert_eq!(
        rig.dm_value("SecurityCtrlr", "CertificateEntries").await,
        "2"
    );
    rig.stop().await;
}
