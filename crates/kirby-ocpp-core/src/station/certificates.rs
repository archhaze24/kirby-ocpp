//! Certificate store of the Security Whitepaper (edition 3): pure logic, no I/O.
//!
//! * Holds the installed `CentralSystemRootCertificate` / `ManufacturerRootCertificate`
//!   entries (PEM, at most `CertificateStoreMaxLength` in total) and the station's own
//!   `ChargePointCertificate` chain (public PEM only; the private key lives in the secrets
//!   file, see `store.rs`).
//! * The roots are a [`RootStore`] of [`CertificateUse`]; parsing, `CertificateHashData` (the
//!   OCSP `CertID` rules), the `AdditionalRootCertificateCheck` rotation (`M05.FR.08` to
//!   `M05.FR.13`), CSR generation and the `CertificateSigned` chain check are the shared
//!   [`crate::pki`] code. This module maps their results to the 1.6 message types.

use std::ops::{Deref, DerefMut};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ocpp::messages::{
    CertificateHashData, CertificateUse, DeleteCertificateStatus, InstallCertificateStatus,
    MAX_CERTIFICATE_LEN,
};
use crate::pki::root_store::{RootDelete, RootInstall, RootKind, RootStore};
use crate::pki::x509::CsrSubject;
#[cfg(not(target_arch = "wasm32"))]
pub use crate::pki::x509::parse_pem_chain;
pub use crate::pki::x509::{CertificateSummary, ChainRejected, ParsedCert, validate_signed_chain};

/// Default `CertificateStoreMaxLength`.
pub const DEFAULT_STORE_MAX_LENGTH: u32 = 8;
/// Default `CertificateSignedMaxChainSize` (bytes of `certificateChain`).
pub const DEFAULT_MAX_CHAIN_SIZE: u32 = 10_000;

/// One installed root certificate. `fallback` marks the superseded Central System root kept
/// until the station connected with its successor (`AdditionalRootCertificateCheck`; added in
/// format version 5).
pub type StoredRoot = crate::pki::root_store::StoredRoot<CertificateUse>;

impl RootKind for CertificateUse {
    fn label(self) -> &'static str {
        self.as_str()
    }
}

/// Everything about certificates that is safe to keep in the main state file: the installed
/// roots (`roots`, reachable through `Deref`) and the station's own chain. The JSON shape is
/// `{"roots", "charge_point_chain", "previous_charge_point_chain"}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CertificateStore {
    /// The installed roots, serialized as the `roots` member of this struct.
    #[serde(flatten)]
    pub store: RootStore<CertificateUse>,
    /// The station's certificate chain, leaf first (public data only).
    pub charge_point_chain: Option<String>,
    /// The chain that `charge_point_chain` replaced, kept (with its key in the secrets file)
    /// until the new one has connected; see the old/new alternation (`A02.FR.28`). Added in
    /// store version 7.
    pub previous_charge_point_chain: Option<String>,
}

impl Deref for CertificateStore {
    type Target = RootStore<CertificateUse>;

    fn deref(&self) -> &Self::Target {
        &self.store
    }
}

impl DerefMut for CertificateStore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.store
    }
}

impl CertificateStore {
    /// Number of installed root certificates.
    pub fn root_count(&self) -> usize {
        self.store.count()
    }

    /// Trust anchors as PEM text, for the TLS layer (without the fallback root).
    pub fn root_pems(&self, kind: CertificateUse) -> Vec<String> {
        self.store.pems(kind)
    }

