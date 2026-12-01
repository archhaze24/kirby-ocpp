//! Installed root certificates of any set of kinds (OCPP 1.6 `CertificateUse`, OCPP 2.x
//! `InstallCertificateUseEnumType`): pure logic, no I/O.
//!
//! * Holds PEM roots, at most `max_entries` in total; each PEM at most `max_pem_len` bytes.
//! * Normally only self-signed (root) certificates can be installed: for others the issuer key
//!   hash would need the issuer certificate. Signatures are not verified, with one exception:
//!   with `AdditionalRootCertificateCheck` (the `arcc_kind` argument of
//!   [`RootStore::install`]) a new root of that kind must be signed by the installed one (it
//!   may be cross-signed, not self-signed) and the old root stays as a fallback until the
//!   station connected with the new one (OCPP 2.x `M05.FR.08` to `M05.FR.13`). The hash data of
//!   such a root names the certificate itself as its issuer.
//! * Serialized as `{"roots": [...]}`, each root as `{"kind", "pem", "fallback"}`.

#[cfg(not(target_arch = "wasm32"))]
mod native;

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[cfg(target_arch = "wasm32")]
use super::x509::{CertificateSummary, ParsedCert};
#[cfg(target_arch = "wasm32")]
use crate::ocpp::messages::CertificateHashData;

/// A kind of root certificate.
pub trait RootKind: Copy + Eq + Serialize + DeserializeOwned {
    /// The wire name, used as the kind of a [`CertificateSummary`](super::x509::CertificateSummary).
    fn label(self) -> &'static str;
}

/// One installed root certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRoot<K> {
    pub kind: K,
    pub pem: String,
    /// The superseded root kept until the station connected with its successor
    /// (`AdditionalRootCertificateCheck`).
    #[serde(default)]
    pub fallback: bool,
}

/// The installed root certificates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(serialize = "K: Serialize", deserialize = "K: DeserializeOwned"))]
pub struct RootStore<K> {
    #[serde(default)]
    pub roots: Vec<StoredRoot<K>>,
}

impl<K> Default for RootStore<K> {
    fn default() -> Self {
        Self { roots: Vec::new() }
    }
}

/// Why [`RootStore::install`] refused a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallRejection {
    /// The PEM text is longer than allowed.
    TooLong,
    /// Not a PEM certificate.
    Unparsable,
    /// More or fewer than one certificate.
    NotSingle,
    /// Expired or not yet valid.
    NotValidNow,
    /// Not self-signed (and no root it could replace signed it).
    NotSelfSigned,
    /// `AdditionalRootCertificateCheck`: not signed by the installed root it would replace.
    NotSignedByCurrentRoot,
    /// No room left.
    StoreFull,
}

impl fmt::Display for InstallRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLong => "the certificate text is too long",
            Self::Unparsable => "not a PEM certificate",
            Self::NotSingle => "not exactly one certificate",
            Self::NotValidNow => "expired or not yet valid",
            Self::NotSelfSigned => "not a self-signed root",
            Self::NotSignedByCurrentRoot => "not signed by the installed root it replaces",
            Self::StoreFull => "the certificate store is full",
        })
    }
}

/// Result of [`RootStore::install`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootInstall {
    /// Added (and, with `AdditionalRootCertificateCheck`, the replaced root became the
    /// fallback).
    Installed,
    /// The same certificate of the same kind is already installed; nothing changed.
    AlreadyInstalled,
    /// Refused; nothing changed.
    Rejected(InstallRejection),
    /// Certificates cannot be parsed on this target.
    Unsupported,
}

/// Result of [`RootStore::delete`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootDelete<K> {
    /// The root of this kind was removed.
    Deleted(K),
    /// No installed root matches.
    NotFound,
    /// The last root of the protected kind stays.
    KeptLast,
    /// Certificates cannot be parsed on this target.
    Unsupported,
}

