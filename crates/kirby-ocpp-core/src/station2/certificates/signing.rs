//! Certificate requests (A02, A03) and the check of `CertificateSigned`.
//!
//! * A request makes a P-256 key pair and a CSR: for the charging station certificate (and a
//!   combined one) `CN` = the station id, `O` = `SecurityCtrlr.OrganizationName`; for the V2G
//!   certificate `CN` = `ISO15118Ctrlr.SeccId`, `O` = `ISO15118Ctrlr.OrganizationName`, `C` =
//!   `ISO15118Ctrlr.CountryName`. On 2.1 every `SignCertificate` carries a fresh `requestId`
//!   (A02.FR.24) and a V2G request the hash of the first installed `V2GRootCertificate`
//!   (A02.FR.22).
//! * Back-off (A02.FR.17 to A02.FR.19, A03.FR.17 to A03.FR.19): the same CSR is sent again
//!   after `CertSigningWaitMinimum` seconds, the wait doubling each time;
//!   `CertSigningRepeatTimes` counts the doublings, so `CertSigningRepeatTimes + 1` resends are
//!   made. A `Rejected` or failed `SignCertificate` is resent the same way. While the
//!   registration is not accepted the resend waits without being counted. A new request of the
//!   same kind replaces the series (A02.FR.19 "until requested by TriggerMessage"); a
//!   `CertificateSigned`, accepted or not, ends it (A02.FR.20). A charging station series that
//!   gave up or whose `CertificateSigned` was rejected also stops the A03 expiry check from
//!   starting a new one until the next request (A03.FR.19).
//! * `CertificateSigned`: an unknown 2.1 `requestId` is `Rejected` (A02.FR.26). Otherwise the
//!   leaf must carry the public key of a pending request of a compatible kind, the chain must
//!   pass [`validate_signed_chain`] within `MaxCertificateChainSize` (A02.FR.16) with at most four
//!   sub-CA certificates, and when a root of the matching kind is installed (`CSMSRootCertificate`
//!   for the charging station certificate, `V2GRootCertificate` for the V2G one) its last
//!   certificate must be that root or be signed by it. Self-signed certificates at the end of a
//!   stored chain are not part of it for listing, deleting, OCSP and the sub-CA limit: roots are
//!   installed, listed and deleted as roots.

use super::{
    CertificateRequestKind, MAX_PENDING_KEYS, MAX_SUB_CAS, PendingKey, chain_hashes, hash_to_v2,
    leaf_matches_key, top_anchored,
};
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::messages::HashAlgorithm as HashAlgorithm16;
use crate::ocpp::v2::messages::{
    CertificateSignedRequest, InstallCertificateUse, SignCertificate, SignCertificateRequest,
    SignCertificateStatus,
};
use crate::pki::sign_series::{MAX_REQUEST_IDS, SignSeries, wait};
use crate::pki::x509::{CsrSubject, generate_csr, validate_signed_chain};
use crate::station::LogLevel;
use crate::station2::actor::{Station2Actor, TimerKey2};
use crate::station2::calls::call_failure;
use crate::station2::command::Outcome2;
use crate::station2::device_model::{ISO15118, SECURITY};
use crate::station2::link::sanitize;
use crate::station2::types::{Origin2, Reply2};

/// Longest CSR the schema allows.
const MAX_CSR_CHARS: usize = 5_500;
/// `O` of a CSR whose organization name variable is empty.
const DEFAULT_ORGANIZATION: &str = "kirby-ocpp";

/// A `CertificateSigned` that passed every check.
pub(in crate::station2) struct SignedChain {
    pub(in crate::station2) kind: CertificateRequestKind,
    index: usize,
    chain: String,
}

