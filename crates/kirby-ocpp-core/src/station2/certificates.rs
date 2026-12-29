//! Certificate management of the OCPP 2.x station (blocks A and M).
//!
//! * **Store** ([`CertificatesPersist`], in the state file): the installed root certificates
//!   (`V2GRootCertificate`, `MORootCertificate`, `CSMSRootCertificate`,
//!   `ManufacturerRootCertificate` and, on 2.1, `OEMRootCertificate`; at most [`MAX_ROOTS`]
//!   together, the `CertificateEntries` limit), the charging station certificate chain (and the
//!   previous one while a renewed certificate has not connected yet), the V2G certificate chain
//!   and the cached OCSP answers of that chain. The private keys and the keys of the requests
//!   not answered yet are in the secrets file only ([`CertificateKeys`]); they never reach the
//!   snapshot, a log line, a frame or the state file.
//! * **Requests** (`signing`): `TriggerMessage(Sign*Certificate)` (A02), the `request_certificate`
//!   command and the expiry check (A03) start a back-off series with a fresh key pair and CSR,
//!   resent with doubling waits ([`crate::pki::sign_series`]). `CertificateSigned` is matched to
//!   a pending key by its public key (and by `requestId` on 2.1).
//! * **Transport** (`transport`): on `wss` a stored charging station certificate is the client
//!   certificate (it takes precedence over `--tls-cert`) and makes the security profile 3; the
//!   installed CSMS roots are trust anchors, with the `AdditionalRootCertificateCheck` fallback
//!   root and the old/new client certificate alternation of [`crate::pki::rotation`].
//! * **Status** (`status`): `GetCertificateStatus` for the V2G chain (M06) and
//!   `Get15118EVCertificate` (M01, M02).
//!
//! The inbound CALLs (`CertificateSigned`, `InstallCertificate`, `DeleteCertificate`,
//! `GetInstalledCertificateIds`) are in `handlers::certificates`.

mod activation;
#[cfg(not(target_arch = "wasm32"))]
mod native;
mod signing;
mod status;
mod transport;

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::actor::Station2Actor;
use crate::ocpp::messages::{CertificateHashData as HashData16, HashAlgorithm as HashAlgorithm16};
use crate::ocpp::v2::messages::{CertificateSigningUse, InstallCertificateUse};
use crate::ocpp::v2::types::{CertificateHashData, HashAlgorithm, WireEnum};
use crate::pki::root_store::{RootKind, RootStore};
use crate::pki::rotation::{Presented, Rotation};
use crate::pki::sign_series::SignSeries;
#[cfg(target_arch = "wasm32")]
use crate::pki::x509::CertificateSummary;

#[cfg(not(target_arch = "wasm32"))]
pub(super) use native::{
    chain_hashes, chain_position, chain_summaries, leaf_matches_key, leaf_not_after, ocsp_targets,
    top_anchored,
};

/// Installed root certificates at most (`SecurityCtrlr.CertificateEntries` `maxLimit`).
pub(super) const MAX_ROOTS: usize = 8;
/// [`MAX_ROOTS`] as the device model writes it.
pub(super) const MAX_ROOTS_I32: i32 = 8;
/// Certificate requests whose key is kept for a late `CertificateSigned`; the oldest goes.
const MAX_PENDING_KEYS: usize = 4;
/// Cached OCSP answers at most.
const MAX_OCSP: usize = 8;
/// Sub-CA certificates a signed chain may carry after its leaf.
const MAX_SUB_CAS: usize = 4;

impl RootKind for InstallCertificateUse {
    fn label(self) -> &'static str {
        self.as_str()
    }
}

/// What a certificate request asks for: the charging station certificate (the TLS client
/// certificate towards the CSMS), the V2G certificate (the ISO 15118 server certificate of the
/// SECC) or one certificate for both (`SignCombinedCertificate`, a `SignCertificate` without a
/// `certificateType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CertificateRequestKind {
    #[default]
    #[serde(rename = "ChargingStationCertificate")]
    ChargingStation,
    #[serde(rename = "V2GCertificate")]
    V2g,
    #[serde(rename = "combined")]
    Combined,
}

impl CertificateRequestKind {
    /// The `certificateType` of `SignCertificate` (none for a combined certificate).
    pub(super) fn certificate_type(self) -> Option<CertificateSigningUse> {
        match self {
            Self::ChargingStation => Some(CertificateSigningUse::ChargingStationCertificate),
            Self::V2g => Some(CertificateSigningUse::V2gCertificate),
            Self::Combined => None,
        }
    }