impl<K: RootKind> RootStore<K> {
    /// Number of installed roots (the fallback included).
    pub fn count(&self) -> usize {
        self.roots.len()
    }

    /// Whether a superseded root is kept as a fallback.
    pub fn has_fallback(&self) -> bool {
        self.roots.iter().any(|r| r.fallback)
    }

    /// Forgets the fallback root (`M05.FR.12`). `true` when there was one.
    pub fn drop_fallback(&mut self) -> bool {
        let before = self.roots.len();
        self.roots.retain(|r| !r.fallback);
        self.roots.len() != before
    }

    /// The roots of `kind` as PEM text, without the fallback (trust anchors for TLS).
    pub fn pems(&self, kind: K) -> Vec<String> {
        self.roots
            .iter()
            .filter(|r| r.kind == kind && !r.fallback)
            .map(|r| r.pem.clone())
            .collect()
    }

    /// The fallback root as PEM text (`M05.FR.13`).
    pub fn fallback_pems(&self) -> Vec<String> {
        self.roots
            .iter()
            .filter(|r| r.fallback)
            .map(|r| r.pem.clone())
            .collect()
    }
}

#[cfg(target_arch = "wasm32")]
impl<K: RootKind> RootStore<K> {
    /// Certificate installation is unsupported on this target.
    pub fn install(
        &mut self,
        _kind: K,
        _pem: &str,
        _now: chrono::DateTime<chrono::Utc>,
        _max_entries: usize,
        _max_pem_len: usize,
        _arcc_kind: Option<K>,
    ) -> RootInstall {
        RootInstall::Unsupported
    }

    /// Certificate deletion by hash is unsupported on this target.
    pub fn delete(
        &mut self,
        _wanted: &CertificateHashData,
        _keep_last: Option<K>,
    ) -> RootDelete<K> {
        RootDelete::Unsupported
    }

    /// No parsed certificate identifiers are available on this target.
    pub fn ids(&self, _kind: K) -> Vec<CertificateHashData> {
        Vec::new()
    }

    /// No parsed certificate summaries are available on this target.
    pub fn summaries(&self) -> Vec<CertificateSummary> {
        Vec::new()
    }

    /// Nothing can be checked on this target.
    pub fn chains_to_root(&self, _kind: K, _chain: &[ParsedCert]) -> Option<bool> {
        None
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use chrono::Utc;
    use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};

    use super::*;
    use crate::ocpp::messages::HashAlgorithm;
    use crate::pki::x509::parse_pem_chain;

    /// The OCPP 2.x install kinds (`InstallCertificateUseEnumType`).
    #[allow(clippy::enum_variant_names)] // mirrors the wire names
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    enum Use2 {
        #[serde(rename = "V2GRootCertificate")]
        V2gRoot,
        #[serde(rename = "MORootCertificate")]
        MoRoot,
        #[serde(rename = "CSMSRootCertificate")]
        CsmsRoot,
        #[serde(rename = "ManufacturerRootCertificate")]
        ManufacturerRoot,
        #[serde(rename = "OEMRootCertificate")]
        OemRoot,
    }

