//! Per-station protocol state, derived from the CALLs the engine answers.
//!
//! The engine does not interpret anything the station says beyond this read model: it
//! deserialises the CALLs it answered with a result into the typed messages of
//! `kirby-ocpp-core` and folds them into a [`StationState`]. A payload that does not
//! deserialise is answered as before but leaves the state untouched. CALLs answered with a
//! CALLERROR (a fault or an unsupported action) are not tracked either.
//!
//! The state is plain data: cheap to clone (bounded, see [`CsmsConfig::transaction_history_cap`]),
//! `Serialize` for JSON output and `PartialEq` only (meter readings are `f64`).
//!
//! [`CsmsConfig::transaction_history_cap`]: crate::CsmsConfig::transaction_history_cap

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::messages::{
    BootNotificationRequest, BootNotificationResponse, CertificateHashData,
    DiagnosticsStatusNotificationRequest, FirmwareStatusNotificationRequest,
    GetInstalledCertificateIdsRequest, GetInstalledCertificateIdsResponse,
    GetInstalledCertificateStatus, LogStatusNotificationRequest, MAX_CERTIFICATE_LEN,
    MAX_SECURITY_EVENT_TECH_INFO_LEN, MAX_SECURITY_EVENT_TYPE_LEN, MeterValuesRequest,
    SecurityEventNotificationRequest, SignCertificateRequest, SignedFirmwareStatus,
    SignedFirmwareStatusNotificationRequest, StartTransactionRequest, StartTransactionResponse,
    StatusNotificationRequest, StopTransactionRequest, UploadLogStatus,
};
use kirby_ocpp_core::ocpp::types::{
    AuthorizationStatus, ChargePointErrorCode, ConnectorStatus, DiagnosticsStatus, FirmwareStatus,
    Measurand, RegistrationStatus, StopReason, UnitOfMeasure,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::signing::SignRequest;
use crate::state201::{DecodedCall201, StationState2, TxCost, TxLimit};

/// Most connector ids (including 0) tracked per station; reports for further ids are ignored.
pub const MAX_CONNECTORS: usize = 1024;
/// Most simultaneously active transactions tracked per station; beyond it the oldest active
/// one is dropped (a station that starts transactions and never stops them).
pub const MAX_ACTIVE_TRANSACTIONS: usize = 256;
/// Most security events kept per station (oldest dropped first).
pub const MAX_SECURITY_EVENTS: usize = 100;
/// Most certificate hashes kept per `GetInstalledCertificateIds` answer; further ones are cut.
pub const MAX_INSTALLED_CERTIFICATES: usize = 64;
/// Schema limits of `CertificateHashDataType` fields (hex characters).
const MAX_HASH_LEN: usize = 128;
const MAX_SERIAL_LEN: usize = 40;
/// Longest station-supplied free text kept (the longest string in the 1.6 schemas).
const MAX_TEXT_LEN: usize = 255;

/// What the engine knows about one station's protocol state. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StationState {
    /// The last `BootNotification` and our answer; `None` before the first boot.
    pub boot: Option<BootInfo>,
    /// Connector id (0 is the charge point itself) to its last `StatusNotification`.
    pub connectors: BTreeMap<u32, ConnectorState>,
    /// Transactions, oldest first: every active one plus at most
    /// `transaction_history_cap` stopped ones.
    pub transactions: Vec<TransactionRecord>,
    /// When we last answered a `Heartbeat` (our clock).
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Last `DiagnosticsStatusNotification`.
    pub diagnostics_status: Option<Reported<DiagnosticsStatus>>,
    /// Last `FirmwareStatusNotification`.
    pub firmware_status: Option<Reported<FirmwareStatus>>,
    /// CSMS-originated calls to this station that ended in a CALLERROR or a timeout.
    pub failed_calls: u64,
    /// `StopTransaction`s for a transaction id that has no active transaction here. They
    /// are counted, not recorded.
    pub unknown_stops: u64,
    /// The last [`MAX_SECURITY_EVENTS`] `SecurityEventNotification`s, oldest first.
    pub security_events: VecDeque<SecurityEventRecord>,
    /// All `SecurityEventNotification`s answered with a result, including dropped ones.
    pub security_events_total: u64,
    /// Last `LogStatusNotification`.
    pub log_status: Option<LogReport>,
    /// Last `SignedFirmwareStatusNotification`.
    pub signed_firmware_status: Option<SignedFirmwareReport>,
    /// The CSR of the last `SignCertificate` we answered.
    pub certificate_request: Option<CertificateRequest>,
    /// The last answered `GetInstalledCertificateIds` per `certificateType` (the request's
    /// filter, as on the wire, e.g. `CentralSystemRootCertificate`).
    pub installed_certificates: BTreeMap<String, InstalledCertificates>,
    /// The OCPP 2.x read model (EVSEs, transactions, meter readings) of a 2.0.1 or 2.1
    /// station; its `protocol` names which. `None` (`null` in the JSON) for a 1.6 station and
    /// for a 2.x station that has not sent a message the fold reads yet. Interpret `state` by
    /// the station's protocol: the shared fields above are filled for both.
    #[serde(default)]
    pub v2: Option<Box<StationState2>>,
    /// 2.1 `NotifyPriorityCharging` notices for transactions not seen yet, oldest first.
    #[serde(skip)]
    pub pending_priority: VecDeque<(String, bool)>,
    /// A new request reused the latest report's ID. Keep the report until the next part arrives.
    #[serde(skip)]
    pub report_superseded: bool,
}

