//! The signing CA: `SignCertificate` answered `Accepted` is followed by a `CertificateSigned`
//! whose chain verifies against the CA, in OCPP 1.6, 2.0.1 and 2.1; the manual
//! `sign_certificate`; and the 2.x fold of `GetInstalledCertificateIds`.

use std::sync::Arc;
use std::time::Duration;

use kirby_csms_core::{
    CsmsError, CsmsEvent, CsmsHandle, Frame, SignOptions, SigningCa, StationState,
};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose, PublicKeyData as _,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::time::timeout;
use x509_parser::certificate::X509Certificate;

use crate::v201_support::{Client, STEP, boot_payload, result_of, start};

const CALL: Option<Duration> = Some(Duration::from_secs(10));

/// A self-signed CA: the engine's signing CA and its certificate DER.
pub(crate) fn signing_ca() -> (Arc<SigningCa>, Vec<u8>) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "Signing CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let cert = params.self_signed(&key).unwrap();
    let ca = SigningCa::from_pem(&cert.pem(), &key.serialize_pem()).unwrap();
    (Arc::new(ca), cert.der().to_vec())
}

/// A P-256 CSR with this Common Name.
pub(crate) fn csr(common_name: &str) -> String {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    params.serialize_request(&key).unwrap().pem().unwrap()
}

async fn engine_with_ca() -> (CsmsHandle, Vec<u8>) {
    let (ca, der) = signing_ca();
    let csms = start(|config| config.signing_ca = Some(ca)).await;
    (csms, der)
}

/// The DER blocks of a PEM chain.
fn ders(chain: &str) -> Vec<Vec<u8>> {
    x509_parser::pem::Pem::iter_from_buffer(chain.as_bytes())
        .map(|block| block.unwrap().contents)
        .collect()
}

fn parse(der: &[u8]) -> X509Certificate<'_> {
    x509_parser::parse_x509_certificate(der).unwrap().1
}

/// Checks that `chain` is a leaf for `station` signed by the CA, followed by the CA.
fn assert_chain(chain: &str, station: &str, ca_der: &[u8]) {
    let blocks = ders(chain);
    assert_eq!(blocks.len(), 2, "leaf and CA");
    assert_eq!(blocks[1], ca_der);
    let (leaf, ca) = (parse(&blocks[0]), parse(ca_der));
    assert_eq!(leaf.subject().to_string(), format!("CN={station}"));
    leaf.verify_signature(Some(ca.public_key()))
        .expect("signed by the CA");
    assert!(!leaf.is_ca());
    assert!(leaf.validity().is_valid());
}

/// Connects and boots a station of `subprotocol`.
async fn booted(csms: &CsmsHandle, id: &str, subprotocol: &str) -> Client {
    let mut client = Client::connect(csms, id, subprotocol).await;
    let boot = if subprotocol == "ocpp1.6" {
        json!({"chargePointVendor": "V", "chargePointModel": "M"})
    } else {
        boot_payload()
    };
    let answer = result_of(client.call("BootNotification", boot).await);
    assert_eq!(answer["status"], "Accepted");
    client
}

/// Sends `SignCertificate`, checks the `Accepted` answer and returns the payload of the
/// `CertificateSigned` that follows (answered `Accepted`).
async fn sign_flow(client: &mut Client, request: Value) -> Value {
    let answer = result_of(client.call("SignCertificate", request).await);
    assert_eq!(answer, json!({"status": "Accepted"}));
    let (action, payload) = client.serve_next_call(json!({"status": "Accepted"})).await;
    assert_eq!(action, "CertificateSigned");
    payload
}

#[tokio::test]
async fn ocpp16_accepted_request_gets_a_chain_that_verifies() {
    let (csms, ca_der) = engine_with_ca().await;
    let mut client = booted(&csms, "CP-S16", "ocpp1.6").await;
    let payload = sign_flow(&mut client, json!({"csr": csr("CP-S16")})).await;
    let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["certificateChain"]);
    assert_chain(
        payload["certificateChain"].as_str().unwrap(),
        "CP-S16",
        &ca_der,
    );
    csms.shutdown().await;
}

#[tokio::test]
async fn ocpp201_echoes_the_certificate_type() {
    let (csms, ca_der) = engine_with_ca().await;
    let mut client = booted(&csms, "CP-S201", "ocpp2.0.1").await;
    let request = json!({"csr": csr("CP-S201"), "certificateType": "ChargingStationCertificate"});
    let payload = sign_flow(&mut client, request).await;
    assert_eq!(payload["certificateType"], "ChargingStationCertificate");
    assert!(payload.get("requestId").is_none());
    assert_chain(
        payload["certificateChain"].as_str().unwrap(),
        "CP-S201",
        &ca_der,
    );
    let state = client
        .wait_state(&csms, |s| s.certificate_request.is_some())
        .await;
    let request = state.certificate_request.unwrap();
    assert_eq!(
        request.certificate_type.as_deref(),
        Some("ChargingStationCertificate")
    );
    csms.shutdown().await;
}