    impl RootKind for Use2 {
        fn label(self) -> &'static str {
            match self {
                Self::V2gRoot => "V2GRootCertificate",
                Self::MoRoot => "MORootCertificate",
                Self::CsmsRoot => "CSMSRootCertificate",
                Self::ManufacturerRoot => "ManufacturerRootCertificate",
                Self::OemRoot => "OEMRootCertificate",
            }
        }
    }

    const ALL: [Use2; 5] = [
        Use2::V2gRoot,
        Use2::MoRoot,
        Use2::CsmsRoot,
        Use2::ManufacturerRoot,
        Use2::OemRoot,
    ];

    /// A self-signed CA; `padding` characters of organizational unit make the PEM longer.
    fn ca(name: &str, padding: usize) -> (CertificateParams, KeyPair, String) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, name);
        if padding > 0 {
            dn.push(DnType::OrganizationalUnitName, "u".repeat(padding));
        }
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(30);
        let pem = params.self_signed(&key).unwrap().pem();
        (params, key, pem)
    }

    fn cross_signed(name: &str, issuer: (&CertificateParams, &KeyPair)) -> String {
        let (params, key, _) = ca(name, 0);
        let issuer = rcgen::Issuer::new(issuer.0.clone(), issuer.1);
        params.signed_by(&key, &issuer).unwrap().pem()
    }

    #[test]
    fn every_kind_installs_lists_and_deletes() {
        let now = Utc::now();
        let mut store = RootStore::<Use2>::default();
        let pems: Vec<String> = ALL.iter().map(|k| ca(k.label(), 0).2).collect();
        for (kind, pem) in ALL.iter().zip(&pems) {
            assert_eq!(
                store.install(*kind, pem, now, 8, 10_000, None),
                RootInstall::Installed
            );
            assert_eq!(
                store.install(*kind, pem, now, 8, 10_000, None),
                RootInstall::AlreadyInstalled
            );
        }
        assert_eq!(store.count(), 5);
        for kind in ALL {
            assert_eq!(store.ids(kind).len(), 1, "{kind:?}");
            assert_eq!(store.pems(kind).len(), 1);
        }
        let labels: Vec<String> = store.summaries().into_iter().map(|s| s.kind).collect();
        assert_eq!(
            labels,
            ALL.iter().map(|k| k.label().to_owned()).collect::<Vec<_>>()
        );
        // The same certificate under another kind is a separate entry.
        assert_eq!(
            store.install(Use2::MoRoot, &pems[0], now, 8, 10_000, None),
            RootInstall::Installed
        );
        // SHA-384 hash data of the V2G root deletes the first match (the V2G entry).
        let hash = parse_pem_chain(&pems[0]).unwrap()[0].root_hash_data(HashAlgorithm::Sha384);
        assert_eq!(
            store.delete(&hash, None),
            RootDelete::Deleted(Use2::V2gRoot)
        );
        assert_eq!(store.delete(&hash, None), RootDelete::Deleted(Use2::MoRoot));
        assert_eq!(store.delete(&hash, None), RootDelete::NotFound);
        // The last CSMS root can be protected.
        let csms = store.ids(Use2::CsmsRoot).remove(0);
        assert_eq!(
            store.delete(&csms, Some(Use2::CsmsRoot)),
            RootDelete::KeptLast
        );
        assert_eq!(
            store.delete(&csms, Some(Use2::ManufacturerRoot)),
            RootDelete::Deleted(Use2::CsmsRoot)
        );
    }

    #[test]
    fn the_pem_length_cap_and_the_entry_limit_are_the_callers() {
        let now = Utc::now();
        // The unit appears twice (subject and issuer).
        let (_, _, long) = ca("Long", 2_500);
        assert!(long.len() > 5_500 && long.len() <= 10_000, "{}", long.len());
        let mut store = RootStore::<Use2>::default();
        assert_eq!(
            store.install(Use2::OemRoot, &long, now, 8, 5_500, None),
            RootInstall::Rejected(InstallRejection::TooLong)
        );
        assert_eq!(
            store.install(Use2::OemRoot, &long, now, 8, 10_000, None),
            RootInstall::Installed
        );
        let (_, _, other) = ca("Other", 0);
        assert_eq!(
            store.install(Use2::V2gRoot, &other, now, 1, 10_000, None),
            RootInstall::Rejected(InstallRejection::StoreFull)
        );
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn refusals_name_their_reason() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("A", 0);
        let b = cross_signed("B", (&a_params, &a_key));
        let mut store = RootStore::<Use2>::default();
        let refuse = |store: &mut RootStore<Use2>, pem: &str| match store.install(
            Use2::CsmsRoot,
            pem,
            now,
            8,
            10_000,
            None,
        ) {
            RootInstall::Rejected(why) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(refuse(&mut store, "junk"), InstallRejection::Unparsable);
        assert_eq!(
            refuse(&mut store, &format!("{a}\n{a}")),
            InstallRejection::NotSingle
        );
        assert_eq!(refuse(&mut store, &b), InstallRejection::NotSelfSigned);
        let later = now + chrono::TimeDelta::days(60);
        assert_eq!(
            store.install(Use2::CsmsRoot, &a, later, 8, 10_000, None),
            RootInstall::Rejected(InstallRejection::NotValidNow)
        );
        assert!(InstallRejection::StoreFull.to_string().contains("full"));
    }

    #[test]
    fn additional_check_rotates_only_its_kind() {
        let now = Utc::now();
        let (a_params, a_key, a) = ca("Root A", 0);
        let (_, _, c) = ca("Root C", 0);
        let b = cross_signed("Root B", (&a_params, &a_key));
        let arcc = Some(Use2::CsmsRoot);
        let mut store = RootStore::<Use2>::default();
        assert_eq!(
            store.install(Use2::CsmsRoot, &a, now, 8, 10_000, arcc),
            RootInstall::Installed
        );
        // A V2G root is not subject to the check.
        assert_eq!(
            store.install(Use2::V2gRoot, &c, now, 8, 10_000, arcc),
            RootInstall::Installed
        );
        assert_eq!(
            store.install(Use2::CsmsRoot, &c, now, 8, 10_000, arcc),
            RootInstall::Rejected(InstallRejection::NotSignedByCurrentRoot)
        );
        assert_eq!(
            store.install(Use2::CsmsRoot, &b, now, 8, 10_000, arcc),
            RootInstall::Installed
        );
        assert!(store.has_fallback());
        assert_eq!(store.pems(Use2::CsmsRoot), vec![b.trim().to_owned()]);
        assert_eq!(store.fallback_pems(), vec![a.trim().to_owned()]);
        assert_eq!(store.pems(Use2::V2gRoot).len(), 1);
        // Deleting the successor promotes the fallback; the V2G root stays.
        let b_hash = parse_pem_chain(&b).unwrap()[0].root_hash_data(HashAlgorithm::Sha256);
        assert_eq!(
            store.delete(&b_hash, Some(Use2::CsmsRoot)),
            RootDelete::Deleted(Use2::CsmsRoot)
        );
        assert!(!store.has_fallback());
        assert_eq!(store.pems(Use2::CsmsRoot), vec![a.trim().to_owned()]);
        assert_eq!(store.count(), 2);
    }

    #[test]
    fn chains_to_root_checks_issuer_names_of_one_kind() {
        let (a_params, a_key, a) = ca("Maker", 0);
        let leaf = cross_signed("Signer", (&a_params, &a_key));
        let chain = parse_pem_chain(&leaf).unwrap();
        let mut store = RootStore::<Use2>::default();
        assert_eq!(store.chains_to_root(Use2::ManufacturerRoot, &chain), None);
        store.install(Use2::ManufacturerRoot, &a, Utc::now(), 8, 10_000, None);
        assert_eq!(
            store.chains_to_root(Use2::ManufacturerRoot, &chain),
            Some(true)
        );
        assert_eq!(store.chains_to_root(Use2::OemRoot, &chain), None);
        let (_, _, other) = ca("Other", 0);
        let unrelated = parse_pem_chain(&other).unwrap();
        assert_eq!(
            store.chains_to_root(Use2::ManufacturerRoot, &unrelated),
            Some(false)
        );
    }

    #[test]
    fn json_shape_is_roots_kind_pem_fallback() {
        let store = RootStore {
            roots: vec![StoredRoot {
                kind: Use2::OemRoot,
                pem: "x".to_owned(),
                fallback: false,
            }],
        };
        assert_eq!(
            serde_json::to_string(&store).unwrap(),
            r#"{"roots":[{"kind":"OEMRootCertificate","pem":"x","fallback":false}]}"#
        );
        let empty: RootStore<Use2> = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, RootStore::default());
    }
}