/// An answered `GetInstalledCertificateIds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledCertificates {
    /// The `status` the station answered.
    pub status: GetInstalledCertificateStatus,
    /// At most [`MAX_INSTALLED_CERTIFICATES`] entries; empty when the station sent none.
    pub certificates: Vec<CertificateHashData>,
    /// How many entries the station sent (more than `certificates` if they were cut).
    pub total: usize,
    /// Our clock.
    pub at: DateTime<Utc>,
}

/// One `SecurityEventNotification`. Text fields are cut to the schema's length limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecurityEventRecord {
    pub event_type: String,
    /// The timestamp the station put in the message.
    pub timestamp: DateTime<Utc>,
    pub tech_info: Option<String>,
    /// Our clock.
    pub received_at: DateTime<Utc>,
}

/// The last `LogStatusNotification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogReport {
    pub status: UploadLogStatus,
    pub request_id: Option<i32>,
    /// Our clock.
    pub at: DateTime<Utc>,
}

/// The last `SignedFirmwareStatusNotification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignedFirmwareReport {
    pub status: SignedFirmwareStatus,
    pub request_id: Option<i32>,
    /// Our clock.
    pub at: DateTime<Utc>,
}

/// The last `SignCertificate` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CertificateRequest {
    /// The PKCS#10 CSR (PEM), cut to the schema's length limit.
    pub csr: String,
    /// Our clock.
    pub received_at: DateTime<Utc>,
    /// OCPP 2.x `certificateType` as sent (`ChargingStationCertificate`, `V2GCertificate`,
    /// ...); `None` (`null`) in 1.6 and when the station sent none.
    pub certificate_type: Option<String>,
    /// OCPP 2.1 `requestId`; `None` (`null`) otherwise.
    pub request_id: Option<i32>,
}

/// Longest `certificateType` kept (the longest value of the 2.1 enum has 26 characters).
const MAX_CERTIFICATE_TYPE_LEN: usize = 32;

impl CertificateRequest {
    pub(crate) fn from_request(request: SignRequest, now: DateTime<Utc>) -> Self {
        Self {
            csr: truncate(request.csr, MAX_CERTIFICATE_LEN),
            received_at: now,
            certificate_type: request
                .certificate_type
                .map(|kind| truncate(kind, MAX_CERTIFICATE_TYPE_LEN)),
            request_id: request.request_id,
        }
    }

    /// The request in the form the signing reads.
    pub(crate) fn sign_request(&self) -> SignRequest {
        SignRequest {
            csr: self.csr.clone(),
            certificate_type: self.certificate_type.clone(),
            request_id: self.request_id,
        }
    }
}

/// A status the station reported, with the time we received it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reported<T> {
    pub status: T,
    /// Our clock.
    pub at: DateTime<Utc>,
}

/// `BootNotification` fields as sent, plus our answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootInfo {
    pub vendor: String,
    pub model: String,
    pub charge_point_serial_number: Option<String>,
    pub charge_box_serial_number: Option<String>,
    pub firmware_version: Option<String>,
    pub iccid: Option<String>,
    pub imsi: Option<String>,
    pub meter_type: Option<String>,
    pub meter_serial_number: Option<String>,
    /// When the boot arrived (our clock).
    pub booted_at: DateTime<Utc>,
    /// The registration status we answered (`None` if the answer was not a valid
    /// `BootNotification.conf`, e.g. a custom responder).
    pub registration: Option<RegistrationStatus>,
    /// The `interval` we answered, seconds.
    pub interval: Option<i32>,
}

/// One connector's last `StatusNotification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectorState {
    pub status: ConnectorStatus,
    pub error_code: ChargePointErrorCode,
    pub info: Option<String>,
    pub vendor_id: Option<String>,
    pub vendor_error_code: Option<String>,
    /// The timestamp the station put in the message, if any.
    pub timestamp: Option<DateTime<Utc>>,
    /// When we received it (our clock).
    pub received_at: DateTime<Utc>,
}

/// Whether a transaction is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionStatus {
    Active,
    Stopped,
}

/// Why the engine took a transaction for ended although the station has not reported its
/// end (yet): a later report of the end completes the record and clears this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InferredStop {
    /// Another transaction started on the same connector (OCPP 1.6) or EVSE (OCPP 2.x),
    /// which holds one transaction at a time.
    NewTransaction,
    /// The connector reported `Available` (OCPP 1.6: no transaction runs on it).
    Available,
}

/// One transaction, from `StartTransaction` to `StopTransaction`.
///
/// Ids come from the engine's allocator. With the default `Fixed` policy several
/// transactions share an id; a stop or a meter reading then applies to the most recent
/// active one with that id.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransactionRecord {
    /// The id we answered in `StartTransaction.conf`.
    pub id: i32,
    pub connector: u32,
    pub id_tag: String,
    /// The `idTagInfo.status` we answered. A transaction stays `Active` even if it is not
    /// `Accepted`, until the station stops it.
    pub id_tag_status: AuthorizationStatus,
    pub meter_start: i64,
    /// The station's timestamp.
    pub started_at: DateTime<Utc>,
    pub status: TransactionStatus,
    pub meter_stop: Option<i64>,
    /// The station's timestamp; for an inferred stop the time of the message that implied it
    /// (our clock when that message carries none).
    pub stopped_at: Option<DateTime<Utc>>,
    /// `None` while active, or when the station sent no reason.
    pub stop_reason: Option<StopReason>,
    /// Latest `Energy.Active.Import.Register` from `MeterValues`, Wh.
    pub energy_wh: Option<f64>,
    /// Latest `Power.Active.Import` from `MeterValues`, W; `None` once stopped and while the
    /// station is offline.
    pub power_w: Option<f64>,
    /// The station's timestamp of the latest `MeterValues` entry that updated this record.
    pub last_meter_at: Option<DateTime<Utc>>,
    /// Set when the engine took the transaction for stopped without a `StopTransaction`.
    pub inferred_stop: Option<InferredStop>,
}

