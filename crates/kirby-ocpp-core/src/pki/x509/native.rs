use chrono::{DateTime, Utc};
use rcgen::string::PrintableString;
use rcgen::{CertificateParams, DistinguishedName, DnType, DnValue, KeyPair, PublicKeyData};
use ring::digest;
use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::oid_registry::OID_PKIX_ACCESS_DESCRIPTOR_OCSP;
use x509_parser::prelude::{FromDer, X509Certificate};

use super::{CertificateSummary, ChainRejected, CsrSubject, MAX_CHAIN_CERTS};
use crate::ocpp::messages::{CertificateHashData, HashAlgorithm};

/// A parsed certificate (owned copies of what we need).
#[derive(Debug, Clone)]
pub struct ParsedCert {
    pub der: Vec<u8>,
    pub subject: String,
    pub serial: String,
    pub not_before: i64,
    pub not_after: i64,
    pub(crate) subject_raw: Vec<u8>,
    pub(crate) issuer_raw: Vec<u8>,
    pub(crate) key_bits: Vec<u8>,
    pub(crate) spki_der: Vec<u8>,
    pub(crate) self_signed: bool,
}

fn digest_algorithm(algorithm: HashAlgorithm) -> &'static digest::Algorithm {
    match algorithm {
        HashAlgorithm::Sha256 => &digest::SHA256,
        HashAlgorithm::Sha384 => &digest::SHA384,
        HashAlgorithm::Sha512 => &digest::SHA512,
    }
}

impl ParsedCert {
    /// Parses one DER certificate.
    pub fn from_der(der: &[u8]) -> Result<Self, String> {
        let (rest, cert) = X509Certificate::from_der(der).map_err(|e| e.to_string())?;
        if !rest.is_empty() {
            return Err("trailing data after the certificate".to_owned());
        }
        let validity = cert.validity();
        Ok(Self {
            der: der.to_vec(),
            subject: cert.subject().to_string(),
            serial: serial_hex(cert.tbs_certificate.raw_serial()),
            not_before: validity.not_before.timestamp(),
            not_after: validity.not_after.timestamp(),
            subject_raw: cert.subject().as_raw().to_vec(),
            issuer_raw: cert.issuer().as_raw().to_vec(),
            key_bits: cert.public_key().subject_public_key.data.to_vec(),
            spki_der: cert.public_key().raw.to_vec(),
            // Subject equal to issuer is not enough: the signature must verify with its own key.
            self_signed: cert.subject().as_raw() == cert.issuer().as_raw()
                && cert.verify_signature(None).is_ok(),
        })
    }

    /// Not expired and already valid at `now`.
    pub fn valid_at(&self, now: DateTime<Utc>) -> bool {
        let t = now.timestamp();
        self.not_before <= t && t <= self.not_after
    }

    pub fn not_after_utc(&self) -> DateTime<Utc> {
        DateTime::from_timestamp(self.not_after, 0).unwrap_or(DateTime::UNIX_EPOCH)
    }

    /// Whether the certificate is self-signed (same subject and issuer, and its own key
    /// verifies the signature).
    pub fn is_self_signed(&self) -> bool {
        self.self_signed
    }

    /// The DER `SubjectPublicKeyInfo`.
    pub fn spki_der(&self) -> &[u8] {
        &self.spki_der
    }

    /// Whether the certificate carries the public key of the private key `key_pem`.
    pub fn matches_key(&self, key_pem: &str) -> bool {
        KeyPair::from_pem(key_pem).is_ok_and(|key| key.subject_public_key_info() == self.spki_der)
    }

    /// Whether this certificate names `issuer`'s subject as its issuer (the signature is not
    /// verified; see [`Self::signed_by`]).
    pub fn issued_by_name(&self, issuer: &Self) -> bool {
        self.issuer_raw == issuer.subject_raw
    }

    /// `CertificateHashData` of the certificate as self-issued: its own subject name and key
    /// (exact for a self-signed certificate; see [`hash_data`] with the issuer otherwise).
    pub fn hash_data(&self, algorithm: HashAlgorithm) -> CertificateHashData {
        hash_data(self, None, algorithm)
    }

    pub fn summary(&self, kind: &str) -> CertificateSummary {
        self.summary_with(kind, self.hash_data(HashAlgorithm::Sha256))
    }

    pub(crate) fn summary_with(&self, kind: &str, hash: CertificateHashData) -> CertificateSummary {
        CertificateSummary {
            kind: kind.to_owned(),
            subject: self.subject.clone(),
            serial_number: self.serial.clone(),
            not_after: self.not_after_utc(),
            hash,
        }
    }

    /// Hash data of an installed root: the certificate counts as its own issuer even when it
    /// is cross-signed (same as [`Self::hash_data`]).
    pub fn root_hash_data(&self, algorithm: HashAlgorithm) -> CertificateHashData {
        hash_data(self, None, algorithm)
    }

    /// Whether `issuer`'s key made this certificate's signature.
    pub fn signed_by(&self, issuer: &Self) -> bool {
        let Ok((_, cert)) = X509Certificate::from_der(&self.der) else {
            return false;
        };
        let Ok((_, key)) = X509Certificate::from_der(&issuer.der) else {
            return false;
        };
        cert.verify_signature(Some(key.public_key())).is_ok()
    }
}

