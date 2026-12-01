//! `GetCertificateStatus` for the V2G chain (M06) and `Get15118EVCertificate` (M01, M02).
//!
//! * M06: after a V2G certificate was accepted (M06.FR.07) and then every seven days
//!   (M06.FR.10) the station asks for the OCSP status of every certificate of the V2G chain
//!   whose Authority Information Access names an OCSP responder; certificates without one are
//!   skipped with a log line. An `Accepted` answer replaces the cached answer of that
//!   certificate (at most eight are kept); a `Failed` one keeps the old answer. After a start,
//!   and when the refresh came due while offline, the next accepted registration asks at once
//!   if the oldest cached answer is a week old (or none is cached) and otherwise arms the
//!   refresh for when it is.
//! * M01/M02: the `ev_certificate` command forwards an EXI request of the EV. On 2.1 an
//!   ISO 15118-20 request (one with `maximumContractCertificateChains`, the M01.FR.04 marker)
//!   is repeated while the answer says `remainingContracts > 0`, at most 16 times (M01.FR.06).
//!   `ISO15118Ctrlr.ContractCertificateInstallationEnabled` false refuses it.

use std::time::Duration;

use super::{MAX_OCSP, OcspEntry, hash_to_v2, ocsp_targets};
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{
    CertificateAction, Get15118EvCertificate, Get15118EvCertificateRequest, GetCertificateStatus,
    GetCertificateStatusRequest, GetCertificateStatusResult, Iso15118EvCertificateStatus,
};
use crate::ocpp::v2::types::OcspRequestData;
use crate::station::LogLevel;
use crate::station2::actor::{Station2Actor, TimerKey2};
use crate::station2::calls::call_failure;
use crate::station2::command::Outcome2;
use crate::station2::device_model::ISO15118;
use crate::station2::link::sanitize;
use crate::station2::types::{Origin2, Reply2};

/// How often the OCSP answers of the V2G chain are refreshed (M06.FR.10).
const OCSP_REFRESH: Duration = Duration::from_secs(7 * 24 * 3600);
/// Longest responder URL the schema allows.
const MAX_RESPONDER_URL: usize = 512;
/// `Get15118EVCertificate` requests of one command at most (M01.FR.06).
const MAX_CONTRACT_ROUNDS: u32 = 16;
/// The ISO 15118-2 schema, when the command names none.
const DEFAULT_SCHEMA: &str = "urn:iso:15118:2:2013:MsgDef";

/// The error of a command that has nothing to send.
fn nothing_to_do(reason: &str) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: reason.to_owned(),
    }
}

impl Station2Actor {
    /// `Command2::CertificateStatus`, the V2G adoption and the weekly refresh: one
    /// `GetCertificateStatus` per V2G chain certificate with an OCSP responder. `reply` gets
    /// the answer of the last one, or an error when there is nothing to ask.
    pub(in crate::station2) fn request_certificate_status(&mut self, mut reply: Option<Reply2>) {
        let Some(chain) = self.certs.store.v2g_chain.clone() else {
            if let Some(reply) = reply {
                let _ = reply.send(Err(nothing_to_do("no V2G certificate is installed")));
            }
            return;
        };
        self.timers.set(TimerKey2::OcspRefresh, OCSP_REFRESH);
        let mut targets = Vec::new();
        for (hash, url) in ocsp_targets(&chain) {
            match url {
                Some(url) if url.chars().count() <= MAX_RESPONDER_URL => targets.push((hash, url)),
                Some(_) => self.log(
                    LogLevel::Warn,
                    format!(
                        "certificate {} names an OCSP responder URL longer than 512 characters; skipped",
                        sanitize(&hash.serial_number)
                    ),
                ),
                None => self.log(
                    LogLevel::Info,
                    format!(
                        "certificate {} names no OCSP responder; no status requested",
                        sanitize(&hash.serial_number)
                    ),
                ),
            }
        }
        if targets.is_empty() {
            if let Some(reply) = reply {
                let _ = reply.send(Err(nothing_to_do(
                    "no certificate of the V2G chain names an OCSP responder",
                )));
            }
            return;
        }
        let last = targets.len() - 1;
        for (index, (hash, responder_url)) in targets.into_iter().enumerate() {
            let reply = if index == last { reply.take() } else { None };
            let v2 = hash_to_v2(&hash);
            let request = GetCertificateStatusRequest {
                ocsp_request_data: OcspRequestData {
                    hash_algorithm: v2.hash_algorithm,
                    issuer_name_hash: v2.issuer_name_hash,
                    issuer_key_hash: v2.issuer_key_hash,
                    serial_number: v2.serial_number,
                    responder_url,
                    custom_data: None,
                },
                custom_data: None,
            };
            self.call::<GetCertificateStatus>(Origin2::Station, &request, move |actor, result| {
                let answer = match result {
                    Ok(response) => {
                        match (&response.status, &response.ocsp_result) {
                            (GetCertificateStatusResult::Accepted, Some(result)) => {
                                actor.cache_ocsp(OcspEntry {
                                    hash,
                                    result: result.clone(),
                                    fetched_at: actor.clock.now_utc(),
                                });
                            }
                            _ => actor.log(
                                LogLevel::Warn,
                                format!(
                                    "GetCertificateStatus of {} failed; the cached answer stays",
                                    sanitize(&hash.serial_number)
                                ),
                            ),
                        }
                        let payload = serde_json::to_value(&response).unwrap_or_default();
                        Ok(Outcome2::Response { payload })
                    }
                    Err(error) => {
                        actor.log(
                            LogLevel::Warn,
                            format!("GetCertificateStatus failed: {error}"),
                        );
                        Err(call_failure(error))
                    }
                };
                if let Some(reply) = reply {
                    let _ = reply.send(answer);
                }
            });
        }
    }

