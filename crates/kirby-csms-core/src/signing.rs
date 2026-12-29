//! Signing of station certificate requests with a configured CA ([`SigningCa`]).
//!
//! With [`crate::CsmsConfig::signing_ca`] set, the engine answers the flow of OCPP 1.6
//! (Security Whitepaper) and 2.x A02/A03 itself: after it answered a `SignCertificate` with
//! `Accepted`, it signs the CSR and sends `CertificateSigned` with the leaf followed by the CA
//! certificate(s). [`crate::CsmsHandle::sign_certificate`] signs the station's last CSR again
//! on demand.
//!
//! The leaf keeps the subject of the CSR. For a charging station certificate (1.6, a 2.x
//! request of type `ChargingStationCertificate` or without a type) the Common Name must equal
//! the station id, as security profile 3 requires; another name is refused. A V2G certificate
//! names the SECC instead and is signed without that check. The leaf is never a CA, whatever the CSR
//! asks for. A CSR that asks for no key usage or no extended key usage gets a default for
//! that extension, except for a V2G certificate: `digitalSignature`, and `clientAuth` (plus
//! `serverAuth` for a 2.x request without a type, which also serves ISO 15118).

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyPair, KeyUsagePurpose, PublicKeyData as _, SerialNumber,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use x509_parser::prelude::FromDer as _;

use crate::error::CsmsError;

mod check;
pub use check::CheckedCsr;

/// Validity of a signed certificate when none is asked for, in days.
pub const DEFAULT_VALID_DAYS: u32 = 365;
/// Longest validity [`SignOptions::valid_days`] accepts, in days (ten years).
pub const MAX_VALID_DAYS: u32 = 3650;
/// Longest `certificateChain` of a `CertificateSigned` (the schema limit of 1.6, 2.0.1 and 2.1).
const MAX_CHAIN_LEN: usize = 10_000;
/// Longest CSR the engine tries to sign (twice the 5500-character schema limit, for a station
/// that sends more while inbound validation is off).
pub(crate) const MAX_CSR_LEN: usize = 11_000;
/// Longest Common Name quoted in a refusal.
const MAX_QUOTED_NAME: usize = 64;

/// How [`crate::CsmsHandle::sign_certificate`] signs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignOptions {
    /// Validity in days, 1 to [`MAX_VALID_DAYS`]; `None` is [`DEFAULT_VALID_DAYS`].
    pub valid_days: Option<u32>,
    /// Issue a certificate that has already expired: it ended yesterday and lasted
    /// `valid_days` (for tests where the station must refuse the certificate).
    pub expired: bool,
}

impl SignOptions {
    /// Checks [`SignOptions::valid_days`].
    pub fn check(&self) -> Result<(), String> {
        match self.valid_days {
            Some(days) if !(1..=MAX_VALID_DAYS).contains(&days) => Err(format!(
                "`valid_days` must be 1 to {MAX_VALID_DAYS}, got {days}"
            )),
            _ => Ok(()),
        }
    }
}

/// A CA certificate with its private key that signs station CSRs. Build it with
/// [`SigningCa::from_pem`]; the key never shows in `Debug`.
pub struct SigningCa {
    issuer: Issuer<'static, KeyPair>,
    /// The certificate blocks of the CA file, re-encoded, each ending with a newline.
    chain_pem: String,
    subject: String,
}

impl fmt::Debug for SigningCa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningCa")
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