/// A transaction id: an integer in OCPP 1.6, a string in 2.0.1. Serializes as the bare
/// number or string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(untagged)]
pub enum TransactionId {
    Number(i32),
    Text(String),
}

impl std::fmt::Display for TransactionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(id) => write!(f, "{id}"),
            Self::Text(id) => f.write_str(id),
        }
    }
}

/// A running transaction, protocol-neutral.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActiveTransaction {
    pub id: TransactionId,
    /// `None` while a 2.0.1 transaction has not reported a connector.
    pub connector: Option<u32>,
    /// OCPP 2.0.1 only.
    pub evse: Option<u32>,
}

/// One transaction as listed to clients, protocol-neutral.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransactionRow {
    pub id: TransactionId,
    /// `None` while a 2.0.1 transaction has not reported a connector.
    pub connector: Option<u32>,
    pub id_tag: Option<String>,
    /// The authorization status we answered, as on the wire.
    pub id_tag_status: Option<String>,
    /// Register reading at the start, Wh. `None` in 2.0.1 when the station sent no
    /// `Transaction.Begin` sample.
    pub meter_start: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub status: TransactionStatus,
    pub meter_stop: Option<i64>,
    pub stopped_at: Option<DateTime<Utc>>,
    /// The stop reason as on the wire.
    pub stop_reason: Option<String>,
    pub energy_wh: Option<f64>,
    pub power_w: Option<f64>,
    pub last_meter_at: Option<DateTime<Utc>>,
    /// OCPP 2.0.1 only.
    pub evse: Option<u32>,
    pub tariff_id: Option<String>,
    pub transaction_limit: Option<TxLimit>,
    pub cost: Option<TxCost>,
    pub priority_charging: bool,
    /// Set when the engine took the transaction for stopped without a report of its end.
    pub inferred_stop: Option<InferredStop>,
}

impl From<&TransactionRecord> for TransactionRow {
    fn from(tx: &TransactionRecord) -> Self {
        Self {
            id: TransactionId::Number(tx.id),
            connector: Some(tx.connector),
            id_tag: Some(tx.id_tag.clone()),
            id_tag_status: wire_name(&tx.id_tag_status),
            meter_start: Some(tx.meter_start),
            started_at: tx.started_at,
            status: tx.status,
            meter_stop: tx.meter_stop,
            stopped_at: tx.stopped_at,
            stop_reason: tx.stop_reason.as_ref().and_then(wire_name),
            energy_wh: tx.energy_wh,
            power_w: tx.power_w,
            last_meter_at: tx.last_meter_at,
            evse: None,
            tariff_id: None,
            transaction_limit: None,
            cost: None,
            priority_charging: false,
            inferred_stop: tx.inferred_stop,
        }
    }
}

/// The wire spelling of a string enum.
fn wire_name<T: Serialize>(value: &T) -> Option<String> {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => Some(name),
        _ => None,
    }
}

/// Protocol-neutral views over the 1.6 vectors and the 2.0.1 side state.
impl StationState {
    /// `(vendor, model)` of the last boot.
    pub fn vendor_model(&self) -> Option<(&str, &str)> {
        let boot = self.boot.as_ref()?;
        Some((boot.vendor.as_str(), boot.model.as_str()))
    }

    /// Connector key to status name. Keys are the decimal connector id in 1.6 and
    /// `"<evse>/<connector>"` in 2.0.1; treat them as opaque.
    pub fn connector_statuses(&self) -> BTreeMap<String, String> {
        let mut statuses: BTreeMap<String, String> = self
            .connectors
            .iter()
            .map(|(id, connector)| {
                (
                    id.to_string(),
                    wire_name(&connector.status).unwrap_or_default(),
                )
            })
            .collect();
        if let Some(v2) = &self.v2 {
            statuses.extend(v2.connector_statuses());
        }
        statuses
    }

    /// The running transactions, oldest first.
    pub fn active_transactions(&self) -> Vec<ActiveTransaction> {
        let legacy = self
            .transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .map(|tx| ActiveTransaction {
                id: TransactionId::Number(tx.id),
                connector: Some(tx.connector),
                evse: None,
            });
        legacy
            .chain(self.v2.iter().flat_map(|v2| v2.active_transactions()))
            .collect()
    }

    /// How many transactions are running.
    pub fn active_transaction_count(&self) -> usize {
        let legacy = self
            .transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .count();
        legacy + self.v2.as_ref().map_or(0, |v2| v2.active_count())
    }

    /// Every tracked transaction, oldest first.
    pub fn transaction_rows(&self) -> Vec<TransactionRow> {
        self.transactions
            .iter()
            .map(TransactionRow::from)
            .chain(self.v2.iter().flat_map(|v2| v2.rows()))
            .collect()
    }
}