/// `CertificateHashData` of `cert` by the OCSP `CertID` rule: the hash of `cert`'s issuer name,
/// the hash of the issuer's public key and `cert`'s serial number. `issuer` is the certificate
/// that issued `cert` (the next one of its chain); the issuer is not checked against `cert`.
/// Without it `cert` counts as self-issued: the hash of its own subject name and of its own key
/// (exact for a self-signed certificate, and the convention of [`ParsedCert::root_hash_data`]
/// for one whose issuer is unknown).
pub fn hash_data(
    cert: &ParsedCert,
    issuer: Option<&ParsedCert>,
    algorithm: HashAlgorithm,
) -> CertificateHashData {
    let alg = digest_algorithm(algorithm);
    let (issuer_name, issuer_key) = match issuer {
        Some(issuer) => (&cert.issuer_raw, &issuer.key_bits),
        None => (&cert.subject_raw, &cert.key_bits),
    };
    CertificateHashData {
        hash_algorithm: algorithm,
        issuer_name_hash: hex(digest::digest(alg, issuer_name).as_ref()),
        issuer_key_hash: hex(digest::digest(alg, issuer_key).as_ref()),
        serial_number: cert.serial.clone(),
    }
}

/// The OCSP responder URL of `cert` (the first `id-ad-ocsp` URI of its Authority Information
/// Access extension), or `None`. The text comes from the certificate: sanitize it before
/// printing and check its length against the message limit.
pub fn ocsp_responder_url(cert: &ParsedCert) -> Option<String> {
    let (_, x509) = X509Certificate::from_der(&cert.der).ok()?;
    x509.extensions()
        .iter()
        .find_map(|extension| match extension.parsed_extension() {
            ParsedExtension::AuthorityInfoAccess(access) => {
                access.accessdescs.iter().find_map(|description| {
                    match (&description.access_method, &description.access_location) {
                        (method, GeneralName::URI(uri))
                            if *method == OID_PKIX_ACCESS_DESCRIPTOR_OCSP =>
                        {
                            Some((*uri).to_owned())
                        }
                        _ => None,
                    }
                })
            }
            _ => None,
        })
}

/// Parses the certificates of a PEM text (all `CERTIFICATE` blocks).
pub fn parse_pem_chain(pem: &str) -> Result<Vec<ParsedCert>, String> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    let mut out = Vec::new();
    for item in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        let der = item.map_err(|e| format!("invalid PEM: {e}"))?;
        if out.len() >= MAX_CHAIN_CERTS {
            return Err(format!("more than {MAX_CHAIN_CERTS} certificates"));
        }
        out.push(ParsedCert::from_der(der.as_ref())?);
    }
    if out.is_empty() {
        return Err("no PEM certificate found".to_owned());
    }
    Ok(out)
}

/// A serial number as lowercase hex without leading zeros.
pub fn serial_hex(raw: &[u8]) -> String {
    let trimmed: &[u8] = {
        let start = raw.iter().position(|b| *b != 0).unwrap_or(raw.len());
        raw.get(start..).unwrap_or_default()
    };
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        let text = hex(trimmed);
        text.trim_start_matches('0').to_owned()
    }
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Whether two hash data name the same certificate (hex case and leading zeros of the serial
/// number do not matter).
pub fn same_hash(a: &CertificateHashData, b: &CertificateHashData) -> bool {
    a.hash_algorithm == b.hash_algorithm
        && a.issuer_name_hash.eq_ignore_ascii_case(&b.issuer_name_hash)
        && a.issuer_key_hash.eq_ignore_ascii_case(&b.issuer_key_hash)
        && a.serial_number
            .trim_start_matches('0')
            .eq_ignore_ascii_case(b.serial_number.trim_start_matches('0'))
}

/// A fresh P-256 key pair and a PKCS#10 request for `subject`: `(csr_pem, key_pem)`. The
/// country, when given, must be two ASCII letters.
pub fn generate_csr(subject: &CsrSubject<'_>) -> Result<(String, String), String> {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, subject.common_name);
    dn.push(DnType::OrganizationName, subject.organization);
    if let Some(country) = subject.country {
        if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err("the country name is not a two-letter code".to_owned());
        }
        let value =
            PrintableString::try_from(country.to_ascii_uppercase()).map_err(|e| e.to_string())?;
        dn.push(DnType::CountryName, DnValue::PrintableString(value));
    }
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    params.distinguished_name = dn;
    let csr = params.serialize_request(&key).map_err(|e| e.to_string())?;
    Ok((csr.pem().map_err(|e| e.to_string())?, key.serialize_pem()))
}

/// Checks a `CertificateSigned` chain against the pending private key: it must parse, be within
/// `max_size`, have a valid leaf, the leaf's public key must be the pending key's, and every
/// certificate must be signed by the next one of the chain (no trust anchor or name checks).
/// Returns the parsed chain, leaf first.
pub fn validate_signed_chain(
    chain_pem: &str,
    key_pem: &str,
    now: DateTime<Utc>,
    max_size: usize,
) -> Result<Vec<ParsedCert>, ChainRejected> {
    let reject = |why: &str| Err(ChainRejected(why.to_owned()));
    if chain_pem.len() > max_size {
        return reject("chain is larger than CertificateSignedMaxChainSize");
    }
    let chain = parse_pem_chain(chain_pem).map_err(ChainRejected)?;
    let Some(leaf) = chain.first() else {
        return reject("empty chain");
    };
    if !chain.iter().all(|c| c.valid_at(now)) {
        return reject("a certificate is expired or not yet valid");
    }
    let key = KeyPair::from_pem(key_pem).map_err(|e| ChainRejected(format!("pending key: {e}")))?;
    if key.subject_public_key_info() != leaf.spki_der {
        return reject("the leaf certificate does not match the requested key");
    }
    if !chain.windows(2).all(|pair| pair[0].signed_by(&pair[1])) {
        return reject("a certificate of the chain is not signed by the next one");
    }
    Ok(chain)
}