    /// `InstallCertificate`. Re-installing a certificate that is present is `Accepted` and does
    /// not use more space; a full store answers `Rejected` (as OCPP 2.0.1 does).
    ///
    /// With `additional_check` (`AdditionalRootCertificateCheck`) and an installed Central System
    /// root, a new `CentralSystemRootCertificate` must be signed by that root (else `Rejected`);
    /// it then replaces it, the old root stays as the fallback and an older fallback goes. It
    /// need not be self-signed in that case. `Failed` where certificates cannot be parsed.
    pub fn install(
        &mut self,
        kind: CertificateUse,
        pem: &str,
        now: DateTime<Utc>,
        max_len: usize,
        additional_check: bool,
    ) -> InstallCertificateStatus {
        let arcc = additional_check.then_some(CertificateUse::CentralSystemRootCertificate);
        match self
            .store
            .install(kind, pem, now, max_len, MAX_CERTIFICATE_LEN, arcc)
        {
            RootInstall::Installed | RootInstall::AlreadyInstalled => {
                InstallCertificateStatus::Accepted
            }
            RootInstall::Rejected(_) => InstallCertificateStatus::Rejected,
            RootInstall::Unsupported => InstallCertificateStatus::Failed,
        }
    }

    /// `DeleteCertificate`. With `keep_last_central_root` the last Central System root cannot go
    /// (answer `Failed`).
    pub fn delete(
        &mut self,
        wanted: &CertificateHashData,
        keep_last_central_root: bool,
    ) -> DeleteCertificateStatus {
        let keep_last =
            keep_last_central_root.then_some(CertificateUse::CentralSystemRootCertificate);
        match self.store.delete(wanted, keep_last) {
            RootDelete::Deleted(_) => DeleteCertificateStatus::Accepted,
            RootDelete::NotFound => DeleteCertificateStatus::NotFound,
            RootDelete::KeptLast | RootDelete::Unsupported => DeleteCertificateStatus::Failed,
        }
    }

    /// Summaries of every certificate (roots first, then the station's own leaf, hashed with
    /// the next certificate of its chain as the issuer when there is one).
    pub fn summaries(&self) -> Vec<CertificateSummary> {
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut out = self.store.summaries();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(chain) = self
            .charge_point_chain
            .as_deref()
            .and_then(|pem| parse_pem_chain(pem).ok())
            && let Some(leaf) = chain.first()
        {
            let hash = crate::pki::x509::hash_data(
                leaf,
                chain.get(1),
                crate::ocpp::messages::HashAlgorithm::Sha256,
            );
            out.push(leaf.summary_with("ChargePointCertificate", hash));
        }
        out
    }

    /// Whether some certificate of `chain` is an installed manufacturer root or was issued by one
    /// (issuer name equals the root's subject; the signature is not verified). `None` when no
    /// manufacturer root is installed.
    pub fn chains_to_manufacturer_root(&self, chain: &[ParsedCert]) -> Option<bool> {
        self.store
            .chains_to_root(CertificateUse::ManufacturerRootCertificate, chain)
    }
}