/// The part of an answered CALL needed by the state fold.
pub(crate) enum DecodedCall {
    Boot(
        Box<BootNotificationRequest>,
        Option<BootNotificationResponse>,
    ),
    Heartbeat,
    Status(StatusNotificationRequest),
    Start(StartTransactionRequest, StartTransactionResponse),
    Stop(StopTransactionRequest),
    Meter(MeterValuesRequest),
    Diagnostics(DiagnosticsStatusNotificationRequest),
    Firmware(FirmwareStatusNotificationRequest),
    SecurityEvent(SecurityEventNotificationRequest),
    Log(LogStatusNotificationRequest),
    SignedFirmware(SignedFirmwareStatusNotificationRequest),
    SignCertificate(SignCertificateRequest),
    /// An OCPP 2.0.1 or 2.1 call, with the protocol it came in on.
    V2(Protocol, DecodedCall201),
}

impl DecodedCall {
    pub(crate) fn decode(
        protocol: Protocol,
        action: &str,
        request: &Value,
        response: &Value,
    ) -> Option<Self> {
        match protocol {
            Protocol::V16 => {}
            Protocol::V201 | Protocol::V21 => {
                return DecodedCall201::decode(protocol, action, request, response)
                    .map(|call| Self::V2(protocol, call));
            }
            _ => return None,
        }
        Some(match action {
            "BootNotification" => {
                Self::Boot(Box::new(decode_payload(request)?), decode_payload(response))
            }
            "Heartbeat" => Self::Heartbeat,
            "StatusNotification" => Self::Status(decode_payload(request)?),
            "StartTransaction" => Self::Start(decode_payload(request)?, decode_payload(response)?),
            "StopTransaction" => Self::Stop(decode_payload(request)?),
            "MeterValues" => Self::Meter(decode_payload(request)?),
            "DiagnosticsStatusNotification" => Self::Diagnostics(decode_payload(request)?),
            "FirmwareStatusNotification" => Self::Firmware(decode_payload(request)?),
            "SecurityEventNotification" => Self::SecurityEvent(decode_payload(request)?),
            "LogStatusNotification" => Self::Log(decode_payload(request)?),
            "SignedFirmwareStatusNotification" => Self::SignedFirmware(decode_payload(request)?),
            "SignCertificate" => Self::SignCertificate(decode_payload(request)?),
            _ => return None,
        })
    }
}

/// Cuts the fields of a certificate hash to the schema limits.
pub(crate) fn cut_hash(mut hash: CertificateHashData) -> CertificateHashData {
    hash.issuer_name_hash = truncate(hash.issuer_name_hash, MAX_HASH_LEN);
    hash.issuer_key_hash = truncate(hash.issuer_key_hash, MAX_HASH_LEN);
    hash.serial_number = truncate(hash.serial_number, MAX_SERIAL_LEN);
    hash
}

pub(crate) fn decode_payload<'de, T: Deserialize<'de>>(payload: &'de Value) -> Option<T> {
    #[cfg(test)]
    crate::server::count_locked_bytes(|| payload.to_string().len());
    T::deserialize(payload).ok()
}

impl StationState {
    #[cfg(test)]
    pub(crate) fn apply(
        &mut self,
        action: &str,
        request: &Value,
        response: &Value,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        DecodedCall::decode(Protocol::V16, action, request, response)
            .is_some_and(|call| self.apply_decoded(call, now, history_cap))
    }

    /// Folds an answered CALL into the state and returns whether the state changed.
    pub(crate) fn apply_decoded(
        &mut self,
        call: DecodedCall,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        match call {
            // A boot ends no transaction: many stations boot again on every reconnect and
            // keep charging; their status reports after the boot tell what still runs.
            DecodedCall::Boot(req, res) => self.on_boot(*req, res, now),
            DecodedCall::Heartbeat => {
                // Recorded silently: a heartbeat is no state change worth an event (the
                // frame event already tells subscribers), and they come constantly.
                self.last_heartbeat_at = Some(now);
                return false;
            }
            DecodedCall::Status(req) => return self.on_status(req, now, history_cap),
            DecodedCall::Start(req, res) => self.on_start(&req, &res, history_cap),
            DecodedCall::Stop(req) => self.on_stop(&req, history_cap),
            DecodedCall::Meter(req) => return self.on_meter(&req).is_some(),
            DecodedCall::Diagnostics(req) => {
                self.diagnostics_status = Some(Reported {
                    status: req.status,
                    at: now,
                });
            }
            DecodedCall::Firmware(req) => {
                self.firmware_status = Some(Reported {
                    status: req.status,
                    at: now,
                });
            }
            DecodedCall::SecurityEvent(req) => self.on_security_event(req, now),
            DecodedCall::Log(req) => {
                self.log_status = Some(LogReport {
                    status: req.status,
                    request_id: req.request_id,
                    at: now,
                });
            }
            DecodedCall::SignedFirmware(req) => {
                self.signed_firmware_status = Some(SignedFirmwareReport {
                    status: req.status,
                    request_id: req.request_id,
                    at: now,
                });
            }
            DecodedCall::SignCertificate(req) => {
                let request = SignRequest {
                    csr: req.csr,
                    certificate_type: None,
                    request_id: None,
                };
                self.certificate_request = Some(CertificateRequest::from_request(request, now));
            }
            DecodedCall::V2(protocol, call) => {
                return self.apply_decoded_v2(protocol, call, now, history_cap);
            }
        }
        true
    }