    /// The kind of a `certificateType` (none for `V2G20Certificate`, which is not supported).
    pub(super) fn of_type(certificate_type: CertificateSigningUse) -> Option<Self> {
        match certificate_type {
            CertificateSigningUse::ChargingStationCertificate => Some(Self::ChargingStation),
            CertificateSigningUse::V2gCertificate => Some(Self::V2g),
            CertificateSigningUse::V2g20Certificate => None,
        }
    }

    /// The name used in logs and in the step file.
    pub fn label(self) -> &'static str {
        match self {
            Self::ChargingStation => "ChargingStationCertificate",
            Self::V2g => "V2GCertificate",
            Self::Combined => "combined",
        }
    }
}

/// A cached OCSP answer of a V2G chain certificate (M06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcspEntry {
    /// The certificate (SHA-256 hash data, the next certificate of the chain as its issuer).
    pub hash: HashData16,
    /// The base64 DER `OCSPResponse` from `GetCertificateStatus`.
    pub result: String,
    pub fetched_at: DateTime<Utc>,
}

/// The certificates of the state file (no keys).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CertificatesPersist {
    /// Installed root certificates.
    pub roots: RootStore<InstallCertificateUse>,
    /// The charging station certificate chain (PEM, leaf first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charging_station_chain: Option<String>,
    /// The charging station certificate it replaced, kept until the new one connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_charging_station_chain: Option<String>,
    /// The V2G certificate chain (PEM, leaf first; only the newest one is kept).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v2g_chain: Option<String>,
    /// Cached OCSP answers of the V2G chain, at most 8.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ocsp: Vec<OcspEntry>,
}

/// The key of a certificate request that has not been answered yet.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingKey {
    pub kind: CertificateRequestKind,
    /// PKCS#8 PEM.
    pub key: String,
    /// The OCPP 2.1 `requestId`s sent with it, at most 32.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request_ids: Vec<i32>,
}

impl std::fmt::Debug for PendingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingKey")
            .field("kind", &self.kind)
            .field("request_ids", &self.request_ids)
            .finish_non_exhaustive()
    }
}

/// The private keys of the secrets file.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CertificateKeys {
    /// Key of the charging station certificate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charging_station: Option<String>,
    /// Key of the previous charging station certificate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_charging_station: Option<String>,
    /// Key of the V2G certificate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v2g: Option<String>,
    /// Keys of the requests not answered yet, oldest first, at most 4.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<PendingKey>,
}

impl CertificateKeys {
    /// Whether there is no key at all.
    pub fn is_empty(&self) -> bool {
        self.charging_station.is_none()
            && self.previous_charging_station.is_none()
            && self.v2g.is_none()
            && self.pending.is_empty()
    }
}

impl std::fmt::Debug for CertificateKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertificateKeys")
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

/// The certificate state of the actor.
pub(crate) struct CertState {
    /// What the state file keeps.
    pub(in crate::station2) store: CertificatesPersist,
    /// What the secrets file keeps.
    pub(in crate::station2) keys: CertificateKeys,
    /// Back-off series in progress, at most one per kind (runtime only).
    series: Vec<SignSeries<CertificateRequestKind>>,
    next_series: u64,
    /// The next OCPP 2.1 `requestId`.
    next_request_id: i32,
    /// The old/new client certificate and fallback root choices (runtime only).
    rotation: Rotation,
    /// Which stored client certificate the current or last attempt presented.
    presented: Presented,
    /// Security events already raised in the current series of failed attempts.
    failure_series: HashSet<&'static str>,
    /// Public certificate lifetimes from the TLS configuration at startup.
    configured: activation::ConfiguredCertificates,
    /// A charging station certificate request gave up or was refused: the expiry check
    /// starts no new one until a trigger, a command or a new certificate (A02.FR.19,
    /// A03.FR.19; runtime only).
    renewal_on_hold: bool,
}

impl Default for CertState {
    fn default() -> Self {
        Self {
            store: CertificatesPersist::default(),
            keys: CertificateKeys::default(),
            series: Vec::new(),
            next_series: 0,
            next_request_id: 1,
            rotation: Rotation::default(),
            presented: Presented::None,
            failure_series: HashSet::new(),
            configured: activation::ConfiguredCertificates::default(),
            renewal_on_hold: false,
        }
    }
}