#[tokio::test]
async fn ocpp21_echoes_the_request_id() {
    let (csms, ca_der) = engine_with_ca().await;
    let mut client = booted(&csms, "CP-S21", "ocpp2.1").await;
    let request = json!({"csr": csr("CP-S21"), "requestId": 42});
    let payload = sign_flow(&mut client, request).await;
    assert_eq!(payload["requestId"], 42);
    assert!(payload.get("certificateType").is_none());
    assert_chain(
        payload["certificateChain"].as_str().unwrap(),
        "CP-S21",
        &ca_der,
    );
    csms.shutdown().await;
}

/// Waits for the `SigningRefused` event of `station` and returns its reason.
/// A script that waits for a CALL and then acts on it (`wait_call SignCertificate`, then
/// `sign_certificate`) must find the CALL already folded into the state: the state change is
/// published before the CALL frame.
#[tokio::test]
async fn a_station_call_is_in_the_state_when_its_frame_is_published() {
    let (csms, _) = engine_with_ca().await;
    let mut events = csms.subscribe();
    let mut client = booted(&csms, "CP-ORD", "ocpp1.6").await;
    let answer = result_of(
        client
            .call("SignCertificate", json!({"csr": csr("CP-ORD")}))
            .await,
    );
    assert_eq!(answer, json!({"status": "Accepted"}));
    let mut changed = false;
    timeout(STEP, async {
        loop {
            match events.recv().await {
                Ok(CsmsEvent::StateChanged { station }) if station == "CP-ORD" => changed = true,
                Ok(CsmsEvent::Frame {
                    station,
                    frame: Frame::Call { action, .. },
                    ..
                }) if station == "CP-ORD" && action == "SignCertificate" => {
                    let state = csms.state("CP-ORD").expect("station state");
                    assert!(state.certificate_request.is_some());
                    return;
                }
                // Only a change after the frames of the boot counts.
                Ok(CsmsEvent::Frame { station, .. }) if station == "CP-ORD" => changed = false,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("events closed"),
            }
        }
    })
    .await
    .expect("the SignCertificate frame in time");
    assert!(changed, "the state change comes before the CALL frame");
    csms.shutdown().await;
}

async fn refusal(events: &mut broadcast::Receiver<CsmsEvent>, station: &str) -> String {
    timeout(STEP, async {
        loop {
            match events.recv().await {
                Ok(CsmsEvent::SigningRefused { station: s, reason }) if s == station => {
                    return reason;
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("events closed"),
            }
        }
    })
    .await
    .expect("refusal in time")
}

#[tokio::test]
async fn a_csr_for_another_name_is_not_signed() {
    let (csms, _) = engine_with_ca().await;
    let mut events = csms.subscribe();
    let mut client = booted(&csms, "CP-NAME", "ocpp2.0.1").await;
    let answer = result_of(
        client
            .call("SignCertificate", json!({"csr": csr("CP-OTHER")}))
            .await,
    );
    assert_eq!(answer["status"], "Accepted");
    let reason = refusal(&mut events, "CP-NAME").await;
    assert_eq!(
        reason,
        r#"the CSR common name "CP-OTHER" is not the station id"#
    );
    // Nothing else was queued: the next answer is the heartbeat's, not a CALL.
    let heartbeat = client.call("Heartbeat", json!({})).await;
    assert!(matches!(heartbeat, Frame::CallResult { .. }));
    csms.shutdown().await;
}

/// A P-256 CSR with this Common Name and the DER public key it carries.
fn csr_and_key(common_name: &str) -> (String, Vec<u8>) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    let csr = params.serialize_request(&key).unwrap().pem().unwrap();
    (csr, key.subject_public_key_info())
}

#[tokio::test]
async fn a_rejected_request_is_not_signed() {
    let (csms, _) = engine_with_ca().await;
    csms.respond("SignCertificate", |_| {
        kirby_csms_core::Reply::Result(json!({"status": "Rejected"}))
    });
    let mut client = booted(&csms, "CP-REJ", "ocpp1.6").await;
    let answer = result_of(
        client
            .call("SignCertificate", json!({"csr": csr("CP-REJ")}))
            .await,
    );
    assert_eq!(answer["status"], "Rejected");
    // A later request answered `Accepted` is signed. A `CertificateSigned` for the rejected
    // CSR would be queued before it (the signing task starts with the reply and this
    // runtime runs it before the client reads that reply), so the first CALL must carry the
    // accepted key, and `call` fails on a CALL that arrives before the answer.
    csms.respond("SignCertificate", |_| {
        kirby_csms_core::Reply::Result(json!({"status": "Accepted"}))
    });
    let (accepted, accepted_key) = csr_and_key("CP-REJ");
    let answer = result_of(
        client
            .call("SignCertificate", json!({"csr": accepted}))
            .await,
    );
    assert_eq!(answer["status"], "Accepted");
    let (action, payload) = client.serve_next_call(json!({"status": "Accepted"})).await;
    assert_eq!(action, "CertificateSigned");
    let blocks = ders(payload["certificateChain"].as_str().unwrap());
    assert_eq!(parse(&blocks[0]).public_key().raw, accepted_key.as_slice());
    let heartbeat = client.call("Heartbeat", json!({})).await;
    assert!(matches!(heartbeat, Frame::CallResult { .. }));
    csms.shutdown().await;
}