    /// Whether the caller keeps the request to fold the result. The session tracks
    /// report requests separately so their answers take effect in wire order.
    pub(crate) fn folds_result(action: &str) -> bool {
        matches!(
            action,
            "GetInstalledCertificateIds" | "AdjustPeriodicEventStream"
        )
    }

    /// Only the request ID is needed to tell two reports apart.
    pub(crate) fn report_request_id(
        protocol: Protocol,
        action: &str,
        request: &Value,
    ) -> Option<i32> {
        match (protocol, action) {
            (Protocol::V201 | Protocol::V21, "GetReport" | "GetBaseReport") => {
                i32::try_from(request.get("requestId")?.as_i64()?).ok()
            }
            _ => None,
        }
    }

    /// Folds the answer of a CSMS-originated CALL. Returns whether the visible state changed.
    pub(crate) fn apply_result(
        &mut self,
        protocol: Protocol,
        action: &str,
        request: &Value,
        response: &Value,
        now: DateTime<Utc>,
    ) -> bool {
        if let Some(id) = Self::report_request_id(protocol, action, request) {
            if response.get("status").and_then(Value::as_str) == Some("Accepted")
                && self
                    .v2
                    .as_ref()
                    .and_then(|v2| v2.last_report.as_ref())
                    .is_some_and(|report| report.tbc && report.request_id == id)
            {
                self.report_superseded = true;
            }
            return false;
        }
        match (protocol, action) {
            (Protocol::V16, "GetInstalledCertificateIds") => {
                self.on_installed_certificates(request, response, now)
            }
            (Protocol::V201 | Protocol::V21, "GetInstalledCertificateIds") => {
                self.v2_installed_certificates(protocol, request, response, now)
            }
            (Protocol::V21, "AdjustPeriodicEventStream") => self
                .v2
                .as_deref_mut()
                .and_then(|v2| v2.v21.adjust_stream(request, response)),
            _ => None,
        }
        .is_some()
    }

    fn on_installed_certificates(
        &mut self,
        request: &Value,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Option<()> {
        let req = GetInstalledCertificateIdsRequest::deserialize(request).ok()?;
        let res = GetInstalledCertificateIdsResponse::deserialize(response).ok()?;
        let key = serde_json::to_value(req.certificate_type)
            .ok()?
            .as_str()?
            .to_owned();
        let sent = res.certificate_hash_data.unwrap_or_default();
        let total = sent.len();
        let certificates = sent
            .into_iter()
            .take(MAX_INSTALLED_CERTIFICATES)
            .map(cut_hash)
            .collect();
        self.installed_certificates.insert(
            key,
            InstalledCertificates {
                status: res.status,
                certificates,
                total,
                at: now,
            },
        );
        Some(())
    }

    fn on_security_event(&mut self, req: SecurityEventNotificationRequest, now: DateTime<Utc>) {
        self.security_events.push_back(SecurityEventRecord {
            event_type: truncate(req.event_type, MAX_SECURITY_EVENT_TYPE_LEN),
            timestamp: req.timestamp,
            tech_info: req
                .tech_info
                .map(|text| truncate(text, MAX_SECURITY_EVENT_TECH_INFO_LEN)),
            received_at: now,
        });
        while self.security_events.len() > MAX_SECURITY_EVENTS {
            self.security_events.pop_front();
        }
        self.security_events_total += 1;
    }

    fn on_boot(
        &mut self,
        req: BootNotificationRequest,
        res: Option<BootNotificationResponse>,
        now: DateTime<Utc>,
    ) {
        let text = |value: Option<String>| value.map(|text| truncate(text, MAX_TEXT_LEN));
        self.boot = Some(BootInfo {
            vendor: truncate(req.charge_point_vendor, MAX_TEXT_LEN),
            model: truncate(req.charge_point_model, MAX_TEXT_LEN),
            charge_point_serial_number: text(req.charge_point_serial_number),
            charge_box_serial_number: text(req.charge_box_serial_number),
            firmware_version: text(req.firmware_version),
            iccid: text(req.iccid),
            imsi: text(req.imsi),
            meter_type: text(req.meter_type),
            meter_serial_number: text(req.meter_serial_number),
            booted_at: now,
            registration: res.as_ref().map(|res| res.status),
            interval: res.map(|res| res.interval),
        });
    }

    fn on_status(
        &mut self,
        req: StatusNotificationRequest,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        let id = req.connector_id.get();
        if !self.connectors.contains_key(&id) && self.connectors.len() >= MAX_CONNECTORS {
            return false;
        }
        // An available connector runs no transaction (connector 0 is the charge point).
        if id > 0 && req.status == ConnectorStatus::Available {
            let at = req.timestamp.unwrap_or(now);
            self.infer_stop(id, InferredStop::Available, at, history_cap);
        }
        self.connectors.insert(
            id,
            ConnectorState {
                status: req.status,
                error_code: req.error_code,
                info: req.info.map(|text| truncate(text, MAX_TEXT_LEN)),
                vendor_id: req.vendor_id.map(|text| truncate(text, MAX_TEXT_LEN)),
                vendor_error_code: req
                    .vendor_error_code
                    .map(|text| truncate(text, MAX_TEXT_LEN)),
                timestamp: req.timestamp,
                received_at: now,
            },
        );
        true
    }

    fn on_start(
        &mut self,
        req: &StartTransactionRequest,
        res: &StartTransactionResponse,
        history_cap: usize,
    ) {
        // A connector holds one transaction: one still running there lost its stop.
        let connector = req.connector_id.get();
        self.infer_stop(
            connector,
            InferredStop::NewTransaction,
            req.timestamp,
            history_cap,
        );
        self.transactions.push(TransactionRecord {
            id: res.transaction_id,
            connector: req.connector_id.get(),
            id_tag: req.id_tag.to_string(),
            id_tag_status: res.id_tag_info.status,
            meter_start: req.meter_start,
            started_at: req.timestamp,
            status: TransactionStatus::Active,
            meter_stop: None,
            stopped_at: None,
            stop_reason: None,
            energy_wh: None,
            power_w: None,
            last_meter_at: None,
            inferred_stop: None,
        });
        let active = self
            .transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .count();
        if active > MAX_ACTIVE_TRANSACTIONS
            && let Some(oldest) = self
                .transactions
                .iter()
                .position(|tx| tx.status == TransactionStatus::Active)
        {
            self.transactions.remove(oldest);
        }
    }

    fn on_stop(&mut self, req: &StopTransactionRequest, history_cap: usize) {
        let id = req.transaction_id;
        let Some(index) = self.active_index(id).or_else(|| {
            // A stop the engine inferred earlier: the station's report completes it.
            self.transactions
                .iter()
                .rposition(|tx| tx.id == id && tx.inferred_stop.is_some())
        }) else {
            self.unknown_stops += 1;
            return;
        };
        let Some(tx) = self.transactions.get_mut(index) else {
            return;
        };
        tx.status = TransactionStatus::Stopped;
        tx.meter_stop = Some(req.meter_stop);
        tx.stopped_at = Some(req.timestamp);
        tx.stop_reason = req.reason;
        tx.power_w = None;
        tx.inferred_stop = None;
        self.trim_stopped(history_cap);
    }

    /// Takes the running transactions on `connector` for stopped.
    fn infer_stop(
        &mut self,
        connector: u32,
        cause: InferredStop,
        at: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        let mut changed = false;
        for tx in self
            .transactions
            .iter_mut()
            .filter(|tx| tx.status == TransactionStatus::Active && tx.connector == connector)
        {
            tx.status = TransactionStatus::Stopped;
            tx.stopped_at = Some(at);
            tx.power_w = None;
            tx.inferred_stop = Some(cause);
            changed = true;
        }
        if changed {
            self.trim_stopped(history_cap);
        }
        changed
    }

    /// The station went offline: its last power readings no longer describe anything. Returns
    /// whether a reading was dropped.
    pub(crate) fn went_offline(&mut self) -> bool {
        let mut changed = false;
        for tx in &mut self.transactions {
            changed |= tx.power_w.take().is_some();
        }
        if let Some(v2) = self.v2.as_deref_mut() {
            changed |= v2.forget_power();
        }
        changed
    }

    /// Drops the oldest stopped transactions beyond `history_cap`.
    fn trim_stopped(&mut self, history_cap: usize) {
        let mut stopped = self
            .transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Stopped)
            .count();
        while stopped > history_cap {
            let Some(oldest) = self
                .transactions
                .iter()
                .position(|tx| tx.status == TransactionStatus::Stopped)
            else {
                break;
            };
            self.transactions.remove(oldest);
            stopped -= 1;
        }
    }

