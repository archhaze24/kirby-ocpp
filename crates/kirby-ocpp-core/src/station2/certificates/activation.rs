//! A05.FR.02 and A05.FR.03 apply when a profile enters the priority list.
//! Check public certificate lifetimes here. The TLS handshake still verifies
//! the certificate chains, identities and possession of the private keys.

use std::ops::RangeInclusive;

use chrono::{DateTime, Utc};

use crate::config::TlsConfig;
use crate::ocpp::v2::messages::InstallCertificateUse;
use crate::station2::actor::Station2Actor;

#[derive(Default)]
pub(super) struct ConfiguredCertificates {
    client: Option<RangeInclusive<i64>>,
    roots: Vec<RangeInclusive<i64>>,
}

impl ConfiguredCertificates {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn load(tls: &TlsConfig) -> Self {
        // Match ws::tls::client_identity, including its refusal of an incomplete pair.
        let client = match (&tls.cert_file, &tls.key_file) {
            (Some(cert), Some(_)) => file_lifetimes(Some(cert), 1).pop(),
            (None, None) => tls
                .identity_pem
                .as_ref()
                .and_then(|identity| lifetimes(identity.chain_pem.as_bytes(), 1).pop()),
            _ => None,
        };
        Self {
            client,
            roots: file_lifetimes(tls.ca_file.as_deref(), 512),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn load(_tls: &TlsConfig) -> Self {
        Self::default()
    }

    pub(super) fn client_expiry(&self) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(*self.client.as_ref()?.end(), 0)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn file_lifetimes(path: Option<&std::path::Path>, count: usize) -> Vec<RangeInclusive<i64>> {
    use std::io::Read as _;
    let Some(file) = path.and_then(|path| std::fs::File::open(path).ok()) else {
        return Vec::new();
    };
    // A public CA bundle can contain many roots. Never read a file per CALL.
    let mut buffer = Vec::new();
    if file.take(4 * 1024 * 1024).read_to_end(&mut buffer).is_err() {
        return Vec::new();
    }
    lifetimes(&buffer, count)
}

#[cfg(not(target_arch = "wasm32"))]
fn lifetimes(pem: &[u8], count: usize) -> Vec<RangeInclusive<i64>> {
    use crate::pki::x509::ParsedCert;
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    CertificateDer::pem_slice_iter(pem)
        .take(count)
        .flatten()
        .filter_map(|cert| ParsedCert::from_der(&cert).ok())
        .map(|cert| cert.not_before..=cert.not_after)
        .collect()
}

fn valid_now(pem: &str, now: i64) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        lifetimes(pem.as_bytes(), 1)
            .first()
            .is_some_and(|range| range.contains(&now))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (pem, now);
        false
    }
}

impl Station2Actor {
    /// An implicit system trust store is not a CSMS root provisioned for an upgrade.
    pub(in crate::station2) fn has_upgrade_root(&self) -> bool {
        let now = self.clock.now_utc().timestamp();
        self.certs
            .configured
            .roots
            .iter()
            .any(|span| span.contains(&now))
            || self.certs.store.roots.roots.iter().any(|root| {
                root.kind == InstallCertificateUse::CsmsRootCertificate
                    && !root.fallback
                    && valid_now(&root.pem, now)
            })
    }

    pub(in crate::station2) fn has_upgrade_identity(&self) -> bool {
        let now = self.clock.now_utc().timestamp();
        if self.has_stored_identity() {
            return self
                .certs
                .store
                .charging_station_chain
                .as_deref()
                .is_some_and(|chain| valid_now(chain, now));
        }
        self.certs
            .configured
            .client
            .as_ref()
            .is_some_and(|span| span.contains(&now))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::config::IdentityPem;
    use rcgen::{CertificateParams, KeyPair};

    fn client(days: i64) -> String {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.not_after = time::OffsetDateTime::now_utc() + time::Duration::days(days);
        params
            .self_signed(&KeyPair::generate().unwrap())
            .unwrap()
            .pem()
    }

    #[test]
    fn activation_uses_the_same_identity_source_as_the_tls_client() {
        let public = tempfile::NamedTempFile::new().unwrap();
        let expired = client(-1);
        std::fs::write(public.path(), &expired).unwrap();
        let mut tls = TlsConfig {
            cert_file: Some(public.path().into()),
            // This check reads only the public certificate.
            key_file: Some(public.path().with_extension("unused")),
            identity_pem: Some(IdentityPem {
                chain_pem: client(2),
                key_pem: String::new(),
            }),
            ..TlsConfig::default()
        };
        let now = Utc::now();
        let configured = ConfiguredCertificates::load(&tls);
        assert!(configured.client_expiry().unwrap() < now);
        tls.key_file = None;
        assert_eq!(ConfiguredCertificates::load(&tls).client_expiry(), None);
        tls.cert_file = None;
        assert!(ConfiguredCertificates::load(&tls).client_expiry().unwrap() > now);
    }

    #[test]
    fn timestamp_must_be_inside_the_leaf_lifetime() {
        let pem = client(2);
        let range = lifetimes(pem.as_bytes(), 1).pop().unwrap();
        assert!(!valid_now(&pem, range.start() - 1));
        assert!(valid_now(&pem, *range.start()));
        assert!(valid_now(&pem, *range.end()));
        assert!(!valid_now(&pem, range.end() + 1));
        assert!(!valid_now("invalid certificate", Utc::now().timestamp()));
    }
}
