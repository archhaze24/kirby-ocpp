//! Certificate parsing for the 2.x certificate store (native targets only; the browser build
//! uses the stubs in the parent module).
//!
//! A signed chain may end with its self-signed root. Such trailing roots are not part of the
//! chain for listing, deleting, OCSP and the sub-CA limit (a root is installed, listed and
//! deleted as a root; M03.FR.05 puts only sub-CA certificates under the leaf), but they still
//! serve as the issuer of the certificate before them.

use chrono::{DateTime, Utc};

use crate::ocpp::messages::{CertificateHashData, HashAlgorithm};
use crate::pki::x509::{
    CertificateSummary, ParsedCert, hash_data, ocsp_responder_url, parse_pem_chain, same_hash,
};

/// The certificates of `chain` and how many of them are the chain proper (the leaf and its
/// sub-CA certificates, without the self-signed certificates at the end; the leaf always
/// counts).
fn parse_chain(chain: &str) -> Option<(Vec<ParsedCert>, usize)> {
    let certs = parse_pem_chain(chain).ok()?;
    let mut proper = certs.len();
    while proper > 1
        && certs
            .get(proper - 1)
            .is_some_and(ParsedCert::is_self_signed)
    {
        proper -= 1;
    }
    Some((certs, proper))
}

/// Whether the first certificate of `chain` carries the public key of `key`.
pub(in crate::station2) fn leaf_matches_key(chain: &str, key: &str) -> bool {
    parse_pem_chain(chain)
        .ok()
        .and_then(|certs| certs.into_iter().next())
        .is_some_and(|leaf| leaf.matches_key(key))
}

/// Whether the last certificate of `chain` is one of `roots` or is signed by one of them.
pub(in crate::station2) fn top_anchored(chain: &str, roots: &[String]) -> bool {
    let Some(top) = parse_pem_chain(chain)
        .ok()
        .and_then(|c| c.into_iter().last())
    else {
        return false;
    };
    roots
        .iter()
        .filter_map(|pem| parse_pem_chain(pem).ok())
        .flatten()
        .any(|root| root.der == top.der || top.signed_by(&root))
}

/// `CertificateHashData` (SHA-256) of every certificate of the chain proper, leaf first: each
/// with the next certificate as its issuer, the last one of the text as self-issued.
pub(in crate::station2) fn chain_hashes(chain: &str) -> Vec<CertificateHashData> {
    let Some((certs, proper)) = parse_chain(chain) else {
        return Vec::new();
    };
    certs
        .iter()
        .enumerate()
        .take(proper)
        .map(|(index, cert)| hash_data(cert, certs.get(index + 1), HashAlgorithm::Sha256))
        .collect()
}

/// The index of the certificate of the chain proper that `wanted` names, with its algorithm:
/// with the next certificate as the issuer, or as self-issued.
pub(in crate::station2) fn chain_position(
    chain: &str,
    wanted: &CertificateHashData,
) -> Option<usize> {
    let (certs, proper) = parse_chain(chain)?;
    certs
        .iter()
        .enumerate()
        .take(proper)
        .position(|(index, cert)| {
            same_hash(
                &hash_data(cert, certs.get(index + 1), wanted.hash_algorithm),
                wanted,
            ) || same_hash(&hash_data(cert, None, wanted.hash_algorithm), wanted)
        })
}

/// Summaries of the chain proper: the leaf as `leaf_kind`, the others as `ca_kind`.
pub(in crate::station2) fn chain_summaries(
    chain: &str,
    leaf_kind: &str,
    ca_kind: &str,
) -> Vec<CertificateSummary> {
    let Some((certs, proper)) = parse_chain(chain) else {
        return Vec::new();
    };
    certs
        .iter()
        .enumerate()
        .take(proper)
        .map(|(index, cert)| {
            let kind = if index == 0 { leaf_kind } else { ca_kind };
            let hash = hash_data(cert, certs.get(index + 1), HashAlgorithm::Sha256);
            CertificateSummary {
                kind: kind.to_owned(),
                subject: cert.subject.clone(),
                serial_number: cert.serial.clone(),
                not_after: cert.not_after_utc(),
                hash,
            }
        })
        .collect()
}

/// The end of the validity of the first certificate of `chain`.
pub(in crate::station2) fn leaf_not_after(chain: &str) -> Option<DateTime<Utc>> {
    parse_pem_chain(chain)
        .ok()
        .and_then(|certs| certs.into_iter().next())
        .map(|leaf| leaf.not_after_utc())
}

/// For every certificate of the chain proper with an OCSP responder URL: its hash data (the
/// next certificate as the issuer, the last one of the text as self-issued) and the URL.
pub(in crate::station2) fn ocsp_targets(chain: &str) -> Vec<(CertificateHashData, Option<String>)> {
    let Some((certs, proper)) = parse_chain(chain) else {
        return Vec::new();
    };
    certs
        .iter()
        .enumerate()
        .take(proper)
        .map(|(index, cert): (usize, &ParsedCert)| {
            (
                hash_data(cert, certs.get(index + 1), HashAlgorithm::Sha256),
                ocsp_responder_url(cert),
            )
        })
        .collect()
}
