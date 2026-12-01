//! `CertificateSigned` (A02, A03), `InstallCertificate` (M05), `DeleteCertificate` (M04) and
//! `GetInstalledCertificateIds` (M03).
//!
//! * `InstallCertificate`: a self-signed root of any kind (with
//!   `AdditionalRootCertificateCheck` a new `CSMSRootCertificate` must instead be signed by the
//!   installed one, which stays as the fallback). At most 8 roots (`CertificateEntries`); the
//!   certificate text may have 5500 characters on 2.0.1 and 10000 on 2.1. Invalid or full:
//!   `Rejected` (M05.FR.06, M05.FR.07); already installed: `Accepted` and nothing changes
//!   (M05.FR.17).
//! * `DeleteCertificate`: any root, matched with the hash algorithm of the request, the last
//!   `CSMSRootCertificate` included (the remark of M04). The charging station certificate and the
//!   V2G certificate are `Failed` (M04.FR.06); a sub-CA of the V2G chain removes the chain, its
//!   children included (M04.FR.08).
//! * `GetInstalledCertificateIds`: one entry per root (SHA-256), and for `V2GCertificateChain`
//!   the V2G leaf (the next certificate as its issuer) with its sub-CAs as children (M03.FR.05).
//!   No types means all; `OEMRootCertificate` only on 2.1.

use crate::ocpp::Protocol;
use crate::ocpp::responder::Responder;
use crate::ocpp::v2::messages::{
    CertificateSigned, CertificateSignedRequest, CertificateSignedResponse,
    CertificateSignedStatus, DeleteCertificate, DeleteCertificateRequest,
    DeleteCertificateResponse, DeleteCertificateStatus, GetInstalledCertificateIds,
    GetInstalledCertificateIdsRequest, GetInstalledCertificateIdsResponse,
    GetInstalledCertificateStatus, InstallCertificate, InstallCertificateRequest,
    InstallCertificateResponse, InstallCertificateStatus, InstallCertificateUse,
};
use crate::ocpp::v2::types::{CertificateHashDataChain, GetCertificateIdUse, StatusInfo, WireEnum};
use crate::pki::root_store::{InstallRejection, RootDelete, RootInstall};
use crate::station::LogLevel;
use crate::station2::actor::Station2Actor;
use crate::station2::certificates::{
    CertificateRequestKind, MAX_ROOTS, chain_hashes, chain_position, hash_from_v2, hash_to_v2,
};
use crate::station2::link::sanitize;

/// Longest `additionalInfo` of a `statusInfo`.
const MAX_INFO_CHARS: usize = 512;
/// Why certificates cannot be handled on this target (the browser build).
const NO_PARSER: &str = "certificates cannot be parsed in this build";

fn status_info(code: &str, info: &str) -> StatusInfo {
    StatusInfo {
        reason_code: code.to_owned(),
        additional_info: Some(sanitize(info).chars().take(MAX_INFO_CHARS).collect()),
        custom_data: None,
    }
}

// ---- CertificateSigned ------------------------------------------------------------------