    /// `MeterValues` update the active transaction they name; readings without a
    /// transaction id, or for an unknown one, are not tracked.
    fn on_meter(&mut self, req: &MeterValuesRequest) -> Option<()> {
        let tx = self.active_mut(req.transaction_id?)?;
        let mut changed = false;
        for meter in &req.meter_value {
            let mut touched = false;
            for sample in meter.sampled_value.iter().filter(|s| s.phase.is_none()) {
                let Some(value) = sample_value(sample) else {
                    continue;
                };
                match sample
                    .measurand
                    .unwrap_or(Measurand::EnergyActiveImportRegister)
                {
                    Measurand::EnergyActiveImportRegister => {
                        let wh = match sample.unit.unwrap_or(UnitOfMeasure::Wh) {
                            UnitOfMeasure::Wh => value,
                            UnitOfMeasure::KWh => value * 1000.0,
                            _ => continue,
                        };
                        tx.energy_wh = Some(wh);
                        touched = true;
                    }
                    Measurand::PowerActiveImport => {
                        let w = match sample.unit.unwrap_or(UnitOfMeasure::W) {
                            UnitOfMeasure::W => value,
                            UnitOfMeasure::KW => value * 1000.0,
                            _ => continue,
                        };
                        tx.power_w = Some(w);
                        touched = true;
                    }
                    _ => {}
                }
            }
            if touched {
                tx.last_meter_at = Some(meter.timestamp);
                changed = true;
            }
        }
        changed.then_some(())
    }

    fn active_mut(&mut self, id: i32) -> Option<&mut TransactionRecord> {
        let index = self.active_index(id)?;
        self.transactions.get_mut(index)
    }

    /// The position of the most recent active transaction with this id.
    fn active_index(&self, id: i32) -> Option<usize> {
        self.transactions
            .iter()
            .rposition(|tx| tx.id == id && tx.status == TransactionStatus::Active)
    }
}

/// Cuts `text` to at most `max` characters.
fn truncate(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        text.chars().take(max).collect()
    }
}