impl SigningCa {
    /// The CA from the PEM text of its certificate file and its private key (unencrypted
    /// PKCS#8, `BEGIN PRIVATE KEY`). The first certificate of the file signs; any further ones
    /// (the issuers of an intermediate CA) are sent after it in every chain. The first
    /// certificate must be a CA (basic constraints) and match the key.
    pub fn from_pem(cert_pem: &str, key_pem: &str) -> Result<Self, CsmsError> {
        let config = |message: String| CsmsError::Config(format!("signing CA: {message}"));
        let mut blocks = Vec::new();
        for block in x509_parser::pem::Pem::iter_from_buffer(cert_pem.as_bytes()) {
            let block = block.map_err(|e| config(format!("the certificate file: {e}")))?;
            if block.label == "CERTIFICATE" {
                blocks.push(block.contents);
            }
        }
        let first = blocks
            .first()
            .ok_or_else(|| config("the certificate file holds no CERTIFICATE block".into()))?;
        let key = KeyPair::from_pem(key_pem).map_err(|e| {
            config(format!(
                "the key: {e}; expected an unencrypted PKCS#8 key (BEGIN PRIVATE KEY), \
                 convert another key with `openssl pkcs8 -topk8 -nocrypt`"
            ))
        })?;
        let (_, cert) = x509_parser::parse_x509_certificate(first)
            .map_err(|e| config(format!("the certificate: {e}")))?;
        if !cert.is_ca() {
            return Err(config(
                "the certificate is not a CA (basic constraints CA:TRUE missing)".into(),
            ));
        }
        if cert.public_key().subject_public_key.data.as_ref() != key.der_bytes() {
            return Err(config("the key does not belong to the certificate".into()));
        }
        let subject = cert.subject().to_string();
        let issuer = Issuer::from_ca_cert_der(&first.as_slice().into(), key)
            .map_err(|e| config(format!("the certificate: {e}")))?;
        let mut chain_pem = String::new();
        for der in &blocks {
            chain_pem.push_str(&pem_block("CERTIFICATE", der));
        }
        Ok(Self {
            issuer,
            chain_pem,
            subject,
        })
    }

    /// The subject of the signing certificate, as text.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The `certificateChain` for `request`: the signed leaf, then the CA certificate(s).
    /// `station` is the id a charging station certificate must name. The error is a short
    /// reason for people.
    pub(crate) fn chain_for(
        &self,
        station: &str,
        protocol: Protocol,
        request: &SignRequest,
        options: SignOptions,
        now: DateTime<Utc>,
    ) -> Result<String, String> {
        options.check()?;
        if request.csr.len() > MAX_CSR_LEN {
            return Err(format!("the CSR is longer than {MAX_CSR_LEN} characters"));
        }
        if request.names_the_station() {
            let name = common_name(&request.csr)?;
            if name != station {
                let quoted: String = name.chars().take(MAX_QUOTED_NAME).collect();
                return Err(format!(
                    "the CSR common name {quoted:?} is not the station id"
                ));
            }
        }
        let mut csr = CertificateSigningRequestParams::from_pem(&request.csr)
            .map_err(|e| format!("the CSR cannot be used: {e}"))?;
        let params = &mut csr.params;
        params.is_ca = IsCa::ExplicitNoCa;
        params.name_constraints = None;
        let use_for = request.use_for(protocol);
        if use_for != Use::V2g {
            if params.key_usages.is_empty() {
                params.key_usages.push(KeyUsagePurpose::DigitalSignature);
            }
            if params.extended_key_usages.is_empty() {
                params
                    .extended_key_usages
                    .push(ExtendedKeyUsagePurpose::ClientAuth);
                if use_for == Use::Both {
                    params
                        .extended_key_usages
                        .push(ExtendedKeyUsagePurpose::ServerAuth);
                }
            }
        }
        set_validity(params, options, now);
        params.serial_number = Some(next_serial(now));
        params.use_authority_key_identifier_extension = true;
        let leaf = csr
            .signed_by(&self.issuer)
            .map_err(|e| format!("signing failed: {e}"))?;
        let mut chain = leaf.pem();
        if !chain.ends_with('\n') {
            chain.push('\n');
        }
        chain.push_str(&self.chain_pem);
        if chain.len() > MAX_CHAIN_LEN {
            return Err(format!(
                "the chain is longer than {MAX_CHAIN_LEN} characters"
            ));
        }
        Ok(chain)
    }
}

/// The parts of a `SignCertificate` request the signing needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignRequest {
    pub csr: String,
    /// 2.x `certificateType` as sent; `None` in 1.6 and when absent.
    pub certificate_type: Option<String>,
    /// 2.1 `requestId`.
    pub request_id: Option<i32>,
}