pub(in crate::station2) fn certificate_signed(
    actor: &mut Station2Actor,
    responder: Responder<CertificateSigned>,
    request: CertificateSignedRequest,
) {
    match actor.check_certificate_signed(&request) {
        Ok(signed) => {
            let kind = signed.kind;
            actor.adopt_signed_chain(signed);
            actor.respond(
                responder,
                CertificateSignedResponse {
                    status: CertificateSignedStatus::Accepted,
                    status_info: None,
                    custom_data: None,
                },
            );
            if kind == CertificateRequestKind::V2g {
                actor.log(
                    LogLevel::Success,
                    "CertificateSigned accepted; the V2G certificate was stored".to_owned(),
                );
                // M06.FR.07: the OCSP status of the new chain.
                actor.request_certificate_status(None);
            } else if actor.uses_tls() {
                actor.log(
                    LogLevel::Success,
                    "CertificateSigned accepted; reconnecting to use the new certificate"
                        .to_owned(),
                );
                actor.schedule_security_reconnect();
            } else {
                actor.log(
                    LogLevel::Success,
                    "CertificateSigned accepted; the certificate is used once the URL is wss"
                        .to_owned(),
                );
            }
        }
        Err(refusal) => {
            if !refusal.unknown_request {
                let why = "CertificateSigned was rejected; no SignCertificate repeat until requested (A02.FR.20)";
                match refusal.kind {
                    Some(kind) => actor.hold_sign_series(kind, why),
                    None => {
                        for kind in [
                            CertificateRequestKind::ChargingStation,
                            CertificateRequestKind::V2g,
                            CertificateRequestKind::Combined,
                        ] {
                            actor.hold_sign_series(kind, why);
                        }
                    }
                }
            }
            actor.log(
                LogLevel::Warn,
                format!("CertificateSigned rejected: {}", sanitize(&refusal.reason)),
            );
            actor.respond(
                responder,
                CertificateSignedResponse {
                    status: CertificateSignedStatus::Rejected,
                    status_info: Some(status_info(refusal.code, &refusal.reason)),
                    custom_data: None,
                },
            );
            if !refusal.unknown_request {
                // A02.FR.07
                actor.raise_security_event_with(
                    "InvalidChargingStationCertificate",
                    Some(&refusal.reason),
                );
            }
        }
    }
}

// ---- InstallCertificate -----------------------------------------------------------------

pub(in crate::station2) fn install_certificate(
    actor: &mut Station2Actor,
    responder: Responder<InstallCertificate>,
    request: InstallCertificateRequest,
) {
    let max_len = if actor.protocol() == Protocol::V21 {
        10_000
    } else {
        5_500
    };
    let arcc = actor
        .config
        .additional_root_certificate_check
        .then_some(InstallCertificateUse::CsmsRootCertificate);
    let kind = request.certificate_type;
    let now = actor.clock.now_utc();
    let result =
        actor
            .certs
            .store
            .roots
            .install(kind, &request.certificate, now, MAX_ROOTS, max_len, arcc);
    let (status, status_info) = match result {
        RootInstall::Installed => {
            actor.log(LogLevel::Success, format!("{} installed", kind.as_str()));
            actor.certificates_changed();
            (InstallCertificateStatus::Accepted, None)
        }
        RootInstall::AlreadyInstalled => {
            actor.log(
                LogLevel::Info,
                format!("{} is installed already", kind.as_str()),
            );
            (InstallCertificateStatus::Accepted, None)
        }
        RootInstall::Rejected(why) => {
            actor.log(LogLevel::Warn, format!("{} rejected: {why}", kind.as_str()));
            let code = match why {
                InstallRejection::TooLong => "TooLargeElement",
                InstallRejection::StoreFull => "OutOfStorage",
                _ => "InvalidCertificate",
            };
            (
                InstallCertificateStatus::Rejected,
                Some(status_info(code, &why.to_string())),
            )
        }
        RootInstall::Unsupported => (
            InstallCertificateStatus::Failed,
            Some(status_info("InternalError", NO_PARSER)),
        ),
    };
    actor.respond(
        responder,
        InstallCertificateResponse {
            status,
            status_info,
            custom_data: None,
        },
    );
}

// ---- DeleteCertificate ------------------------------------------------------------------