/// A raw numeric sample as `f64`; signed data and non-numbers are skipped.
fn sample_value(sample: &kirby_ocpp_core::ocpp::messages::SampledValue) -> Option<f64> {
    if sample.format == Some(kirby_ocpp_core::ocpp::types::ValueFormat::SignedData) {
        return None;
    }
    sample
        .value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    fn start(state: &mut StationState, id: i32) {
        start_on(state, id, 1, 0);
    }

    /// A `StartTransaction` on `connector`, `minute` minutes into a fixed hour.
    fn start_on(state: &mut StationState, id: i32, connector: u32, minute: u32) {
        let req = json!({"connectorId": connector, "idTag": "T", "meterStart": 10,
            "timestamp": format!("2026-01-01T00:{minute:02}:00.000Z")});
        let res = json!({"transactionId": id, "idTagInfo": {"status": "Accepted"}});
        assert!(state.apply("StartTransaction", &req, &res, now(), 2));
    }

    fn stop(state: &mut StationState, id: i32) {
        let req = json!({"transactionId": id, "meterStop": 99,
            "timestamp": "2026-01-01T01:00:00.000Z", "reason": "Remote"});
        assert!(state.apply("StopTransaction", &req, &json!({}), now(), 2));
    }

    fn power(state: &mut StationState, id: i32, watts: u32) {
        let req = json!({"connectorId": 1, "transactionId": id, "meterValue": [{
            "timestamp": "2026-01-01T00:30:00.000Z",
            "sampledValue": [{"value": watts.to_string(), "measurand": "Power.Active.Import"}]}]});
        assert!(state.apply("MeterValues", &req, &json!({}), now(), 2));
    }

    fn status(state: &mut StationState, connector: u32, status: &str) -> bool {
        let req = json!({"connectorId": connector, "errorCode": "NoError", "status": status,
            "timestamp": "2026-01-01T00:40:00.000Z"});
        state.apply("StatusNotification", &req, &json!({}), now(), 2)
    }

    fn running(state: &StationState) -> Vec<(i32, u32)> {
        state
            .transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .map(|tx| (tx.id, tx.connector))
            .collect()
    }

    #[test]
    fn a_new_start_on_a_connector_ends_its_running_transaction() {
        let mut state = StationState::default();
        start_on(&mut state, 123, 1, 0);
        power(&mut state, 123, 7200);
        // Another connector may run a transaction with the same (fixed) id.
        start_on(&mut state, 123, 2, 1);
        start_on(&mut state, 123, 1, 2);
        assert_eq!(running(&state), [(123, 2), (123, 1)]);
        let first = &state.transactions[0];
        assert_eq!(first.status, TransactionStatus::Stopped);
        assert_eq!(first.inferred_stop, Some(InferredStop::NewTransaction));
        assert_eq!(
            first.stopped_at,
            Some("2026-01-01T00:02:00Z".parse().unwrap())
        );
        assert_eq!(
            (first.power_w, first.meter_stop, first.stop_reason),
            (None, None, None)
        );
        let row = TransactionRow::from(first);
        assert_eq!(row.inferred_stop, Some(InferredStop::NewTransaction));
        let json = serde_json::to_value(&state.transactions[1]).unwrap();
        assert_eq!(json["inferred_stop"], Value::Null, "always present");
        assert_eq!(
            serde_json::to_value(row).unwrap()["inferred_stop"],
            "new_transaction"
        );
    }

    #[test]
    fn a_boot_ends_no_transaction() {
        // Stations boot again on every reconnect and keep charging.
        let mut state = StationState::default();
        start_on(&mut state, 1, 1, 0);
        start_on(&mut state, 2, 2, 0);
        let boot = json!({"chargePointVendor": "V", "chargePointModel": "M"});
        let answer = json!({"status": "Accepted", "currentTime": "2026-01-01T00:50:00Z",
            "interval": 60});
        assert!(state.apply("BootNotification", &boot, &answer, now(), 10));
        assert_eq!(running(&state), [(1, 1), (2, 2)]);
        assert!(
            state
                .transactions
                .iter()
                .all(|tx| tx.inferred_stop.is_none())
        );
    }

    #[test]
    fn available_ends_the_transaction_of_its_connector_only() {
        let mut state = StationState::default();
        start_on(&mut state, 1, 1, 0);
        start_on(&mut state, 2, 2, 0);
        assert!(status(&mut state, 1, "Charging"));
        assert!(status(&mut state, 0, "Available"));
        assert_eq!(running(&state), [(1, 1), (2, 2)]);
        assert!(status(&mut state, 2, "Available"));
        assert_eq!(running(&state), [(1, 1)]);
        let ended = &state.transactions[1];
        assert_eq!(ended.inferred_stop, Some(InferredStop::Available));
        assert_eq!(
            ended.stopped_at,
            Some("2026-01-01T00:40:00Z".parse().unwrap())
        );
    }

    #[test]
    fn a_late_stop_completes_an_inferred_stop() {
        let mut state = StationState::default();
        start_on(&mut state, 5, 1, 0);
        assert!(status(&mut state, 1, "Available"));
        stop(&mut state, 5);
        assert_eq!(state.unknown_stops, 0);
        let tx = &state.transactions[0];
        assert_eq!(tx.inferred_stop, None, "the station reported the stop");
        assert_eq!(tx.meter_stop, Some(99));
        assert_eq!(tx.stop_reason, Some(StopReason::Remote));
        assert_eq!(tx.stopped_at, Some("2026-01-01T01:00:00Z".parse().unwrap()));
        // A second stop for the id is unknown again.
        stop(&mut state, 5);
        assert_eq!(state.unknown_stops, 1);
    }

    #[test]
    fn going_offline_forgets_the_power_of_running_transactions() {
        let mut state = StationState::default();
        start(&mut state, 1);
        power(&mut state, 1, 7200);
        assert!(state.went_offline());
        assert_eq!(running(&state), [(1, 1)]);
        assert_eq!(state.transactions[0].power_w, None);
        assert!(!state.went_offline(), "nothing left to forget");
    }

    #[test]
    fn history_is_capped_and_active_kept() {
        let mut state = StationState::default();
        start_on(&mut state, 1, 2, 0);
        for id in 2..=5 {
            start(&mut state, id);
            stop(&mut state, id);
        }
        let ids: Vec<i32> = state.transactions.iter().map(|tx| tx.id).collect();
        assert_eq!(ids, [1, 4, 5]);
        assert_eq!(state.transactions[0].status, TransactionStatus::Active);
    }

    #[test]
    fn unknown_stop_is_counted_not_recorded() {
        let mut state = StationState::default();
        stop(&mut state, 7);
        assert_eq!(state.transactions.len(), 0);
        assert_eq!(state.unknown_stops, 1);
    }

    #[test]
    fn meter_values_convert_units_and_skip_junk() {
        let mut state = StationState::default();
        start(&mut state, 3);
        let req = json!({"connectorId": 1, "transactionId": 3, "meterValue": [{
        "timestamp": "2026-01-01T00:10:00.000Z",
        "sampledValue": [
            {"value": "1.5", "unit": "kWh"},
            {"value": "7000", "measurand": "Power.Active.Import", "unit": "W"},
            {"value": "NaN", "measurand": "Power.Active.Import"},
            {"value": "5", "measurand": "Power.Active.Import", "phase": "L1"}
        ]}]});
        assert!(state.apply("MeterValues", &req, &json!({}), now(), 2));
        let tx = &state.transactions[0];
        assert_eq!(tx.energy_wh, Some(1500.0));
        assert_eq!(tx.power_w, Some(7000.0));
        // No transaction id, or an unknown one: nothing changes.
        let other = json!({"connectorId": 1, "transactionId": 4, "meterValue": [{
            "timestamp": "2026-01-01T00:10:00.000Z", "sampledValue": [{"value": "1"}]}]});
        assert!(!state.apply("MeterValues", &other, &json!({}), now(), 2));
        stop(&mut state, 3);
        let tx = &state.transactions[0];
        assert_eq!(tx.power_w, None);
        assert_eq!(tx.energy_wh, Some(1500.0));
        assert_eq!(tx.meter_start, 10);
        assert_eq!(tx.meter_stop, Some(99));
    }

    #[test]
    fn security_reports_are_tracked_and_bounded() {
        let mut state = StationState::default();
        for n in 0..(MAX_SECURITY_EVENTS + 5) {
            let req = json!({"type": "X".repeat(80), "timestamp": "2026-01-01T00:00:00.000Z",
                "techInfo": n.to_string()});
            assert!(state.apply("SecurityEventNotification", &req, &json!({}), now(), 2));
        }
        assert_eq!(state.security_events.len(), MAX_SECURITY_EVENTS);
        assert_eq!(
            state.security_events_total,
            (MAX_SECURITY_EVENTS + 5) as u64
        );
        assert_eq!(
            state.security_events[0].event_type.len(),
            MAX_SECURITY_EVENT_TYPE_LEN
        );
        assert_eq!(state.security_events[0].tech_info.as_deref(), Some("5"));

        let log = json!({"status": "Uploading", "requestId": 4});
        assert!(state.apply("LogStatusNotification", &log, &json!({}), now(), 2));
        assert_eq!(
            state.log_status.as_ref().and_then(|l| l.request_id),
            Some(4)
        );
        let fw = json!({"status": "Downloaded"});
        assert!(state.apply(
            "SignedFirmwareStatusNotification",
            &fw,
            &json!({}),
            now(),
            2
        ));
        assert!(state.signed_firmware_status.is_some());
        let csr = json!({"csr": "C".repeat(MAX_CERTIFICATE_LEN + 10)});
        assert!(state.apply(
            "SignCertificate",
            &csr,
            &json!({"status": "Accepted"}),
            now(),
            2
        ));
        assert_eq!(
            state.certificate_request.as_ref().map(|r| r.csr.len()),
            Some(MAX_CERTIFICATE_LEN)
        );
        // The 2.x fields are always present, null in 1.6.
        let shape = serde_json::to_value(state.certificate_request.as_ref().unwrap()).unwrap();
        let keys: Vec<&str> = shape
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            ["certificate_type", "csr", "received_at", "request_id"]
        );
        assert_eq!(shape["certificate_type"], Value::Null);
        assert_eq!(shape["request_id"], Value::Null);
        // Bad payloads change nothing.
        assert!(!state.apply(
            "LogStatusNotification",
            &json!({"status": 1}),
            &json!({}),
            now(),
            2
        ));
    }

    #[test]
    fn invalid_payload_changes_nothing() {
        let mut state = StationState::default();
        assert!(!state.apply("StatusNotification", &json!({"x": 1}), &json!({}), now(), 2));
        assert_eq!(state, StationState::default());
    }
}