/// What a signed certificate is used for; it decides the key usages a CSR without them gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// The connection to the CSMS, where the station is the TLS client: `digitalSignature`
    /// and `clientAuth` (1.6, 2.x `ChargingStationCertificate`).
    Csms,
    /// The CSMS connection and the ISO 15118 link, where the station is the TLS server: also
    /// `serverAuth` (a 2.x request without a type).
    Both,
    /// The ISO 15118 side (`V2GCertificate` and other types): exactly what the CSR asks for.
    V2g,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSignRequest {
    csr: String,
    #[serde(default)]
    certificate_type: Option<String>,
    #[serde(default)]
    request_id: Option<i32>,
}

impl SignRequest {
    /// Reads a `SignCertificate` payload of `protocol`. 1.6 has neither a type nor an id.
    pub(crate) fn decode(protocol: Protocol, payload: &Value) -> Option<Self> {
        let raw = RawSignRequest::deserialize(payload).ok()?;
        let v2 = matches!(protocol, Protocol::V201 | Protocol::V21);
        Some(Self {
            csr: raw.csr,
            certificate_type: raw.certificate_type.filter(|_| v2),
            request_id: raw.request_id.filter(|_| protocol == Protocol::V21),
        })
    }

    /// Whether the CSR is for the charging station itself (its Common Name is the station
    /// id), rather than for the V2G side.
    fn names_the_station(&self) -> bool {
        self.certificate_type
            .as_deref()
            .is_none_or(|kind| kind == "ChargingStationCertificate")
    }

    /// What the certificate is used for in `protocol`.
    fn use_for(&self, protocol: Protocol) -> Use {
        match self.certificate_type.as_deref() {
            None if matches!(protocol, Protocol::V201 | Protocol::V21) => Use::Both,
            None | Some("ChargingStationCertificate") => Use::Csms,
            Some(_) => Use::V2g,
        }
    }

    /// The `CertificateSigned` payload of `protocol` for `chain`: 2.x echoes the
    /// `certificateType`, 2.1 also the `requestId`.
    pub(crate) fn certificate_signed(&self, protocol: Protocol, chain: String) -> Value {
        let mut payload = Map::new();
        payload.insert("certificateChain".to_owned(), Value::String(chain));
        if matches!(protocol, Protocol::V201 | Protocol::V21)
            && let Some(kind) = &self.certificate_type
        {
            payload.insert("certificateType".to_owned(), Value::String(kind.clone()));
        }
        if protocol == Protocol::V21
            && let Some(id) = self.request_id
        {
            payload.insert("requestId".to_owned(), Value::from(id));
        }
        Value::Object(payload)
    }
}

/// The Common Name of a PEM CSR.
fn common_name(csr_pem: &str) -> Result<String, String> {
    let unreadable = || "the CSR cannot be read".to_owned();
    let (_, pem) =
        x509_parser::pem::parse_x509_pem(csr_pem.as_bytes()).map_err(|_| unreadable())?;
    let (_, csr) =
        x509_parser::certification_request::X509CertificationRequest::from_der(&pem.contents)
            .map_err(|_| unreadable())?;
    csr.certification_request_info
        .subject
        .iter_common_name()
        .next()
        .and_then(|name| name.as_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| "the CSR has no common name".to_owned())
}

/// Sets `notBefore` and `notAfter` at day granularity (midnight UTC). A valid certificate
/// starts yesterday and lasts at least `valid_days` full days from now; an expired one ended
/// yesterday (24 to 48 hours ago) after `valid_days`.
fn set_validity(params: &mut CertificateParams, options: SignOptions, now: DateTime<Utc>) {
    let days = TimeDelta::days(i64::from(options.valid_days.unwrap_or(DEFAULT_VALID_DAYS)));
    let today = now.date_naive();
    let yesterday = today - TimeDelta::days(1);
    let (start, end) = if options.expired {
        (yesterday - days, yesterday)
    } else {
        (yesterday, today + days + TimeDelta::days(1))
    };
    let (year, month, day) = ymd(start);
    params.not_before = rcgen::date_time_ymd(year, month, day);
    let (year, month, day) = ymd(end);
    params.not_after = rcgen::date_time_ymd(year, month, day);
}