/// The 1.6 hash type the shared module computes, as the 2.x type.
pub(super) fn hash_to_v2(hash: &HashData16) -> CertificateHashData {
    CertificateHashData {
        hash_algorithm: match hash.hash_algorithm {
            HashAlgorithm16::Sha256 => HashAlgorithm::Sha256,
            HashAlgorithm16::Sha384 => HashAlgorithm::Sha384,
            HashAlgorithm16::Sha512 => HashAlgorithm::Sha512,
        },
        issuer_name_hash: hash.issuer_name_hash.clone(),
        issuer_key_hash: hash.issuer_key_hash.clone(),
        serial_number: hash.serial_number.clone(),
        custom_data: None,
    }
}

/// A 2.x hash data as the type the shared module compares.
pub(super) fn hash_from_v2(hash: &CertificateHashData) -> HashData16 {
    HashData16 {
        hash_algorithm: match hash.hash_algorithm {
            HashAlgorithm::Sha256 => HashAlgorithm16::Sha256,
            HashAlgorithm::Sha384 => HashAlgorithm16::Sha384,
            HashAlgorithm::Sha512 => HashAlgorithm16::Sha512,
        },
        issuer_name_hash: hash.issuer_name_hash.clone(),
        issuer_key_hash: hash.issuer_key_hash.clone(),
        serial_number: hash.serial_number.clone(),
    }
}

// The browser build cannot parse certificates: nothing matches, nothing is listed.
#[cfg(target_arch = "wasm32")]
pub(super) fn leaf_matches_key(_chain: &str, _key: &str) -> bool {
    false
}
#[cfg(target_arch = "wasm32")]
pub(super) fn top_anchored(_chain: &str, _roots: &[String]) -> bool {
    false
}
#[cfg(target_arch = "wasm32")]
pub(super) fn chain_hashes(_chain: &str) -> Vec<HashData16> {
    Vec::new()
}
#[cfg(target_arch = "wasm32")]
pub(super) fn chain_position(_chain: &str, _wanted: &HashData16) -> Option<usize> {
    None
}
#[cfg(target_arch = "wasm32")]
pub(super) fn chain_summaries(
    _chain: &str,
    _leaf_kind: &str,
    _ca_kind: &str,
) -> Vec<CertificateSummary> {
    Vec::new()
}
#[cfg(target_arch = "wasm32")]
pub(super) fn leaf_not_after(_chain: &str) -> Option<DateTime<Utc>> {
    None
}
#[cfg(target_arch = "wasm32")]
pub(super) fn ocsp_targets(_chain: &str) -> Vec<(HashData16, Option<String>)> {
    Vec::new()
}

impl Station2Actor {
    /// Called once at start, after the state was restored: the `--tls-cert` expiry, the next
    /// `requestId` and the snapshot rows.
    pub(super) fn init_certificates(&mut self) {
        self.certs.configured = activation::ConfiguredCertificates::load(&self.config.tls);
        let highest = self
            .certs
            .keys
            .pending
            .iter()
            .flat_map(|pending| pending.request_ids.iter().copied())
            .max()
            .unwrap_or(0);
        self.certs.next_request_id = highest.saturating_add(1).max(1);
        self.sync_certificate_views();
    }

    /// The certificates of the state file.
    pub(super) fn restore_certificates(&mut self, mut store: CertificatesPersist) {
        // A file written by a 2.1 station may hold more than a 2.0.1 station lists; the
        // bounds hold either way.
        store.roots.roots.truncate(MAX_ROOTS);
        store.ocsp.truncate(MAX_OCSP);
        self.certs.store = store;
    }

    /// The keys of the secrets file.
    pub(super) fn restore_certificate_keys(&mut self, mut keys: CertificateKeys) {
        let skip = keys.pending.len().saturating_sub(MAX_PENDING_KEYS);
        keys.pending.drain(..skip);
        self.certs.keys = keys;
    }

    /// The certificates changed: write both files now and refresh the snapshot rows.
    pub(super) fn certificates_changed(&mut self) {
        self.sync_certificate_views();
        self.mark_secrets_dirty();
        self.flush_now();
    }

