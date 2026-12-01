//! X.509 helpers: PEM chains, `CertificateHashData`, the OCSP responder URL, key and CSR
//! generation, and the check of a `CertificateSigned` chain.
//!
//! * `CertificateHashData` follows the OCSP `CertID` rules: the hash of the DER encoding of the
//!   issuer name, the hash of the issuer's public key (the contents of the `subjectPublicKey`
//!   BIT STRING) and the serial number (lowercase hex, no leading zeros). Without the issuer
//!   certificate the certificate's own key stands in (exact for self-signed certificates).
//! * The internal hash type is the OCPP 1.6 [`CertificateHashData`]; the 2.x types convert
//!   field by field.
//! * Parsing and key generation need native targets; on `wasm32` the functions refuse.

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{
    ParsedCert, generate_csr, hash_data, hex, ocsp_responder_url, parse_pem_chain, same_hash,
    serial_hex, validate_signed_chain,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ocpp::messages::CertificateHashData;

/// Longest certificate chain that is looked at.
pub const MAX_CHAIN_CERTS: usize = 8;

/// A certificate as shown to UIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateSummary {
    /// What the certificate is used for, such as `CentralSystemRootCertificate` or
    /// `ChargePointCertificate`.
    pub kind: String,
    pub subject: String,
    pub serial_number: String,
    pub not_after: DateTime<Utc>,
    /// SHA-256 hash data.
    pub hash: CertificateHashData,
}

/// Why a `CertificateSigned` chain was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainRejected(pub String);

/// The subject of a certificate signing request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsrSubject<'a> {
    /// `CN`.
    pub common_name: &'a str,
    /// `O`.
    pub organization: &'a str,
    /// `C`, a two-letter country code (ISO 3166-1 alpha-2), when the request needs one.
    pub country: Option<&'a str>,
}

/// A parsed certificate. The browser build cannot parse certificates, so no value of this
/// type exists there.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone)]
pub struct ParsedCert {
    _unavailable: (),
}

/// Key generation is unsupported on this target.
#[cfg(target_arch = "wasm32")]
pub fn generate_csr(_subject: &CsrSubject<'_>) -> Result<(String, String), String> {
    Err(crate::UNSUPPORTED_IN_BROWSER.to_owned())
}