    fn cache_ocsp(&mut self, entry: OcspEntry) {
        let cache = &mut self.certs.store.ocsp;
        cache.retain(|cached| cached.hash != entry.hash);
        if cache.len() >= MAX_OCSP {
            cache.remove(0);
        }
        cache.push(entry);
        self.mark_dirty();
    }

    /// The weekly OCSP refresh. Offline it waits for the next accepted registration
    /// ([`Self::resume_ocsp_refresh`]).
    pub(in crate::station2) fn on_ocsp_refresh_timer(&mut self) {
        if self.registration_accepted() && self.link.conn.is_some() {
            self.request_certificate_status(None);
        }
    }

    /// After an accepted registration, when the weekly refresh is not armed (after a start, or
    /// when it came due offline): asks now when the oldest cached answer is a week old or none
    /// is cached, else arms the refresh for when it is (M06.FR.10).
    pub(in crate::station2) fn resume_ocsp_refresh(&mut self) {
        if self.certs.store.v2g_chain.is_none() || self.timers.is_armed(&TimerKey2::OcspRefresh) {
            return;
        }
        let now = self.clock.now_utc();
        let due_in = self
            .certs
            .store
            .ocsp
            .iter()
            .map(|entry| entry.fetched_at)
            .min()
            .and_then(|oldest| oldest.checked_add_signed(chrono::Duration::days(7)))
            .and_then(|due| (due - now).to_std().ok())
            .filter(|wait| !wait.is_zero());
        match due_in {
            Some(wait) => self
                .timers
                .set(TimerKey2::OcspRefresh, wait.min(OCSP_REFRESH)),
            None => self.request_certificate_status(None),
        }
    }

    /// `Command2::EvCertificate`.
    pub(in crate::station2) fn cmd_ev_certificate(
        &mut self,
        action: CertificateAction,
        exi_request: String,
        schema_version: Option<String>,
        max_chains: Option<i32>,
        reply: Reply2,
    ) {
        if self
            .dm
            .station_text(ISO15118, "ContractCertificateInstallationEnabled", None)
            != "true"
        {
            let _ = reply.send(Err(nothing_to_do(
                "ISO15118Ctrlr.ContractCertificateInstallationEnabled is false",
            )));
            return;
        }
        if max_chains.is_some() && self.protocol() != Protocol::V21 {
            let _ = reply.send(Err(StationError::InvalidArgument(
                "max_chains needs OCPP 2.1".to_owned(),
            )));
            return;
        }
        let request = Get15118EvCertificateRequest {
            iso15118_schema_version: schema_version.unwrap_or_else(|| DEFAULT_SCHEMA.to_owned()),
            action,
            exi_request,
            maximum_contract_certificate_chains: max_chains,
            prioritized_emaids: None,
            custom_data: None,
        };
        self.send_ev_certificate(request, 1, reply);
    }

    fn send_ev_certificate(
        &mut self,
        request: Get15118EvCertificateRequest,
        round: u32,
        reply: Reply2,
    ) {
        self.call::<Get15118EvCertificate>(
            Origin2::Station,
            &request.clone(),
            move |actor, result| {
                let again = request;
                // Only an ISO 15118-20 request carries `maximumContractCertificateChains`.
                let iso_15118_20 = again.maximum_contract_certificate_chains.is_some();
                match result {
                    Ok(response) => {
                        let remaining = response.remaining_contracts.unwrap_or(0);
                        if actor.protocol() == Protocol::V21
                            && iso_15118_20
                            && response.status == Iso15118EvCertificateStatus::Accepted
                            && remaining > 0
                            && round < MAX_CONTRACT_ROUNDS
                        {
                            actor.log(
                                LogLevel::Info,
                                format!("{remaining} contract certificate(s) left; asking again"),
                            );
                            actor.send_ev_certificate(again, round + 1, reply);
                            return;
                        }
                        let payload = serde_json::to_value(&response).unwrap_or_default();
                        let _ = reply.send(Ok(Outcome2::Response { payload }));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(call_failure(error)));
                    }
                }
            },
        );
    }
}