    /// Rebuilds `Snapshot2::certificates` (parsing happens only here, after a change).
    pub(super) fn sync_certificate_views(&mut self) {
        let store = &self.certs.store;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let leaf = |chain: &str| {
                let certs = crate::pki::x509::parse_pem_chain(chain).ok()?;
                Some(crate::ws::ClientCertificate::from_der(&certs.first()?.der))
            };
            self.state.installed_client_certificate =
                store.charging_station_chain.as_deref().and_then(leaf);
            self.state.installed_v2g_certificate = store.v2g_chain.as_deref().and_then(leaf);
        }
        let mut rows = store.roots.summaries();
        if let Some(chain) = &store.charging_station_chain {
            rows.extend(
                chain_summaries(chain, "ChargingStationCertificate", "")
                    .into_iter()
                    .take(1),
            );
        }
        if let Some(chain) = &store.previous_charging_station_chain {
            rows.extend(
                chain_summaries(chain, "PreviousChargingStationCertificate", "")
                    .into_iter()
                    .take(1),
            );
        }
        if let Some(chain) = &store.v2g_chain {
            rows.extend(chain_summaries(
                chain,
                "V2GCertificate",
                "V2GSubCACertificate",
            ));
        }
        self.state.certificates = rows;
    }

    /// The counters of the snapshot; cheap, run before every publish.
    pub(super) fn refresh_certificate_counts(&mut self) {
        self.state.client_certificate = self
            .link
            .conn
            .as_ref()
            .filter(|connection| {
                self.state.security_profile == 3
                    && self.certs.presented != Presented::Previous
                    && connection.is_open()
            })
            .and_then(|connection| connection.client_certificate);
        self.state.pending_certificate_requests =
            u32::try_from(self.certs.series.len()).unwrap_or(u32::MAX);
        self.state.pending_security_events = self.pending_security_event_count();
    }

    /// After every accepted registration: the expiry check of the client certificate
    /// (A03.FR.02) and a due OCSP refresh of the V2G chain (M06.FR.10).
    pub(super) fn certificates_after_registration(&mut self) {
        self.check_certificate_expiry();
        self.resume_ocsp_refresh();
    }

    /// Whether a usable stored charging station certificate (chain and key) exists.
    pub(super) fn has_stored_identity(&self) -> bool {
        self.certs.store.charging_station_chain.is_some()
            && self.certs.keys.charging_station.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_never_show_in_debug_output() {
        let keys = CertificateKeys {
            charging_station: Some("SECRET-A".to_owned()),
            previous_charging_station: Some("SECRET-B".to_owned()),
            v2g: Some("SECRET-C".to_owned()),
            pending: vec![PendingKey {
                kind: CertificateRequestKind::V2g,
                key: "SECRET-D".to_owned(),
                request_ids: vec![3],
            }],
        };
        let text = format!("{keys:?}");
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("request_ids"));
        assert!(!keys.is_empty());
        assert!(CertificateKeys::default().is_empty());
    }

    #[test]
    fn the_request_kinds_read_and_write_their_step_names() {
        for (kind, text) in [
            (
                CertificateRequestKind::ChargingStation,
                "\"ChargingStationCertificate\"",
            ),
            (CertificateRequestKind::V2g, "\"V2GCertificate\""),
            (CertificateRequestKind::Combined, "\"combined\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), text);
            assert_eq!(format!("\"{}\"", kind.label()), text);
        }
        assert_eq!(CertificateRequestKind::Combined.certificate_type(), None);
        assert_eq!(
            CertificateRequestKind::of_type(CertificateSigningUse::V2g20Certificate),
            None
        );
    }

    #[test]
    fn hash_data_converts_both_ways() {
        let hash = HashData16 {
            hash_algorithm: HashAlgorithm16::Sha384,
            issuer_name_hash: "aa".to_owned(),
            issuer_key_hash: "bb".to_owned(),
            serial_number: "1f".to_owned(),
        };
        assert_eq!(hash_from_v2(&hash_to_v2(&hash)), hash);
    }

    #[test]
    fn an_empty_store_writes_only_its_roots() {
        assert_eq!(
            serde_json::to_value(CertificatesPersist::default()).unwrap(),
            serde_json::json!({"roots": {"roots": []}})
        );
        let back: CertificatesPersist = serde_json::from_str("{}").unwrap();
        assert_eq!(back, CertificatesPersist::default());
    }
}