#[tokio::test]
async fn manual_signing_reissues_the_last_csr() {
    let (csms, ca_der) = engine_with_ca().await;
    let mut client = booted(&csms, "CP-MAN", "ocpp2.1").await;
    let error = csms
        .sign_certificate("CP-MAN", SignOptions::default(), CALL)
        .await
        .unwrap_err();
    assert!(
        matches!(error, CsmsError::NoCertificateRequest { .. }),
        "{error}"
    );
    let request = json!({"csr": csr("CP-MAN"), "certificateType": "ChargingStationCertificate",
        "requestId": 5});
    sign_flow(&mut client, request).await;

    let signer = csms.clone();
    let sent = tokio::spawn(async move {
        let options = SignOptions {
            valid_days: Some(10),
            expired: true,
        };
        signer.sign_certificate("CP-MAN", options, CALL).await
    });
    let (action, payload) = client.serve_next_call(json!({"status": "Rejected"})).await;
    assert_eq!(action, "CertificateSigned");
    assert_eq!(payload["requestId"], 5);
    assert_eq!(payload["certificateType"], "ChargingStationCertificate");
    let chain = payload["certificateChain"].as_str().unwrap();
    let blocks = ders(chain);
    assert_eq!(blocks[1], ca_der);
    let leaf = parse(&blocks[0]);
    assert!(leaf.validity().time_to_expiration().is_none(), "expired");
    let answer = timeout(STEP, sent).await.unwrap().unwrap().unwrap();
    assert_eq!(result_of(answer), json!({"status": "Rejected"}));

    let error = csms
        .sign_certificate(
            "CP-MAN",
            SignOptions {
                valid_days: Some(0),
                expired: false,
            },
            CALL,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, CsmsError::SigningFailed { .. }), "{error}");
    let error = csms
        .sign_certificate("CP-NONE", SignOptions::default(), CALL)
        .await
        .unwrap_err();
    assert!(matches!(error, CsmsError::UnknownStation { .. }), "{error}");
    csms.shutdown().await;
}

#[tokio::test]
async fn manual_signing_needs_a_ca() {
    let csms = start(|_| {}).await;
    let mut client = booted(&csms, "CP-NOCA", "ocpp1.6").await;
    let answer = result_of(
        client
            .call("SignCertificate", json!({"csr": csr("CP-NOCA")}))
            .await,
    );
    assert_eq!(answer["status"], "Accepted");
    client
        .wait_state(&csms, |s| s.certificate_request.is_some())
        .await;
    let error = csms
        .sign_certificate("CP-NOCA", SignOptions::default(), CALL)
        .await
        .unwrap_err();
    assert!(matches!(error, CsmsError::NoSigningCa), "{error}");
    // Without a CA the engine sends nothing after the answer.
    let heartbeat = client.call("Heartbeat", json!({})).await;
    assert!(matches!(heartbeat, Frame::CallResult { .. }));
    csms.shutdown().await;
}

#[tokio::test]
async fn installed_certificate_ids_of_a_2x_station_are_folded() {
    let csms = start(|_| {}).await;
    let mut client = booted(&csms, "CP-IDS", "ocpp2.0.1").await;
    let caller = csms.clone();
    let sent = tokio::spawn(async move {
        caller
            .call(
                "CP-IDS",
                "GetInstalledCertificateIds",
                json!({"certificateType": ["CSMSRootCertificate"]}),
            )
            .await
    });
    let hash = json!({"hashAlgorithm": "SHA256", "issuerNameHash": "aa", "issuerKeyHash": "bb",
        "serialNumber": "01"});
    let (action, _) = client
        .serve_next_call(json!({"status": "Accepted", "certificateHashDataChain": [
            {"certificateType": "CSMSRootCertificate", "certificateHashData": hash}]}))
        .await;
    assert_eq!(action, "GetInstalledCertificateIds");
    timeout(STEP, sent).await.unwrap().unwrap().unwrap();
    let state: StationState = client
        .wait_state(&csms, |s| {
            s.installed_certificates.contains_key("CSMSRootCertificate")
        })
        .await;
    let roots = &state.installed_certificates["CSMSRootCertificate"];
    assert_eq!(roots.total, 1);
    assert_eq!(roots.certificates[0].serial_number, "01");
    assert_eq!(state.installed_certificates.len(), 1);
    csms.shutdown().await;
}