/// Chain validation is unsupported on this target.
#[cfg(target_arch = "wasm32")]
pub fn validate_signed_chain(
    _chain_pem: &str,
    _key_pem: &str,
    _now: DateTime<Utc>,
    _max_size: usize,
) -> Result<Vec<ParsedCert>, ChainRejected> {
    Err(ChainRejected(crate::UNSUPPORTED_IN_BROWSER.to_owned()))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rcgen::{
        BasicConstraints, CertificateParams, CustomExtension, DistinguishedName, DnType, IsCa,
        KeyPair,
    };
    use ring::digest;
    use x509_parser::prelude::{FromDer, X509Certificate};

    use super::*;
    use crate::ocpp::messages::HashAlgorithm;

    fn ca_params(name: &str) -> CertificateParams {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, name);
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(30);
        params
    }

    /// A self-signed CA: its certificate and the issuer to sign others with.
    fn ca(name: &str) -> (rcgen::Certificate, rcgen::Issuer<'static, KeyPair>) {
        let key = KeyPair::generate().unwrap();
        let params = ca_params(name);
        let cert = params.self_signed(&key).unwrap();
        (cert, rcgen::Issuer::new(params, key))
    }

    fn sign_csr(csr_pem: &str, issuer: &rcgen::Issuer<'_, KeyPair>) -> rcgen::Certificate {
        rcgen::CertificateSigningRequestParams::from_pem(csr_pem)
            .unwrap()
            .signed_by(issuer)
            .unwrap()
    }

    fn csr(cn: &str) -> (String, String) {
        generate_csr(&CsrSubject {
            common_name: cn,
            organization: "Org",
            country: None,
        })
        .unwrap()
    }

    #[test]
    fn signed_chain_must_match_the_pending_key() {
        let (csr_pem, key_pem) = csr("CP-1");
        let (ca_cert, issuer) = ca("CA");
        let leaf = sign_csr(&csr_pem, &issuer);
        let chain = format!("{}\n{}", leaf.pem(), ca_cert.pem());
        let now = Utc::now();
        let parsed = validate_signed_chain(&chain, &key_pem, now, 10_000).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].der, leaf.der().to_vec());
        assert!(parsed[0].matches_key(&key_pem));
        let (_, other_key) = csr("CP-1");
        assert!(!parsed[0].matches_key(&other_key));
        assert!(validate_signed_chain(&chain, &other_key, now, 10_000).is_err());
        assert!(validate_signed_chain(&chain, &key_pem, now, 10).is_err());
        assert!(validate_signed_chain("junk", &key_pem, now, 10_000).is_err());
        // The next certificate did not sign the leaf.
        let (other_ca, _) = ca("Other CA");
        let broken = format!("{}\n{}", leaf.pem(), other_ca.pem());
        assert!(validate_signed_chain(&broken, &key_pem, now, 10_000).is_err());
        // A single-certificate chain has no link to check.
        assert_eq!(
            validate_signed_chain(leaf.pem().as_str(), &key_pem, now, 10_000)
                .unwrap()
                .len(),
            1
        );
        // Expired chains are refused.
        let later = now + chrono::TimeDelta::days(400);
        assert!(validate_signed_chain(&chain, &key_pem, later, 10_000).is_err());
    }

    #[test]
    fn hash_data_follows_the_ocsp_cert_id_rule() {
        let (ca_cert, issuer) = ca("Issuing CA");
        let (csr_pem, _) = csr("CP-1");
        let leaf_cert = sign_csr(&csr_pem, &issuer);
        let chain = parse_pem_chain(&format!("{}\n{}", leaf_cert.pem(), ca_cert.pem())).unwrap();
        let (leaf, ca) = (&chain[0], &chain[1]);

        // Independent computation: hash of the leaf's issuer name (= the CA subject) and of the
        // CA's subjectPublicKey bits, the leaf serial in lowercase hex.
        let (_, leaf_x509) = X509Certificate::from_der(leaf_cert.der()).unwrap();
        let (_, ca_x509) = X509Certificate::from_der(ca_cert.der()).unwrap();
        for (algorithm, alg) in [
            (HashAlgorithm::Sha256, &digest::SHA256),
            (HashAlgorithm::Sha384, &digest::SHA384),
            (HashAlgorithm::Sha512, &digest::SHA512),
        ] {
            let data = hash_data(leaf, Some(ca), algorithm);
            assert_eq!(data.hash_algorithm, algorithm);
            assert_eq!(
                data.issuer_name_hash,
                hex(digest::digest(alg, leaf_x509.issuer().as_raw()).as_ref())
            );
            assert_eq!(
                data.issuer_name_hash,
                hex(digest::digest(alg, ca_x509.subject().as_raw()).as_ref())
            );
            assert_eq!(
                data.issuer_key_hash,
                hex(digest::digest(alg, &ca_x509.public_key().subject_public_key.data).as_ref())
            );
            assert_eq!(data.serial_number, serial_hex(leaf_x509.raw_serial()));
            assert_eq!(data.issuer_key_hash.len(), alg.output_len() * 2);
        }

        // Without the issuer the certificate counts as self-issued: its own subject name and
        // its own key, the same convention as an installed root's hash data ...
        let fallback = hash_data(leaf, None, HashAlgorithm::Sha256);
        assert_eq!(
            fallback.issuer_name_hash,
            hex(digest::digest(&digest::SHA256, leaf_x509.subject().as_raw()).as_ref())
        );
        assert_eq!(
            fallback.issuer_key_hash,
            hex(digest::digest(
                &digest::SHA256,
                &leaf_x509.public_key().subject_public_key.data
            )
            .as_ref())
        );
        assert_eq!(fallback.serial_number, serial_hex(leaf_x509.raw_serial()));
        assert_eq!(fallback, leaf.root_hash_data(HashAlgorithm::Sha256));
        assert_eq!(fallback, leaf.hash_data(HashAlgorithm::Sha256));
        let with_issuer = hash_data(leaf, Some(ca), HashAlgorithm::Sha256);
        assert_ne!(fallback.issuer_name_hash, with_issuer.issuer_name_hash);
        assert_ne!(fallback.issuer_key_hash, with_issuer.issuer_key_hash);
        // ... which is exact for a self-signed certificate.
        assert_eq!(
            hash_data(ca, None, HashAlgorithm::Sha256),
            hash_data(ca, Some(ca), HashAlgorithm::Sha256)
        );
        assert_eq!(
            ca.hash_data(HashAlgorithm::Sha256),
            hash_data(ca, None, HashAlgorithm::Sha256)
        );
        assert!(ca.is_self_signed() && !leaf.is_self_signed());
        assert!(leaf.issued_by_name(ca) && leaf.signed_by(ca));
    }

    /// DER of an Authority Information Access extension value with the given
    /// `(access method OID suffix under id-ad, URI)` entries (short URIs only).
    fn aia(entries: &[(u8, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (method, uri) in entries {
            let mut description = vec![0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30];
            description.push(*method);
            description.push(0x86);
            description.push(u8::try_from(uri.len()).unwrap());
            description.extend_from_slice(uri.as_bytes());
            body.push(0x30);
            body.push(u8::try_from(description.len()).unwrap());
            body.extend(description);
        }
        let mut out = vec![0x30, u8::try_from(body.len()).unwrap()];
        out.extend(body);
        out
    }

    fn with_extension(extension: Option<Vec<u8>>) -> ParsedCert {
        let key = KeyPair::generate().unwrap();
        let mut params = ca_params("Sub CA");
        if let Some(content) = extension {
            params.custom_extensions = vec![CustomExtension::from_oid_content(
                &[1, 3, 6, 1, 5, 5, 7, 1, 1],
                content,
            )];
        }
        let cert = params.self_signed(&key).unwrap();
        parse_pem_chain(&cert.pem()).unwrap().remove(0)
    }

    #[test]
    fn the_ocsp_responder_url_comes_from_the_aia_extension() {
        // caIssuers first, then OCSP: the OCSP entry is the one returned.
        let cert = with_extension(Some(aia(&[
            (2, "http://ca.example/issuer.crt"),
            (1, "http://ocsp.example/"),
        ])));
        assert_eq!(
            ocsp_responder_url(&cert).as_deref(),
            Some("http://ocsp.example/")
        );
        let only_ca_issuers = with_extension(Some(aia(&[(2, "http://ca.example/issuer.crt")])));
        assert_eq!(ocsp_responder_url(&only_ca_issuers), None);
        assert_eq!(ocsp_responder_url(&with_extension(None)), None);
    }

    #[test]
    fn csr_subject_carries_the_optional_country() {
        let read = |csr_pem: &str| {
            rcgen::CertificateSigningRequestParams::from_pem(csr_pem)
                .unwrap()
                .params
                .distinguished_name
        };
        let (csr_pem, key_pem) = generate_csr(&CsrSubject {
            common_name: "SECC-1",
            organization: "kirby-ocpp",
            country: Some("nl"),
        })
        .unwrap();
        let dn = read(&csr_pem);
        assert!(matches!(
            dn.get(&DnType::CountryName),
            Some(rcgen::DnValue::PrintableString(c)) if c.as_str() == "NL"
        ));
        assert!(dn.get(&DnType::CommonName).is_some());
        assert!(dn.get(&DnType::OrganizationName).is_some());
        assert!(key_pem.contains("PRIVATE KEY"));
        // Without a country the subject has none.
        let (plain, _) = csr("CP-1");
        assert!(read(&plain).get(&DnType::CountryName).is_none());
        for bad in ["", "N", "NLD", "N1", "é"] {
            assert!(
                generate_csr(&CsrSubject {
                    common_name: "x",
                    organization: "y",
                    country: Some(bad),
                })
                .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn same_hash_ignores_case_and_leading_zeros() {
        let (ca_cert, _) = ca("R");
        let cert = parse_pem_chain(&ca_cert.pem()).unwrap().remove(0);
        let a = cert.hash_data(HashAlgorithm::Sha256);
        let mut b = a.clone();
        b.issuer_key_hash = b.issuer_key_hash.to_uppercase();
        b.serial_number = format!("00{}", b.serial_number.to_uppercase());
        assert!(same_hash(&a, &b));
        b.hash_algorithm = HashAlgorithm::Sha384;
        assert!(!same_hash(&a, &b));
        assert_eq!(serial_hex(&[0, 0]), "0");
        assert_eq!(serial_hex(&[0, 0x0a, 0xbc]), "abc");
    }

    #[test]
    fn long_chains_and_garbage_are_refused() {
        let (ca_cert, _) = ca("R");
        let nine = std::iter::repeat_n(ca_cert.pem(), MAX_CHAIN_CERTS + 1)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(parse_pem_chain(&nine).is_err());
        assert!(parse_pem_chain("").is_err());
        assert!(
            parse_pem_chain("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n")
                .is_err()
        );
    }
}
