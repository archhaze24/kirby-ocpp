//! Conformance checks for a received certificate signing request.

use x509_parser::certification_request::X509CertificationRequest;
use x509_parser::pem::parse_x509_pem;
use x509_parser::prelude::FromDer as _;
use x509_parser::public_key::PublicKey;

// The PEM decoder skips leading text and accepts any closing label.
// Check both complete lines before decoding the first block.
fn first_block<'a>(text: &'a str, begin: &str, end: &str) -> Option<(&'a [u8], Vec<u8>)> {
    let mut lines = text.lines();
    if lines.next()? != begin || lines.find(|line| line.starts_with("-----"))? != end {
        return None;
    }
    let (rest, block) = parse_x509_pem(text.as_bytes()).ok()?;
    Some((rest, block.contents))
}

/// A validated station CSR. Keeps only its public key for matching the issued certificate.
#[derive(Debug)]
pub struct CheckedCsr {
    spki: Vec<u8>,
}

impl CheckedCsr {
    /// Check the signature, key type and length of one PEM request, and optionally its
    /// Common Name. V2G certificates require an EC key of at least 256 bits.
    ///
    /// # Errors
    /// A fixed diagnostic, without the CSR, for an invalid or unsupported request.
    pub fn from_pem(pem: &str, v2g: bool, common_name: Option<&str>) -> Result<Self, &'static str> {
        let bad_pem = "expected one PEM certificate request";
        if pem.len() > super::MAX_CSR_LEN {
            return Err(bad_pem);
        }
        let (rest, der) = first_block(
            pem.trim_matches(['\r', '\n']),
            "-----BEGIN CERTIFICATE REQUEST-----",
            "-----END CERTIFICATE REQUEST-----",
        )
        .ok_or(bad_pem)?;
        if !rest.is_empty() {
            return Err(bad_pem);
        }
        let (rest, request) =
            X509CertificationRequest::from_der(&der).map_err(|_| "invalid CSR data")?;
        if !rest.is_empty() || request.certification_request_info.version.0 != 0 {
            return Err("invalid CSR data or version");
        }
        let info = &request.certification_request_info;
        let key = info
            .subject_pki
            .parsed()
            .map_err(|_| "unreadable CSR public key")?;
        match &key {
            PublicKey::EC(_) if key.key_size() >= if v2g { 256 } else { 224 } => {}
            _ if v2g => return Err("expected a V2G CSR with an EC key of at least 256 bits"),
            PublicKey::RSA(_) if key.key_size() >= 2048 => {}
            _ => {
                return Err(
                    "expected a CSR with a supported EC key of at least 224 bits or RSA key of at least 2048 bits",
                );
            }
        }
        request
            .verify_signature()
            .map_err(|_| "invalid or unsupported CSR signature")?;
        if let Some(expected) = common_name {
            let mut names = info.subject.iter_common_name();
            if names.next().and_then(|n| n.as_str().ok()) != Some(expected)
                || names.next().is_some()
            {
                return Err("CSR Common Name must appear exactly once and match the expected name");
            }
        }
        Ok(Self {
            spki: info.subject_pki.raw.to_vec(),
        })
    }

    /// Whether the first certificate of this PEM chain carries the requested public key.
    /// This does not establish trust in the issuer.
    #[must_use]
    pub fn matches_leaf(&self, chain: &str) -> bool {
        let Some((_, der)) = first_block(
            chain.trim_start_matches(['\r', '\n']),
            "-----BEGIN CERTIFICATE-----",
            "-----END CERTIFICATE-----",
        ) else {
            return false;
        };
        x509_parser::parse_x509_certificate(&der)
            .is_ok_and(|(rest, cert)| rest.is_empty() && cert.public_key().raw == self.spki)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing::pem_block;
    use crate::signing::tests::csr_pem;

    #[test]
    fn one_signed_request_with_the_expected_name() {
        let pem = csr_pem("CP-1", false);
        assert!(CheckedCsr::from_pem(&pem, false, Some("CP-1")).is_ok());
        assert!(CheckedCsr::from_pem(&pem, true, None).is_ok());
        assert!(CheckedCsr::from_pem(&pem, false, Some("CP-2")).is_err());
        assert!(CheckedCsr::from_pem(&pem.repeat(2), false, None).is_err());
        assert!(CheckedCsr::from_pem(&format!("other\n{pem}"), false, None).is_err());
        assert!(
            CheckedCsr::from_pem(
                &pem.replace("CERTIFICATE REQUEST", "CERTIFICATE"),
                false,
                None
            )
            .is_err()
        );
        let mut der = parse_x509_pem(pem.as_bytes()).unwrap().1.contents;
        *der.last_mut().unwrap() ^= 1;
        let wrong = pem_block("CERTIFICATE REQUEST", &der);
        assert!(matches!(
            CheckedCsr::from_pem(&wrong, false, None),
            Err("invalid or unsupported CSR signature")
        ));
    }

    #[test]
    fn the_request_needs_exact_matching_pem_boundaries() {
        let pem = csr_pem("CP-1", false).replace("\r\n", "\n");
        let begin = "-----BEGIN CERTIFICATE REQUEST-----";
        let end = "-----END CERTIFICATE REQUEST-----";
        assert!(CheckedCsr::from_pem(&pem.replace('\n', "\r\n"), false, None).is_ok());
        for invalid in [
            pem.replace(end, "-----END CERTIFICATE-----"),
            pem.replace(end, "-----END CERTIFICATE REQUEST----"),
            pem.replace(begin, &format!("{begin}extra")),
            pem.replace(end, &format!("{end}extra")),
        ] {
            assert!(CheckedCsr::from_pem(&invalid, false, None).is_err());
        }
    }

    #[test]
    fn the_first_certificate_needs_exact_matching_pem_boundaries() {
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        let pem = params.serialize_request(&key).unwrap().pem().unwrap();
        let request = CheckedCsr::from_pem(&pem, true, None).unwrap();
        let leaf = params
            .self_signed(&key)
            .unwrap()
            .pem()
            .replace("\r\n", "\n");
        let begin = "-----BEGIN CERTIFICATE-----";
        let end = "-----END CERTIFICATE-----";
        assert!(request.matches_leaf(&format!("{}{leaf}", leaf.replace('\n', "\r\n"))));
        for invalid in [
            leaf.replace(end, "-----END CERTIFICATE REQUEST-----"),
            leaf.replace(begin, &format!("{begin}extra")),
            leaf.replace(end, &format!("{end}extra")),
            format!("other\n{leaf}"),
        ] {
            assert!(!request.matches_leaf(&format!("{invalid}{leaf}")));
        }
    }

    #[test]
    fn the_certificate_must_use_the_requested_key() {
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        let pem = params.serialize_request(&key).unwrap().pem().unwrap();
        let request = CheckedCsr::from_pem(&pem, true, None).unwrap();
        assert!(request.matches_leaf(&params.self_signed(&key).unwrap().pem()));
        let other = rcgen::KeyPair::generate().unwrap();
        assert!(!request.matches_leaf(&params.self_signed(&other).unwrap().pem()));
        assert!(!request.matches_leaf(&pem));
        assert!(!request.matches_leaf("missing"));
    }
}