pub(in crate::station2) fn delete_certificate(
    actor: &mut Station2Actor,
    responder: Responder<DeleteCertificate>,
    request: DeleteCertificateRequest,
) {
    let wanted = hash_from_v2(&request.certificate_hash_data);
    let store = &actor.certs.store;
    let is_leaf = |chain: Option<&String>| {
        chain.is_some_and(|chain| chain_position(chain, &wanted) == Some(0))
    };
    let (status, info) = if is_leaf(store.charging_station_chain.as_ref())
        || is_leaf(store.previous_charging_station_chain.as_ref())
    {
        (
            DeleteCertificateStatus::Failed,
            Some(status_info(
                "NotSupported",
                "the charging station certificate cannot be deleted (M04.FR.06)",
            )),
        )
    } else if let Some(position) = store
        .v2g_chain
        .as_ref()
        .and_then(|chain| chain_position(chain, &wanted))
    {
        if position == 0 {
            (
                DeleteCertificateStatus::Failed,
                Some(status_info(
                    "NotSupported",
                    "the V2G certificate is replaced through CertificateSigned",
                )),
            )
        } else {
            actor.certs.store.v2g_chain = None;
            actor.certs.store.ocsp.clear();
            actor.certs.keys.v2g = None;
            actor.log(
                LogLevel::Info,
                "a V2G sub-CA certificate was deleted with the V2G chain below it".to_owned(),
            );
            actor.certificates_changed();
            (DeleteCertificateStatus::Accepted, None)
        }
    } else {
        match actor.certs.store.roots.delete(&wanted, None) {
            RootDelete::Deleted(kind) => {
                actor.log(LogLevel::Info, format!("{} deleted", kind.as_str()));
                actor.certificates_changed();
                (DeleteCertificateStatus::Accepted, None)
            }
            RootDelete::NotFound => (DeleteCertificateStatus::NotFound, None),
            RootDelete::KeptLast => (DeleteCertificateStatus::Failed, None),
            RootDelete::Unsupported => (
                DeleteCertificateStatus::Failed,
                Some(status_info("InternalError", NO_PARSER)),
            ),
        }
    };
    actor.respond(
        responder,
        DeleteCertificateResponse {
            status,
            status_info: info,
            custom_data: None,
        },
    );
}

// ---- GetInstalledCertificateIds ---------------------------------------------------------

/// The root kind of a `GetCertificateIdUse` (none for the V2G chain).
fn root_kind(kind: GetCertificateIdUse) -> Option<InstallCertificateUse> {
    match kind {
        GetCertificateIdUse::V2gRootCertificate => Some(InstallCertificateUse::V2gRootCertificate),
        GetCertificateIdUse::MoRootCertificate => Some(InstallCertificateUse::MoRootCertificate),
        GetCertificateIdUse::CsmsRootCertificate => {
            Some(InstallCertificateUse::CsmsRootCertificate)
        }
        GetCertificateIdUse::ManufacturerRootCertificate => {
            Some(InstallCertificateUse::ManufacturerRootCertificate)
        }
        GetCertificateIdUse::OemRootCertificate => Some(InstallCertificateUse::OemRootCertificate),
        GetCertificateIdUse::V2gCertificateChain => None,
    }
}

pub(in crate::station2) fn get_installed_certificate_ids(
    actor: &mut Station2Actor,
    responder: Responder<GetInstalledCertificateIds>,
    request: GetInstalledCertificateIdsRequest,
) {
    let v21 = actor.protocol() == Protocol::V21;
    let mut types = request.certificate_type.unwrap_or_default();
    if types.is_empty() {
        types = GetCertificateIdUse::ALL.to_vec();
    }
    // A state file shared with a 2.1 station may hold OEM roots; 2.0.1 has no such type.
    types.retain(|kind| v21 || *kind != GetCertificateIdUse::OemRootCertificate);
    let mut entries = Vec::new();
    for certificate_type in types {
        if let Some(kind) = root_kind(certificate_type) {
            entries.extend(actor.certs.store.roots.ids(kind).into_iter().map(|hash| {
                CertificateHashDataChain {
                    certificate_type,
                    certificate_hash_data: hash_to_v2(&hash),
                    child_certificate_hash_data: None,
                    custom_data: None,
                }
            }));
        } else if let Some(chain) = &actor.certs.store.v2g_chain {
            let mut hashes = chain_hashes(chain).into_iter();
            if let Some(leaf) = hashes.next() {
                let children: Vec<_> = hashes.take(4).map(|hash| hash_to_v2(&hash)).collect();
                entries.push(CertificateHashDataChain {
                    certificate_type,
                    certificate_hash_data: hash_to_v2(&leaf),
                    child_certificate_hash_data: (!children.is_empty()).then_some(children),
                    custom_data: None,
                });
            }
        }
    }
    let status = if entries.is_empty() {
        GetInstalledCertificateStatus::NotFound
    } else {
        GetInstalledCertificateStatus::Accepted
    };
    actor.respond(
        responder,
        GetInstalledCertificateIdsResponse {
            status,
            status_info: None,
            certificate_hash_data_chain: (!entries.is_empty()).then_some(entries),
            custom_data: None,
        },
    );
}