/// Why a `CertificateSigned` was refused.
pub(in crate::station2) struct Refusal {
    /// For the log, the `statusInfo` and the `techInfo` of the security event.
    pub(in crate::station2) reason: String,
    /// The `reasonCode` of the `statusInfo`.
    pub(in crate::station2) code: &'static str,
    /// The series this answer ends; `None` ends every series.
    pub(in crate::station2) kind: Option<CertificateRequestKind>,
    /// The 2.1 `requestId` is unknown: no series ends and no event is raised.
    pub(in crate::station2) unknown_request: bool,
}

/// The subject of a CSR.
struct Subject {
    common_name: String,
    organization: String,
    country: Option<String>,
}

impl Station2Actor {
    fn organization(&self, component: &str) -> String {
        match self.dm.station_text(component, "OrganizationName", None) {
            name if name.trim().is_empty() => DEFAULT_ORGANIZATION.to_owned(),
            name => name,
        }
    }

    /// The CSR subject of `kind`, or why there is none.
    fn csr_subject(&self, kind: CertificateRequestKind) -> Result<Subject, String> {
        match kind {
            CertificateRequestKind::ChargingStation | CertificateRequestKind::Combined => {
                Ok(Subject {
                    common_name: self.config.charge_point_id.clone(),
                    organization: self.organization(SECURITY),
                    country: None,
                })
            }
            CertificateRequestKind::V2g => {
                if self
                    .dm
                    .station_text(ISO15118, "V2GCertificateInstallationEnabled", None)
                    != "true"
                {
                    return Err(
                        "ISO15118Ctrlr.V2GCertificateInstallationEnabled is false".to_owned()
                    );
                }
                let secc = self.dm.station_text(ISO15118, "SeccId", None);
                if secc.trim().is_empty() {
                    return Err("ISO15118Ctrlr.SeccId is not set".to_owned());
                }
                let country = self.dm.station_text(ISO15118, "CountryName", None);
                if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_alphabetic()) {
                    return Err("ISO15118Ctrlr.CountryName is not a two-letter code".to_owned());
                }
                Ok(Subject {
                    common_name: secc,
                    organization: self.organization(ISO15118),
                    country: Some(country),
                })
            }
        }
    }

    /// Whether a `TriggerMessage` for `kind` can be accepted.
    pub(in crate::station2) fn can_request_certificate(
        &self,
        kind: CertificateRequestKind,
    ) -> bool {
        self.csr_subject(kind).is_ok()
    }

    /// Whether a back-off series of `kind` runs.
    pub(in crate::station2) fn sign_series_running(&self, kind: CertificateRequestKind) -> bool {
        self.certs.series.iter().any(|series| series.kind == kind)
    }

    /// `Command2::RequestCertificate`.
    pub(in crate::station2) fn cmd_request_certificate(
        &mut self,
        kind: CertificateRequestKind,
        reply: Reply2,
    ) {
        if self.link.conn.is_none() {
            let _ = reply.send(Err(StationError::NotConnected));
            return;
        }
        self.start_sign_series(kind, Origin2::Station, Some(reply));
    }

    /// Makes a key pair and a CSR for `kind` and sends the first `SignCertificate` of a new
    /// series; `reply` gets the answer.
    pub(in crate::station2) fn start_sign_series(
        &mut self,
        kind: CertificateRequestKind,
        origin: Origin2,
        reply: Option<Reply2>,
    ) {
        let made = self.csr_subject(kind).and_then(|subject| {
            generate_csr(&CsrSubject {
                common_name: &subject.common_name,
                organization: &subject.organization,
                country: subject.country.as_deref(),
            })
        });
        let (csr, key) = match made {
            Ok((csr, _)) if csr.len() > MAX_CSR_CHARS => {
                self.refuse_request(kind, "the CSR is longer than 5500 characters", reply);
                return;
            }
            Ok(pair) => pair,
            Err(error) => {
                self.refuse_request(kind, &error, reply);
                return;
            }
        };
        if self.sign_series_running(kind) {
            self.stop_sign_series(kind, "replaced by a new certificate request");
        }
        if kind != CertificateRequestKind::V2g {
            self.certs.renewal_on_hold = false;
        }
        self.certs.next_series += 1;
        let id = self.certs.next_series;
        let pending = &mut self.certs.keys.pending;
        if pending.len() >= MAX_PENDING_KEYS {
            pending.remove(0);
        }
        pending.push(PendingKey {
            kind,
            key: key.clone(),
            request_ids: Vec::new(),
        });
        self.certs.series.push(SignSeries::new(id, csr, key, kind));
        self.mark_secrets_dirty();
        self.log(
            LogLevel::Info,
            format!("requesting a {} certificate", kind.label()),
        );
        self.send_sign_certificate(kind, id, origin, reply);
    }

    fn refuse_request(&self, kind: CertificateRequestKind, why: &str, reply: Option<Reply2>) {
        let text = format!("cannot request a {} certificate: {why}", kind.label());
        self.log(LogLevel::Warn, sanitize(&text));
        if let Some(reply) = reply {
            let _ = reply.send(Err(StationError::InvalidArgument(text)));
        }
    }

    /// Sends `SignCertificate` for series `id` of `kind` (the first request or a resend).
    fn send_sign_certificate(
        &mut self,
        kind: CertificateRequestKind,
        id: u64,
        origin: Origin2,
        reply: Option<Reply2>,
    ) {
        let v21 = self.protocol() == Protocol::V21;
        let request_id = v21.then(|| {
            let next = self.certs.next_request_id;
            self.certs.next_request_id = next.checked_add(1).unwrap_or(1);
            next
        });
        let Some(series) = self
            .certs
            .series
            .iter_mut()
            .find(|series| series.kind == kind && series.id == id)
        else {
            if let Some(reply) = reply {
                let _ = reply.send(Err(StationError::NotConnected));
            }
            return;
        };
        let csr = series.csr.clone();
        if let Some(request_id) = request_id {
            series.push_request_id(request_id);
            let key = series.key.clone();
            if let Some(pending) = self
                .certs
                .keys
                .pending
                .iter_mut()
                .find(|pending| pending.key == key)
            {
                if pending.request_ids.len() >= MAX_REQUEST_IDS {
                    pending.request_ids.remove(0);
                }
                pending.request_ids.push(request_id);
            }
            self.mark_secrets_dirty();
        }
        let hash_root_certificate = (v21 && kind == CertificateRequestKind::V2g)
            .then(|| {
                self.certs
                    .store
                    .roots
                    .ids(InstallCertificateUse::V2gRootCertificate)
                    .into_iter()
                    .find(|hash| hash.hash_algorithm == HashAlgorithm16::Sha256)
                    .map(|hash| hash_to_v2(&hash))
            })
            .flatten();
        let request = SignCertificateRequest {
            csr,
            certificate_type: kind.certificate_type(),
            hash_root_certificate,
            request_id,
            custom_data: None,
        };
        self.call::<SignCertificate>(origin, &request, move |actor, result| {
            let answer = match result {
                Ok(response) => {
                    if response.status == SignCertificateStatus::Accepted {
                        actor.log(
                            LogLevel::Info,
                            "SignCertificate accepted; waiting for CertificateSigned".to_owned(),
                        );
                    } else {
                        actor.log(
                            LogLevel::Warn,
                            "SignCertificate was rejected by the CSMS".to_owned(),
                        );
                    }
                    let payload = serde_json::to_value(&response).unwrap_or_default();
                    Ok(Outcome2::Response { payload })
                }
                Err(error) => {
                    actor.log(LogLevel::Warn, format!("SignCertificate failed: {error}"));
                    Err(call_failure(error))
                }
            };
            actor.arm_cert_signing_retry(kind, id);
            if let Some(reply) = reply {
                let _ = reply.send(answer);
            }
        });
    }

    /// `SecurityCtrlr.CertSigningWaitMinimum`, at least a second.
    fn cert_signing_wait_secs(&self) -> u64 {
        u64::from(
            self.dm
                .uint(SECURITY, "CertSigningWaitMinimum", None)
                .max(1),
        )
    }

    /// Waits before the next resend of series `id`, or ends it when every resend was sent.
    fn arm_cert_signing_retry(&mut self, kind: CertificateRequestKind, id: u64) {
        let limit = self.dm.uint(SECURITY, "CertSigningRepeatTimes", None);
        let Some(series) = self
            .certs
            .series
            .iter()
            .find(|series| series.kind == kind && series.id == id)
        else {
            return;
        };
        if series.exhausted(limit) {
            let repeats = series.repeats;
            self.hold_sign_series(
                kind,
                &format!(
                    "no CertificateSigned after {repeats} repeat(s); giving up until a new request or trigger"
                ),
            );
            return;
        }
        let delay = series.wait(self.cert_signing_wait_secs());
        self.timers.set(TimerKey2::CertSigning(kind), delay);
    }

    /// The back-off of `kind` expired without a `CertificateSigned`.
    pub(in crate::station2) fn on_cert_signing_timer(&mut self, kind: CertificateRequestKind) {
        let base = self.cert_signing_wait_secs();
        let Some(series) = self.certs.series.iter_mut().find(|s| s.kind == kind) else {
            return;
        };
        let (id, repeats) = (series.id, series.repeats);
        if self.link.conn.is_none() || !self.state.booted() {
            self.timers
                .set(TimerKey2::CertSigning(kind), wait(base, repeats));
            return;
        }
        series.record_resend();
        let total = self
            .dm
            .uint(SECURITY, "CertSigningRepeatTimes", None)
            .saturating_add(1);
        self.log(
            LogLevel::Warn,
            format!(
                "no CertificateSigned yet; sending SignCertificate for the {} certificate again (repeat {}/{total})",
                kind.label(),
                repeats.saturating_add(1)
            ),
        );
        self.send_sign_certificate(kind, id, Origin2::Station, None);
    }

    /// Ends the series of `kind` (no timer, no resends); its key stays pending. Returns
    /// whether one ran.
    pub(in crate::station2) fn stop_sign_series(
        &mut self,
        kind: CertificateRequestKind,
        why: &str,
    ) -> bool {
        self.timers.cancel(&TimerKey2::CertSigning(kind));
        let before = self.certs.series.len();
        self.certs.series.retain(|series| series.kind != kind);
        let stopped = self.certs.series.len() != before;
        if stopped {
            self.log(
                LogLevel::Info,
                format!("{} certificate request: {why}", kind.label()),
            );
        }
        stopped
    }

    /// Ends the series of `kind` because it gave up or its `CertificateSigned` was rejected:
    /// for the charging station certificate the expiry check then waits for a trigger, a
    /// command or a new certificate (A02.FR.19, A03.FR.19).
    pub(in crate::station2) fn hold_sign_series(
        &mut self,
        kind: CertificateRequestKind,
        why: &str,
    ) {
        if self.stop_sign_series(kind, why) && kind != CertificateRequestKind::V2g {
            self.certs.renewal_on_hold = true;
        }
    }

    /// Checks a `CertificateSigned` (see the module notes).
    pub(in crate::station2) fn check_certificate_signed(
        &self,
        request: &CertificateSignedRequest,
    ) -> Result<SignedChain, Refusal> {
        let wanted = request
            .certificate_type
            .map(CertificateRequestKind::of_type);
        if wanted == Some(None) {
            return Err(Refusal {
                reason: "V2G20Certificate is not supported".to_owned(),
                code: "UnsupportedRequest",
                kind: None,
                unknown_request: true,
            });
        }
        let wanted = wanted.flatten();
        let request_id = request
            .request_id
            .filter(|_| self.protocol() == Protocol::V21);
        let pending = &self.certs.keys.pending;
        let by_request = |p: &&PendingKey| request_id.is_none_or(|id| p.request_ids.contains(&id));
        if let Some(id) = request_id
            && !pending.iter().any(|p| p.request_ids.contains(&id))
        {
            return Err(Refusal {
                reason: format!("no certificate request with requestId {id}"),
                code: "UnknownRequestId",
                kind: None,
                unknown_request: true,
            });
        }
        // The kind the answer ends when it is refused.
        let refused_kind = wanted.or_else(|| pending.iter().find(by_request).map(|p| p.kind));
        let refuse = |reason: String| Refusal {
            reason,
            code: "InvalidCertificate",
            kind: refused_kind,
            unknown_request: false,
        };
        let compatible = |p: &&PendingKey| {
            wanted.is_none_or(|kind| p.kind == kind || p.kind == CertificateRequestKind::Combined)
        };
        let chain = request.certificate_chain.trim();
        let Some((index, found)) = pending
            .iter()
            .enumerate()
            .filter(|(_, p)| by_request(p) && compatible(p))
            .find(|(_, p)| leaf_matches_key(chain, &p.key))
        else {
            return Err(refuse(
                "the certificate does not match a pending certificate request".to_owned(),
            ));
        };
        let max_size =
            usize::try_from(self.dm.uint(SECURITY, "MaxCertificateChainSize", None)).unwrap_or(0);
        validate_signed_chain(chain, &found.key, self.clock.now_utc(), max_size)
            .map_err(|rejected| refuse(rejected.0))?;
        if chain_hashes(chain).len() > MAX_SUB_CAS + 1 {
            return Err(refuse(format!(
                "the chain has more than {MAX_SUB_CAS} sub-CA certificates"
            )));
        }
        let root_kind = if found.kind == CertificateRequestKind::V2g {
            InstallCertificateUse::V2gRootCertificate
        } else {
            InstallCertificateUse::CsmsRootCertificate
        };
        let roots = self.certs.store.roots.pems(root_kind);
        if !roots.is_empty() && !top_anchored(chain, &roots) {
            return Err(refuse(format!(
                "the chain does not lead to an installed {}",
                crate::ocpp::v2::types::WireEnum::as_str(&root_kind)
            )));
        }
        Ok(SignedChain {
            kind: found.kind,
            index,
            chain: chain.to_owned(),
        })
    }

    /// Stores an accepted `CertificateSigned` and ends its series. A charging station
    /// certificate keeps the one it replaces as the previous one (unless a previous one is
    /// still unproven: the last one known to work stays) until the new one connected.
    pub(in crate::station2) fn adopt_signed_chain(&mut self, signed: SignedChain) {
        if signed.index >= self.certs.keys.pending.len() {
            return;
        }
        let pending = self.certs.keys.pending.remove(signed.index);
        let store = &mut self.certs.store;
        let keys = &mut self.certs.keys;
        match signed.kind {
            CertificateRequestKind::ChargingStation | CertificateRequestKind::Combined => {
                if store.previous_charging_station_chain.is_none()
                    && let (Some(chain), Some(key)) = (
                        store.charging_station_chain.take(),
                        keys.charging_station.take(),
                    )
                {
                    store.previous_charging_station_chain = Some(chain);
                    keys.previous_charging_station = Some(key);
                }
                store.charging_station_chain = Some(signed.chain);
                keys.charging_station = Some(pending.key);
                self.certs.rotation.reset_client();
                self.certs.renewal_on_hold = false;
            }
            CertificateRequestKind::V2g => {
                // A02.FR.15: only the newest V2G certificate is kept.
                store.v2g_chain = Some(signed.chain);
                keys.v2g = Some(pending.key);
                store.ocsp.clear();
            }
        }
        self.stop_sign_series(
            signed.kind,
            "CertificateSigned received; the back-off ended",
        );
        self.certificates_changed();
    }
}