/// A fresh key pair and a PKCS#10 request for `common_name` / `organization`: `(csr_pem, key_pem)`.
pub fn generate_csr(common_name: &str, organization: &str) -> Result<(String, String), String> {
    crate::pki::x509::generate_csr(&CsrSubject {
        common_name,
        organization,
        country: None,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
    use ring::digest;
    use x509_parser::prelude::{FromDer, X509Certificate};

    use super::*;
    use crate::ocpp::messages::{DeleteCertificateStatus, HashAlgorithm, InstallCertificateStatus};
    use crate::pki::x509::{hex, serial_hex};

    fn root(name: &str, days: i64) -> (String, KeyPair, rcgen::Certificate) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, name);
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(days);
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), key, cert)
    }

    #[test]
    fn install_list_delete_roundtrip_with_independent_hashes() {
        let (pem, _, cert) = root("Test Root", 30);
        let now = Utc::now();
        let mut store = CertificateStore::default();
        assert_eq!(
            store.install(
                CertificateUse::CentralSystemRootCertificate,
                &pem,
                now,
                2,
                false
            ),
            InstallCertificateStatus::Accepted
        );
        // Re-install is idempotent.
        assert_eq!(
            store.install(
                CertificateUse::CentralSystemRootCertificate,
                &pem,
                now,
                2,
                false
            ),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(store.root_count(), 1);
        let ids = store.ids(CertificateUse::CentralSystemRootCertificate);
        assert_eq!(ids.len(), 1);
        assert_eq!(
            store.ids(CertificateUse::ManufacturerRootCertificate).len(),
            0
        );

        // Independent computation with x509-parser + sha256 over the raw parts.
        let der = cert.der().to_vec();
        let (_, x509) = X509Certificate::from_der(&der).unwrap();
        let name_hash = digest::digest(&digest::SHA256, x509.issuer().as_raw());
        let key_hash = digest::digest(&digest::SHA256, &x509.public_key().subject_public_key.data);
        assert_eq!(ids[0].issuer_name_hash, hex(name_hash.as_ref()));
        assert_eq!(ids[0].issuer_key_hash, hex(key_hash.as_ref()));
        assert_eq!(ids[0].serial_number, serial_hex(x509.raw_serial()));

        // Last central root is protected on request, otherwise deleted; then NotFound.
        let mut upper = ids[0].clone();
        upper.issuer_name_hash = upper.issuer_name_hash.to_uppercase();
        assert_eq!(store.delete(&upper, true), DeleteCertificateStatus::Failed);
        assert_eq!(
            store.delete(&upper, false),
            DeleteCertificateStatus::Accepted
        );
        assert_eq!(
            store.delete(&ids[0], false),
            DeleteCertificateStatus::NotFound
        );
    }

    #[test]
    fn sha512_hash_data_can_delete() {
        let (pem, _, _) = root("R", 30);
        let now = Utc::now();
        let mut store = CertificateStore::default();
        store.install(
            CertificateUse::ManufacturerRootCertificate,
            &pem,
            now,
            2,
            false,
        );
        let cert = parse_pem_chain(&pem).unwrap().remove(0);
        let wanted = cert.hash_data(HashAlgorithm::Sha512);
        assert_eq!(wanted.issuer_key_hash.len(), 128);
        assert_eq!(
            store.delete(&wanted, true),
            DeleteCertificateStatus::Accepted
        );
    }

    #[test]
    fn full_store_expired_and_garbage_are_rejected() {
        let now = Utc::now();
        let mut store = CertificateStore::default();
        let (a, _, _) = root("A", 30);
        let (b, _, _) = root("B", 30);
        let (expired, _, _) = root("E", -1);
        let kind = CertificateUse::CentralSystemRootCertificate;
        assert_eq!(
            store.install(kind, &a, now, 1, false),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(
            store.install(kind, &b, now, 1, false),
            InstallCertificateStatus::Rejected
        );
        assert_eq!(
            store.install(kind, &expired, now, 5, false),
            InstallCertificateStatus::Rejected
        );
        assert_eq!(
            store.install(kind, "not a pem", now, 5, false),
            InstallCertificateStatus::Rejected
        );
        let two = format!("{a}\n{b}");
        assert_eq!(
            store.install(kind, &two, now, 5, false),
            InstallCertificateStatus::Rejected
        );
        let huge = "A".repeat(6000);
        assert_eq!(
            store.install(kind, &huge, now, 5, false),
            InstallCertificateStatus::Rejected
        );
    }

    #[test]
    fn a_forged_self_signed_looking_root_is_rejected() {
        let now = Utc::now();
        let (real_params, real_key, _) = ca("Root A");
        // Same subject and issuer name, but signed by another key.
        let (_, _, genuine) = ca("Root A");
        let forged = cross_signed("Root A", (&real_params, &real_key));
        let mut store = CertificateStore::default();
        assert_eq!(
            store.install(CS, &forged, now, 8, false),
            InstallCertificateStatus::Rejected
        );
        assert_eq!(
            store.install(CS, &genuine.pem(), now, 8, false),
            InstallCertificateStatus::Accepted
        );
    }

    /// A CA (self-signed) and the pieces to sign others with.
    fn ca(name: &str) -> (CertificateParams, KeyPair, rcgen::Certificate) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, name);
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(30);
        let cert = params.self_signed(&key).unwrap();
        (params, key, cert)
    }

    /// A root `name` whose certificate is issued by `issuer` (cross-signed, not self-signed).
    fn cross_signed(name: &str, issuer: (&CertificateParams, &KeyPair)) -> String {
        let (params, key, _) = ca(name);
        let issuer = rcgen::Issuer::new(issuer.0.clone(), issuer.1);
        params.signed_by(&key, &issuer).unwrap().pem()
    }

    const CS: CertificateUse = CertificateUse::CentralSystemRootCertificate;

    #[test]
    fn additional_check_needs_the_new_root_signed_by_the_old_one() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("Root A");
        let (_, _, c) = ca("Root C");
        let b_pem = cross_signed("Root B", (&a_params, &a_key));
        let mut store = CertificateStore::default();
        assert_eq!(
            store.install(CS, &a.pem(), now, 8, true),
            InstallCertificateStatus::Accepted
        );
        // Unrelated self-signed root and a root signed by nobody installed: refused, unchanged.
        assert_eq!(
            store.install(CS, &c.pem(), now, 8, true),
            InstallCertificateStatus::Rejected
        );
        assert_eq!(store.root_count(), 1);
        // Signed by A: accepted although it is not self-signed; A becomes the fallback.
        assert_eq!(
            store.install(CS, &b_pem, now, 8, true),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(store.root_count(), 2);
        assert!(store.has_fallback());
        assert_eq!(store.root_pems(CS), vec![b_pem.trim().to_owned()]);
        assert_eq!(store.fallback_pems(), vec![a.pem().trim().to_owned()]);
        // Both are still reported as installed.
        assert_eq!(store.ids(CS).len(), 2);
        assert_eq!(store.summaries().len(), 2);
        // Installing either again changes nothing (M05.FR.14).
        assert_eq!(
            store.install(CS, &b_pem, now, 8, true),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(
            store.install(CS, &a.pem(), now, 8, true),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(store.root_count(), 2);
        // The fallback goes after a good connection.
        assert!(store.drop_fallback());
        assert!(!store.drop_fallback());
        assert_eq!(store.ids(CS).len(), 1);
    }

    #[test]
    fn without_the_check_only_self_signed_roots_are_installed() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("Root A");
        let (_, _, c) = ca("Root C");
        let b_pem = cross_signed("Root B", (&a_params, &a_key));
        let mut store = CertificateStore::default();
        assert_eq!(
            store.install(CS, &a.pem(), now, 8, false),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(
            store.install(CS, &b_pem, now, 8, false),
            InstallCertificateStatus::Rejected
        );
        // Several roots side by side, no fallback.
        assert_eq!(
            store.install(CS, &c.pem(), now, 8, false),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(store.root_count(), 2);
        assert!(!store.has_fallback());
        assert_eq!(store.root_pems(CS).len(), 2);
        // With the check on and no usable single root, a cross-signed first root is refused.
        let mut empty = CertificateStore::default();
        assert_eq!(
            empty.install(CS, &b_pem, now, 8, true),
            InstallCertificateStatus::Rejected
        );
    }

    #[test]
    fn rotating_again_drops_the_older_fallback_and_respects_the_store_size() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("Root A");
        let (b_params, b_key, _) = ca("Root B");
        let b_pem = {
            let issuer = rcgen::Issuer::new(a_params.clone(), &a_key);
            b_params.signed_by(&b_key, &issuer).unwrap().pem()
        };
        let d_pem = cross_signed("Root D", (&b_params, &b_key));
        let mut store = CertificateStore::default();
        store.install(CS, &a.pem(), now, 8, true);
        // Two entries do not fit into a store of one.
        assert_eq!(
            store.install(CS, &b_pem, now, 1, true),
            InstallCertificateStatus::Rejected
        );
        assert_eq!(store.root_count(), 1);
        assert!(!store.has_fallback());
        assert_eq!(
            store.install(CS, &b_pem, now, 2, true),
            InstallCertificateStatus::Accepted
        );
        // D is signed by B's key, but B's certificate is B; D replaces B, A is dropped.
        assert_eq!(
            store.install(CS, &d_pem, now, 2, true),
            InstallCertificateStatus::Accepted
        );
        assert_eq!(store.root_count(), 2);
        assert_eq!(store.root_pems(CS), vec![d_pem.trim().to_owned()]);
        assert_eq!(store.fallback_pems(), vec![b_pem.trim().to_owned()]);
    }

    #[test]
    fn deleting_the_successor_promotes_the_fallback() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("Root A");
        let b_pem = cross_signed("Root B", (&a_params, &a_key));
        let mut store = CertificateStore::default();
        store.install(CS, &a.pem(), now, 8, true);
        store.install(CS, &b_pem, now, 8, true);
        let b_hash = parse_pem_chain(&b_pem).unwrap()[0].root_hash_data(HashAlgorithm::Sha256);
        assert_eq!(
            store.delete(&b_hash, true),
            DeleteCertificateStatus::Accepted
        );
        assert!(!store.has_fallback());
        assert_eq!(store.root_pems(CS).len(), 1);
    }

    #[test]
    fn the_station_certificate_summary_hashes_by_its_issuer() {
        let (ca_params, ca_key, ca_cert) = ca("Issuing CA");
        let (leaf_params, leaf_key, _) = ca("CP-1");
        let issuer = rcgen::Issuer::new(ca_params, &ca_key);
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
        let leaf_summary = |chain: String| {
            let store = CertificateStore {
                charge_point_chain: Some(chain),
                ..CertificateStore::default()
            };
            store.summaries().pop().unwrap()
        };
        let (_, leaf_x509) = X509Certificate::from_der(leaf.der()).unwrap();
        let (_, ca_x509) = X509Certificate::from_der(ca_cert.der()).unwrap();
        let key_hash = |x509: &X509Certificate<'_>| {
            hex(
                digest::digest(&digest::SHA256, &x509.public_key().subject_public_key.data)
                    .as_ref(),
            )
        };

        // With the issuing CA in the chain: the OCSP `CertID` of the leaf.
        let summary = leaf_summary(format!("{}\n{}", leaf.pem(), ca_cert.pem()));
        assert_eq!(summary.kind, "ChargePointCertificate");
        assert_eq!(
            summary.hash.issuer_name_hash,
            hex(digest::digest(&digest::SHA256, leaf_x509.issuer().as_raw()).as_ref())
        );
        assert_eq!(summary.hash.issuer_key_hash, key_hash(&ca_x509));
        assert_eq!(
            summary.hash.serial_number,
            serial_hex(leaf_x509.raw_serial())
        );

        // The leaf alone counts as self-issued.
        let summary = leaf_summary(leaf.pem());
        assert_eq!(
            summary.hash.issuer_name_hash,
            hex(digest::digest(&digest::SHA256, leaf_x509.subject().as_raw()).as_ref())
        );
        assert_eq!(summary.hash.issuer_key_hash, key_hash(&leaf_x509));
    }

    #[test]
    fn stores_without_the_fallback_flag_still_load() {
        let json = r#"{"roots":[{"kind":"CentralSystemRootCertificate","pem":"x"}]}"#;
        let store: CertificateStore = serde_json::from_str(json).unwrap();
        assert!(!store.has_fallback());
    }

    #[test]
    fn the_state_file_shape_is_unchanged() {
        let mut store = CertificateStore {
            charge_point_chain: Some("leaf".to_owned()),
            ..CertificateStore::default()
        };
        store.roots.push(StoredRoot {
            kind: CS,
            pem: "root".to_owned(),
            fallback: true,
        });
        let json = r#"{"roots":[{"kind":"CentralSystemRootCertificate","pem":"root","fallback":true}],"charge_point_chain":"leaf","previous_charge_point_chain":null}"#;
        assert_eq!(serde_json::to_string(&store).unwrap(), json);
        let back: CertificateStore = serde_json::from_str(json).unwrap();
        assert_eq!(back, store);
        assert_eq!(
            serde_json::from_str::<CertificateStore>("{}").unwrap(),
            CertificateStore::default()
        );
    }
}