/// A serial number unique within this process: the clock in nanoseconds and a counter,
/// 16 bytes with the top bit clear.
fn next_serial(now: DateTime<Utc>) -> SerialNumber {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = now.timestamp_nanos_opt().unwrap_or_default().unsigned_abs();
    let mut bytes = Vec::with_capacity(16);
    bytes.extend_from_slice(&nanos.to_be_bytes());
    bytes.extend_from_slice(&count.to_be_bytes());
    if let Some(first) = bytes.first_mut() {
        *first = (*first & 0x7f) | 0x01;
    }
    SerialNumber::from(bytes)
}

/// A PEM block with 64-character lines.
fn pem_block(label: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    out
}

/// Year, month and day of `date` for `rcgen::date_time_ymd` (midnight UTC). Months from
/// chrono are 1 to 12 and days valid for the month, as `date_time_ymd` requires.
fn ymd(date: NaiveDate) -> (i32, u8, u8) {
    let month = u8::try_from(date.month()).unwrap_or(1);
    let day = u8::try_from(date.day()).unwrap_or(1);
    (date.year(), month, day)
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::TimeZone;
    use rcgen::{BasicConstraints, CertificateParams, DnType};
    use serde_json::json;
    use x509_parser::certificate::X509Certificate;

    use super::*;

    /// A test CA: its certificate and key as PEM.
    pub(crate) fn ca_pem(name: &str, is_ca: bool) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        if is_ca {
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        }
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    /// A P-256 CSR with this Common Name, optionally asking to be a CA.
    pub(crate) fn csr_pem(common_name: &str, ask_ca: bool) -> String {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params
            .distinguished_name
            .push(DnType::OrganizationName, "Org");
        if ask_ca {
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        }
        params.serialize_request(&key).unwrap().pem().unwrap()
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap()
    }

    fn request(csr: String, kind: Option<&str>) -> SignRequest {
        SignRequest {
            csr,
            certificate_type: kind.map(str::to_owned),
            request_id: None,
        }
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

    #[test]
    fn signs_the_csr_with_its_subject_and_appends_the_ca() {
        let (cert, key) = ca_pem("Test CA", true);
        let ca = SigningCa::from_pem(&cert, &key).unwrap();
        assert_eq!(ca.subject(), "CN=Test CA");
        assert!(!format!("{ca:?}").contains("PRIVATE"));
        let chain = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request(csr_pem("CP-1", true), None),
                SignOptions::default(),
                now(),
            )
            .unwrap();
        let blocks = ders(&chain);
        assert_eq!(blocks.len(), 2);
        let (leaf, root) = (parse(&blocks[0]), parse(&blocks[1]));
        assert_eq!(leaf.subject().to_string(), "CN=CP-1, O=Org");
        assert_eq!(leaf.issuer(), root.subject());
        leaf.verify_signature(Some(root.public_key())).unwrap();
        // A CSR that asks to be a CA still gets a leaf.
        assert!(!leaf.is_ca());
        let validity = leaf.validity();
        assert_eq!(validity.not_before.to_datetime().unix_timestamp(), {
            Utc.with_ymd_and_hms(2026, 6, 14, 0, 0, 0)
                .unwrap()
                .timestamp()
        });
        assert_eq!(validity.not_after.to_datetime().unix_timestamp(), {
            Utc.with_ymd_and_hms(2027, 6, 16, 0, 0, 0)
                .unwrap()
                .timestamp()
        });
        // Signing again gives another serial number.
        let again = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request(csr_pem("CP-1", false), None),
                SignOptions::default(),
                now(),
            )
            .unwrap();
        assert_ne!(parse(&ders(&again)[0]).serial, leaf.serial);
    }

    #[test]
    fn an_expired_certificate_ended_yesterday() {
        let (cert, key) = ca_pem("Test CA", true);
        let ca = SigningCa::from_pem(&cert, &key).unwrap();
        let options = SignOptions {
            valid_days: Some(30),
            expired: true,
        };
        let chain = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request(csr_pem("CP-1", false), None),
                options,
                now(),
            )
            .unwrap();
        let blocks = ders(&chain);
        let validity = parse(&blocks[0]).validity().clone();
        let end = Utc.with_ymd_and_hms(2026, 6, 14, 0, 0, 0).unwrap();
        assert_eq!(
            validity.not_after.to_datetime().unix_timestamp(),
            end.timestamp()
        );
        assert_eq!(
            validity.not_before.to_datetime().unix_timestamp(),
            (end - TimeDelta::days(30)).timestamp()
        );
    }

    #[test]
    fn a_station_certificate_must_name_the_station() {
        let (cert, key) = ca_pem("Test CA", true);
        let ca = SigningCa::from_pem(&cert, &key).unwrap();
        for kind in [None, Some("ChargingStationCertificate")] {
            let error = ca
                .chain_for(
                    "CP-1",
                    Protocol::V201,
                    &request(csr_pem("CP-2", false), kind),
                    SignOptions::default(),
                    now(),
                )
                .unwrap_err();
            assert_eq!(error, r#"the CSR common name "CP-2" is not the station id"#);
        }
        // A V2G certificate names the SECC.
        ca.chain_for(
            "CP-1",
            Protocol::V201,
            &request(csr_pem("SECC-7", false), Some("V2GCertificate")),
            SignOptions::default(),
            now(),
        )
        .unwrap();
        let error = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request("not a csr".to_owned(), Some("V2GCertificate")),
                SignOptions::default(),
                now(),
            )
            .unwrap_err();
        assert!(error.starts_with("the CSR cannot be used"), "{error}");
        let error = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request(csr_pem("CP-1", false), None),
                SignOptions {
                    valid_days: Some(0),
                    expired: false,
                },
                now(),
            )
            .unwrap_err();
        assert!(error.contains("valid_days"), "{error}");
    }

    /// A CSR with this Common Name asking for these key usages.
    fn csr_with_usages(
        common_name: &str,
        key_usages: Vec<KeyUsagePurpose>,
        extended: Vec<ExtendedKeyUsagePurpose>,
    ) -> String {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.key_usages = key_usages;
        params.extended_key_usages = extended;
        params.serialize_request(&key).unwrap().pem().unwrap()
    }

    /// The key usage bits (`None` without the extension) and the extended key usage
    /// (`clientAuth`, `serverAuth`; `None` without the extension) of a leaf.
    fn usages(
        ca: &SigningCa,
        protocol: Protocol,
        csr: String,
        kind: Option<&str>,
    ) -> (Option<u16>, Option<(bool, bool)>) {
        let chain = ca
            .chain_for(
                "CP-1",
                protocol,
                &request(csr, kind),
                SignOptions::default(),
                now(),
            )
            .unwrap();
        let blocks = ders(&chain);
        let leaf = parse(&blocks[0]);
        let key_usage = leaf.key_usage().unwrap().map(|ext| ext.value.flags);
        let extended = leaf
            .extended_key_usage()
            .unwrap()
            .map(|ext| (ext.value.client_auth, ext.value.server_auth));
        (key_usage, extended)
    }

    #[test]
    fn key_usage_defaults_follow_the_certificate_type() {
        const DIGITAL_SIGNATURE: u16 = 1;
        const KEY_AGREEMENT: u16 = 1 << 4;
        let (cert, key) = ca_pem("Test CA", true);
        let ca = SigningCa::from_pem(&cert, &key).unwrap();
        let bare = |name: &str| csr_with_usages(name, Vec::new(), Vec::new());
        // A charging station certificate is a TLS client towards the CSMS.
        for (protocol, kind) in [
            (Protocol::V16, None),
            (Protocol::V201, Some("ChargingStationCertificate")),
            (Protocol::V21, Some("ChargingStationCertificate")),
        ] {
            assert_eq!(
                usages(&ca, protocol, bare("CP-1"), kind),
                (Some(DIGITAL_SIGNATURE), Some((true, false))),
                "{protocol:?} {kind:?}"
            );
        }
        // Without a type a 2.x certificate also serves the ISO 15118 link, where the
        // station is the TLS server.
        for protocol in [Protocol::V201, Protocol::V21] {
            assert_eq!(
                usages(&ca, protocol, bare("CP-1"), None),
                (Some(DIGITAL_SIGNATURE), Some((true, true))),
                "{protocol:?}"
            );
        }
        // A V2G certificate gets exactly what its CSR asks for.
        for kind in ["V2GCertificate", "V2G20Certificate"] {
            assert_eq!(
                usages(&ca, Protocol::V21, bare("SECC-7"), Some(kind)),
                (None, None),
                "{kind}"
            );
        }
        let secc = csr_with_usages(
            "SECC-7",
            vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::KeyAgreement,
            ],
            Vec::new(),
        );
        assert_eq!(
            usages(&ca, Protocol::V201, secc, Some("V2GCertificate")),
            (Some(DIGITAL_SIGNATURE | KEY_AGREEMENT), None)
        );
        // Each default applies only to the extension the CSR leaves out.
        let asks_key_usage = csr_with_usages(
            "CP-1",
            vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::KeyAgreement,
            ],
            Vec::new(),
        );
        assert_eq!(
            usages(&ca, Protocol::V16, asks_key_usage, None),
            (Some(DIGITAL_SIGNATURE | KEY_AGREEMENT), Some((true, false)))
        );
        let asks_server = csr_with_usages(
            "CP-1",
            Vec::new(),
            vec![ExtendedKeyUsagePurpose::ServerAuth],
        );
        assert_eq!(
            usages(&ca, Protocol::V16, asks_server, None),
            (Some(DIGITAL_SIGNATURE), Some((false, true)))
        );
    }

    #[test]
    fn a_key_that_is_not_pkcs8_names_the_conversion() {
        let (cert, _) = ca_pem("Test CA", true);
        for label in ["EC PRIVATE KEY", "RSA PRIVATE KEY"] {
            let key = pem_block(label, &[0x30, 0x03, 0x02, 0x01, 0x01]);
            let error = SigningCa::from_pem(&cert, &key).unwrap_err().to_string();
            assert!(error.contains("PKCS#8"), "{error}");
            assert!(error.contains("openssl pkcs8 -topk8 -nocrypt"), "{error}");
        }
    }

    #[test]
    fn the_ca_must_be_a_ca_and_match_its_key() {
        let (cert, key) = ca_pem("Leaf", false);
        let error = SigningCa::from_pem(&cert, &key).unwrap_err().to_string();
        assert!(error.contains("not a CA"), "{error}");
        let (cert, _) = ca_pem("A", true);
        let (_, other_key) = ca_pem("B", true);
        let error = SigningCa::from_pem(&cert, &other_key)
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not belong"), "{error}");
        let error = SigningCa::from_pem("", &other_key).unwrap_err().to_string();
        assert!(error.contains("no CERTIFICATE block"), "{error}");
        let error = SigningCa::from_pem(&cert, "junk").unwrap_err().to_string();
        assert!(error.contains("the key"), "{error}");
        assert!(!error.contains("junk"));
    }

    #[test]
    fn further_certificates_of_the_ca_file_follow_in_the_chain() {
        let (cert, key) = ca_pem("Sub CA", true);
        let (root, _) = ca_pem("Root CA", true);
        let ca = SigningCa::from_pem(&format!("{cert}\n{root}"), &key).unwrap();
        let chain = ca
            .chain_for(
                "CP-1",
                Protocol::V16,
                &request(csr_pem("CP-1", false), None),
                SignOptions::default(),
                now(),
            )
            .unwrap();
        let blocks = ders(&chain);
        assert_eq!(blocks.len(), 3);
        assert_eq!(parse(&blocks[2]).subject().to_string(), "CN=Root CA");
    }

    #[test]
    fn payloads_follow_the_protocol() {
        let payload = json!({"csr": "C", "certificateType": "V2GCertificate", "requestId": 9});
        let v16 = SignRequest::decode(Protocol::V16, &json!({"csr": "C"})).unwrap();
        assert_eq!(
            v16.certificate_signed(Protocol::V16, "X".into()),
            json!({"certificateChain": "X"})
        );
        let older = SignRequest::decode(Protocol::V201, &payload).unwrap();
        assert_eq!(older.request_id, None);
        assert_eq!(
            older.certificate_signed(Protocol::V201, "X".into()),
            json!({"certificateChain": "X", "certificateType": "V2GCertificate"})
        );
        let newer = SignRequest::decode(Protocol::V21, &payload).unwrap();
        assert_eq!(
            newer.certificate_signed(Protocol::V21, "X".into()),
            json!({"certificateChain": "X", "certificateType": "V2GCertificate", "requestId": 9})
        );
        assert!(SignRequest::decode(Protocol::V21, &json!({"csr": 1})).is_none());
    }
}
