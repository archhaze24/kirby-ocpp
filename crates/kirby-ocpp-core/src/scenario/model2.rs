//! Scenario steps and `wait_for` conditions for OCPP 2.0.1.
//!
//! The 1.6 grammar in [`super::model`] is typed with 1.6 connectors and idTags; the steps
//! whose parameters differ in 2.0.1 live here. Protocol-neutral steps (`connect`,
//! `disconnect`, `reconnect`, `boot`, `heartbeat`, `sleep`, `expect_call`, `expect_reply`,
//! `manual_action`, `set_time`, `send_raw`, `reply`, `repeat`) reuse the [`Action`](super::Action)
//! variants. A 2.0.1 scenario file is parsed in its own mode and carries these steps as
//! [`Action::V201`](super::Action::V201).
//!
//! The wire shape (key names, defaults) is the contract of 2.0.1 scenario files: EVSE numbers
//! start at 1, tokens are `id_token` plus `type`, and `StopReason` / `ChargingState` use the
//! 2.0.1 names.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::model::{Action, MAX_WAIT_MS, Step, default_timeout_ms, default_wh_delta, static_text};
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{CertificateAction, ConnectorStatus, RegistrationStatus};
use crate::ocpp::v2::types::{ChargingState, IdTokenType, StopReason, WireEnum};
use crate::station2::{BatteryInput, CertificateRequestKind, SettlementOutcome};

fn default_token_type() -> IdTokenType {
    IdTokenType::Iso14443
}

fn default_stop_reason() -> StopReason {
    StopReason::Local
}

fn default_take() -> bool {
    true
}

/// A device-model component as a `set_variable` step names it. The file may also write a
/// bare string for the name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentRef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// The EVSE the component belongs to (EVSE-level components).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evse: Option<u32>,
}

/// A device-model variable as a `set_variable` step names it. The file may also write a bare
/// string for the name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableRef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

/// What a 2.0.1 step does, for the steps whose parameters differ from 1.6.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action2 {
    /// Verify the CSMS selection from a mixed WebSocket protocol offer.
    CheckSubprotocol {},
    /// Simulate an EV plugging in.
    Plug {
        evse: u32,
    },
    Unplug {
        evse: u32,
    },
    EvReady {
        evse: u32,
        ready: bool,
    },
    PlugLoose {
        evse: u32,
    },
    UnplugStation {
        evse: u32,
    },
    /// Simulate an EV driving into the parking bay of the EVSE.
    Park {
        evse: u32,
    },
    /// Simulate the EV leaving the parking bay of the EVSE.
    Unpark {
        evse: u32,
    },
    /// Send `Authorize`. Expects `status = "Accepted"` unless the step says otherwise.
    Authorize {
        id_token: String,
        #[serde(rename = "type", default = "default_token_type")]
        token_type: IdTokenType,
    },
    /// Present a token on an EVSE and start a transaction. Also spelled `start_session`.
    /// Expects `status = "Accepted"` and a started transaction.
    #[serde(alias = "start_session")]
    StartTx {
        evse: u32,
        id_token: String,
        #[serde(rename = "type", default = "default_token_type")]
        token_type: IdTokenType,
    },
    /// Present a token without expecting an outcome (it may also stop a transaction).
    PresentToken {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evse: Option<u32>,
        id_token: String,
        #[serde(rename = "type", default = "default_token_type")]
        token_type: IdTokenType,
    },
    /// Ask for a transaction selection after accepting a master pass (C16.FR.01).
    PresentMasterPass {
        id_token: String,
        #[serde(rename = "type", default = "default_token_type")]
        token_type: IdTokenType,
    },
    /// Select a displayed transaction, all of them (0), or cancel (no EVSE).
    SelectMasterPass {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evse: Option<u32>,
    },
    /// Stop the simulated station until power returns (OCPP 2.1).
    PowerOff {},
    /// Restore the station and reconnect after a power interruption (OCPP 2.1).
    PowerOn {},
    /// Stop the transaction of an EVSE. Also spelled `stop_session`.
    #[serde(alias = "stop_session")]
    StopTx {
        evse: u32,
        #[serde(default = "default_stop_reason")]
        reason: StopReason,
    },
    /// Advance the EVSE meter by `wh_delta`, then sample it.
    Meter {
        evse: u32,
        #[serde(default = "default_wh_delta")]
        wh_delta: u64,
    },
    /// OCPP 2.1: set or change the driver's limits on an active transaction (E16).
    SetTransactionLimit {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_energy_wh: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_time_s: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_cost: Option<f64>,
    },
    /// Set the charging state of the transaction on an EVSE.
    ChargingState {
        evse: u32,
        state: ChargingState,
    },
    Fault {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connector: Option<u32>,
    },
    ClearFault {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connector: Option<u32>,
    },
    /// Re-send the `StatusNotification` of a connector.
    StatusNotification {
        evse: u32,
        connector: u32,
    },
    /// Change a device-model variable locally.
    SetVariable {
        component: ComponentRef,
        variable: VariableRef,
        value: String,
    },
    /// Send `SecurityEventNotification`; any 1 to 50 character event type.
    SecurityEvent {
        event_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tech_info: Option<String>,
    },
    /// Send `DataTransfer`; `data` is any JSON value.
    DataTransfer {
        vendor_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
    },
    /// OCPP 2.1: send `NotifyDERAlarm` for the active DER control of `control_type` (a
    /// simulated grid event); `ended` reports the end of the alarm.
    DerAlarm {
        control_type: String,
        grid_event_fault: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ended: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_info: Option<String>,
    },
    /// OCPP 2.1: a hardwired monitor of one device-model variable and a periodic event stream
    /// for it. `instance` is the variable instance.
    OpenEventStream {
        component: String,
        variable: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evse: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connector: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<String>,
        sample_s: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        values: Option<u32>,
    },
    /// OCPP 2.1: flush and close a periodic event stream.
    CloseEventStream {
        id: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove_monitor: bool,
    },
    /// OCPP 2.1: the driver pays with a card at the integrated payment terminal (C18). Expects
    /// `status = "Accepted"` unless the step says otherwise.
    PayByCard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evse: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        psp_ref: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        details: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settlement: Option<SettlementOutcome>,
    },
    /// OCPP 2.1: send `VatNumberValidation` (C18.FR.08).
    ValidateVatNumber {
        vat_number: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evse: Option<u32>,
    },
    /// OCPP 2.1: build the URL of the dynamic QR code of an EVSE (C25).
    WebPaymentUrl {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_energy_wh: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_time_s: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_cost: Option<f64>,
    },
    /// OCPP 2.1: the operator puts a battery into an empty slot of a battery swap station.
    BatteryIn {
        evse: u32,
        serial: String,
        soc: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        soh: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capacity_wh: Option<u32>,
    },
    /// OCPP 2.1: the operator takes the battery out of a slot.
    BatteryOut {
        evse: u32,
    },
    /// OCPP 2.1: a driver swaps batteries (S01-S03): `id_token` authorizes at the station,
    /// `batteries` go in, and with `take` the offered ones come out. Expects
    /// `status = "Accepted"` unless the step says otherwise.
    BatterySwap {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id_token: Option<String>,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        token_type: Option<IdTokenType>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        batteries: Vec<BatteryInput>,
        #[serde(default = "default_take")]
        take: bool,
    },
    /// The external system limits an EVSE (0 is the whole station): `limit` is a
    /// `ChargingScheduleType` or a whole charging profile. With `local_generation` (OCPP 2.1
    /// only) it is local generation, added on top of the other limits.
    ExternalLimit {
        evse: u32,
        limit: Value,
        #[serde(default)]
        local_generation: bool,
    },
    /// OCPP 2.1 only: the external system updates a Dynamic limit of an EVSE (K29); see
    /// [`Command2::UpdateExternalLimit`](crate::station2::Command2::UpdateExternalLimit).
    UpdateExternalLimit {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_id: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<crate::ocpp::v2::messages::ChargingRateUnit>,
        #[serde(default)]
        local_generation: bool,
        /// V2X: the setpoint of a profile with `operationMode` `ExternalSetpoint` (Q05).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setpoint: Option<f64>,
    },
    /// The external system releases its limits on an EVSE (0 is the whole station).
    ClearExternalLimit {
        evse: u32,
    },
    /// ISO 15118: the EV announces a new departure time and/or target SoC and sends its
    /// charging needs again; see
    /// [`Command2::EvChargingNeeds`](crate::station2::Command2::EvChargingNeeds).
    EvChargingNeeds {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departure_s: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_soc: Option<u8>,
    },
    /// Wait until the station snapshot satisfies `condition`.
    WaitFor {
        condition: Condition2,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    /// Make a key pair and a CSR and send `SignCertificate`; the back-off of
    /// `CertSigningWaitMinimum` and `CertSigningRepeatTimes` follows.
    RequestCertificate {
        #[serde(default)]
        certificate_type: CertificateRequestKind,
    },
    /// Send `GetCertificateStatus` for the V2G chain (one per certificate with an OCSP
    /// responder).
    CertificateStatus {},
    /// Send `Get15118EVCertificate` with an EXI request of the EV.
    EvCertificate {
        certificate_action: CertificateAction,
        exi_request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema_version: Option<String>,
        /// OCPP 2.1 only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chains: Option<i32>,
    },
}

fn default_installed_certificate() -> String {
    "ChargingStationCertificate".to_owned()
}

/// The kinds `certificate_installed` can wait for: the root kinds of `InstallCertificate`, the
/// charging station certificate and the V2G certificate. `OEMRootCertificate` is OCPP 2.1 only.
const INSTALLED_KINDS: [&str; 7] = [
    "ChargingStationCertificate",
    "V2GCertificate",
    "CSMSRootCertificate",
    "V2GRootCertificate",
    "MORootCertificate",
    "ManufacturerRootCertificate",
    "OEMRootCertificate",
];

/// A condition on the 2.0.1 station snapshot, for `wait_for`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition2 {
    Connected {},
    /// The current session used Basic authentication for this station (A_01).
    BasicAuth {
        /// Require a boot on this connection and match subsequent replies to that boot.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        current_boot: bool,
        /// With `--bootstrap-basic-auth`, require the initial password (false) or
        /// the different password accepted in one CSMS `SetVariables` call (true).
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        updated: Option<bool>,
    },
    /// Require an authenticated profile 3 connection. Supply both fields to require
    /// the installed leaf issued for a specific CSR on that connection.
    ClientCertificate {
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        certificate_chain: Option<String>,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        csr: Option<String>,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        root_certificate: Option<String>,
    },
    Disconnected {},
    Registration {
        status: RegistrationStatus,
    },
    ConnectorStatus {
        evse: u32,
        connector: u32,
        status: ConnectorStatus,
    },
    /// A transaction is running on the EVSE.
    TxActive {
        evse: u32,
    },
    TxIdle {
        evse: u32,
    },
    /// Match the price of this transaction, either live or after it ended.
    TxCost {
        evse: u32,
        transaction_id: String,
        total: f64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        final_cost: bool,
    },
    /// The transaction on the EVSE is in this charging state.
    ChargingState {
        evse: u32,
        state: ChargingState,
    },
    /// No transaction events are queued for delivery (`queued_events == 0`).
    NoPendingMessages {},
    /// A certificate of this kind is installed (the station snapshot lists it).
    CertificateInstalled {
        #[serde(default = "default_installed_certificate")]
        certificate_type: String,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        certificate_chain: Option<String>,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        csr: Option<String>,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        root_certificate: Option<String>,
    },
}

// Substitution must not turn a null capture into a less restrictive condition.
fn present_value<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

impl Condition2 {
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::CertificateInstalled {
                certificate_type, ..
            } if !INSTALLED_KINDS.contains(&certificate_type.as_str()) => {
                let list = INSTALLED_KINDS
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "`certificate_type` must be one of {list}, not `{}`",
                    super::vars::clip_text(certificate_type)
                ))
            }
            Self::TxCost {
                transaction_id,
                total,
                ..
            } => {
                if !total.is_finite() {
                    return Err("total must be a finite number".to_owned());
                }
                check_len("transaction_id", transaction_id, 1, 36)
            }
            _ => self.requested_leaf(false).map(|_| ()),
        }
    }

    /// Validate the condition once before watching snapshots. At load time a variable
    /// can still stand in for any PEM value.
    pub(super) fn requested_leaf(
        &self,
        resolved: bool,
    ) -> Result<Option<crate::ws::ClientCertificate>, String> {
        let (Self::ClientCertificate {
            certificate_chain,
            csr,
            root_certificate,
        }
        | Self::CertificateInstalled {
            certificate_chain,
            csr,
            root_certificate,
            ..
        }) = self
        else {
            return Ok(None);
        };
        let (chain, csr) = match (certificate_chain, csr) {
            (None, None) if root_certificate.is_none() => return Ok(None),
            (Some(chain), Some(csr)) => (chain, csr),
            _ => {
                return Err(
                    "supply `certificate_chain` and `csr` together, optionally with `root_certificate`"
                        .to_owned(),
                );
            }
        };
        if let Self::CertificateInstalled {
            certificate_type, ..
        } = self
            && !matches!(
                certificate_type.as_str(),
                "ChargingStationCertificate" | "V2GCertificate"
            )
        {
            return Err("only a charging station or V2G certificate can match a CSR".to_owned());
        }
        if !resolved {
            check_len("certificate_chain", chain, 1, 10_000)?;
            check_len("csr", csr, 1, 5_500)?;
            if let Some(root) = root_certificate {
                check_len("root_certificate", root, 1, 10_000)?;
            }
            if static_len(chain).is_none()
                || static_len(csr).is_none()
                || root_certificate
                    .as_ref()
                    .is_some_and(|root| static_len(root).is_none())
            {
                return Ok(None);
            }
        }
        if chain.len() > 10_000
            || csr.len() > 5_500
            || root_certificate
                .as_ref()
                .is_some_and(|root| root.len() > 10_000)
        {
            return Err("certificate or CSR exceeds the OCPP size limit".to_owned());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use rcgen::PublicKeyData as _;
            let chain = crate::pki::x509::parse_pem_chain(chain)
                .map_err(|_| "invalid certificate chain".to_owned())?;
            let leaf = chain.first().ok_or("empty certificate chain")?;
            let request = rcgen::CertificateSigningRequestParams::from_pem(csr)
                .map_err(|_| "invalid certificate signing request".to_owned())?;
            if request.public_key.subject_public_key_info() != leaf.spki_der {
                return Err("the certificate does not match the CSR".to_owned());
            }
            if let Some(root) = root_certificate {
                verify_issuer(&chain, root)?;
            }
            Ok(Some(crate::ws::ClientCertificate::from_der(&leaf.der)))
        }
        #[cfg(target_arch = "wasm32")]
        Err(crate::UNSUPPORTED_IN_BROWSER.to_owned())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_issuer(chain: &[crate::pki::x509::ParsedCert], root: &str) -> Result<(), String> {
    let roots = crate::pki::x509::parse_pem_chain(root)
        .map_err(|_| "invalid root certificate".to_owned())?;
    let [root] = roots.as_slice() else {
        return Err("`root_certificate` must hold exactly one certificate".to_owned());
    };
    let top = chain.last().ok_or("empty certificate chain")?;
    let linked = chain
        .iter()
        .zip(chain.iter().skip(1))
        .all(|(cert, issuer)| cert.issued_by_name(issuer) && cert.signed_by(issuer));
    if !linked || !(top.der == root.der || (top.issued_by_name(root) && top.signed_by(root))) {
        return Err("the chain does not lead to the configured root certificate".to_owned());
    }
    Ok(())
}

/// Steps that read and write like their 1.6 counterparts.
const NEUTRAL_TAGS: [&str; 12] = [
    "connect",
    "disconnect",
    "reconnect",
    "boot",
    "heartbeat",
    "sleep",
    "set_time",
    "expect_call",
    "expect_reply",
    "manual_action",
    "send_raw",
    "reply",
];

/// Steps of the external system (smart charging) in every 2.x file.
const EXTERNAL_TAGS: [&str; 2] = ["external_limit", "clear_external_limit"];

/// Steps of the ISO 15118 EV in every 2.x file.
const ISO15118_TAGS: [&str; 1] = ["ev_charging_needs"];

/// Steps typed by [`Action2`], with their aliases.
const V201_TAGS: [&str; 28] = [
    "check_subprotocol",
    "plug",
    "unplug",
    "ev_ready",
    "plug_loose",
    "unplug_station",
    "park",
    "unpark",
    "authorize",
    "start_tx",
    "start_session",
    "present_token",
    "present_master_pass",
    "select_master_pass",
    "stop_tx",
    "stop_session",
    "meter",
    "charging_state",
    "fault",
    "clear_fault",
    "status_notification",
    "set_variable",
    "security_event",
    "data_transfer",
    "wait_for",
    "request_certificate",
    "certificate_status",
    "ev_certificate",
];

/// The members of `PaymentCtrlr.PaymentDetails`, the keys of `pay_by_card` `details`.
const PAYMENT_DETAILS: [&str; 11] = [
    "PspRef",
    "SessionRef",
    "MerchantRef",
    "PaymentBrand",
    "ReadingMethod",
    "PaymentRecognition",
    "CardBin",
    "CardLast4Digits",
    "CardExpiryDate",
    "HashedCardNr",
    "WalletUserId",
];

/// Steps typed by [`Action2`] that only an OCPP 2.1 file may use.
const V21_TAGS: [&str; 13] = [
    "power_off",
    "power_on",
    "set_transaction_limit",
    "update_external_limit",
    "pay_by_card",
    "validate_vat_number",
    "web_payment_url",
    "der_alarm",
    "open_event_stream",
    "close_event_stream",
    "battery_in",
    "battery_out",
    "battery_swap",
];

/// Every step name a file of `protocol` may use, for the "unknown variant" message and its
/// suggestion.
fn known_tags(protocol: Protocol) -> impl Iterator<Item = &'static str> {
    let v21: &[&str] = if protocol == Protocol::V21 {
        &V21_TAGS
    } else {
        &[]
    };
    NEUTRAL_TAGS
        .into_iter()
        .chain(["repeat"])
        .chain(V201_TAGS)
        .chain(EXTERNAL_TAGS)
        .chain(ISO15118_TAGS)
        .chain(v21.iter().copied())
}

/// The load error for a step that exists in 1.6 only.
fn refused(tag: &str, hint: &str) -> String {
    format!("action `{tag}`: not available for OCPP 2.0.1 ({hint})")
}

/// Reads the `action` of one 2.x step from its table (`action` still in it, `name`,
/// `expect` and `capture` already taken out). `tag` is the step's `action` text and `protocol`
/// the version the file declares (2.0.1 or 2.1).
///
/// # Errors
/// A message for an unknown or 1.6-only step, an unknown or missing key and a bad value.
pub(super) fn parse_action(
    mut table: toml::Table,
    tag: &str,
    protocol: Protocol,
) -> Result<Action, String> {
    match tag {
        "set_rule" | "clear_rules" => {
            return Err(refused(
                tag,
                "response rules name OCPP 1.6 commands; use a `reply` step to answer a CSMS command",
            ));
        }
        "status" => {
            return Err(refused(
                tag,
                "`status` sets a 1.6 connector status; use `plug`, `unplug`, `fault` or `clear_fault` to change it and `status_notification` to resend it",
            ));
        }
        _ => {}
    }
    let value_error = |message: String| {
        let mut message = super::with_suggestion(message);
        if message.contains("unknown field `id_tag`") {
            message.push_str("; OCPP 2.0.1 steps use `id_token`");
        } else if message.contains("unknown field `connector`") {
            message.push_str("; OCPP 2.0.1 steps use `evse`");
        }
        format!("action `{tag}`: {message}")
    };
    if NEUTRAL_TAGS.contains(&tag) {
        return toml::Value::Table(table)
            .try_into::<Action>()
            .map_err(|e| value_error(e.message().to_owned()));
    }
    if V21_TAGS.contains(&tag) && protocol != Protocol::V21 {
        return Err(format!(
            "action `{tag}`: not available for OCPP {} (an OCPP 2.1 step)",
            protocol.ocpp_version()
        ));
    }
    if !V201_TAGS.contains(&tag)
        && !EXTERNAL_TAGS.contains(&tag)
        && !ISO15118_TAGS.contains(&tag)
        && !V21_TAGS.contains(&tag)
    {
        let list = known_tags(protocol)
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "action `{tag}`: {}",
            super::with_suggestion(format!("unknown variant `{tag}`, expected one of {list}"))
        ));
    }
    if tag == "set_variable" {
        expand_set_variable(&mut table)?;
    }
    let action = toml::Value::Table(table)
        .try_into::<Action2>()
        .map_err(|e| value_error(e.message().to_owned()))?;
    check_values_of(&action, protocol).map_err(|e| format!("action `{tag}`: {e}"))?;
    Ok(Action::V201(Box::new(action)))
}

/// Rejects values that exist only in OCPP 2.1 when the file declares an earlier version, with
/// the message the 2.0.1 enumerations always gave. The types accept the 2.1 values.
fn check_values_of(action: &Action2, protocol: Protocol) -> Result<(), String> {
    fn unknown(text: &str, known: &[&str]) -> String {
        let list = known
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("unknown variant `{text}`, expected one of {list}")
    }
    if protocol == Protocol::V21 {
        return Ok(());
    }
    match action {
        Action2::Authorize { token_type, .. }
        | Action2::StartTx { token_type, .. }
        | Action2::PresentMasterPass { token_type, .. }
        | Action2::PresentToken { token_type, .. } => {
            if let IdTokenType::Other(text) = token_type {
                let known: Vec<&str> = IdTokenType::KNOWN.iter().map(IdTokenType::as_str).collect();
                return Err(unknown(text, &known));
            }
        }
        Action2::StopTx {
            reason: StopReason::ReqEnergyTransferRejected,
            ..
        } => {
            let known: Vec<&str> = StopReason::ALL
                .iter()
                .filter(|reason| **reason != StopReason::ReqEnergyTransferRejected)
                .map(WireEnum::as_str)
                .collect();
            return Err(unknown(
                StopReason::ReqEnergyTransferRejected.as_str(),
                &known,
            ));
        }
        Action2::EvCertificate {
            max_chains: Some(_),
            ..
        } => return Err("`max_chains` needs OCPP 2.1".to_owned()),
        Action2::WaitFor {
            condition:
                Condition2::CertificateInstalled {
                    certificate_type, ..
                },
            ..
        } if certificate_type == "OEMRootCertificate" => {
            return Err(unknown(
                certificate_type,
                &INSTALLED_KINDS[..INSTALLED_KINDS.len() - 1],
            ));
        }
        Action2::ExternalLimit {
            local_generation: true,
            ..
        } => {
            return Err("`local_generation` requires OCPP 2.1".to_owned());
        }
        _ => {}
    }
    Ok(())
}

/// `set_variable` accepts a bare string for `component` and `variable` (the name) and plain
/// numbers and booleans for `value` (the wire type is a string).
fn expand_set_variable(table: &mut toml::Table) -> Result<(), String> {
    for key in ["component", "variable"] {
        match table.remove(key) {
            None => {}
            Some(toml::Value::String(name)) => {
                let mut part = toml::Table::new();
                part.insert("name".to_owned(), toml::Value::String(name));
                table.insert(key.to_owned(), toml::Value::Table(part));
            }
            Some(part @ toml::Value::Table(_)) => {
                table.insert(key.to_owned(), part);
            }
            Some(_) => {
                return Err(format!(
                    "action `set_variable`: `{key}` must be a name or a table with `name`"
                ));
            }
        }
    }
    match table.remove("value") {
        Some(toml::Value::Integer(n)) => {
            table.insert("value".to_owned(), toml::Value::String(n.to_string()));
        }
        Some(toml::Value::Boolean(b)) => {
            table.insert("value".to_owned(), toml::Value::String(b.to_string()));
        }
        Some(other) => {
            table.insert("value".to_owned(), other);
        }
        None => {}
    }
    Ok(())
}

/// Characters of `text` once placeholders are resolved; `None` for text with a `${name}`
/// placeholder, which is checked when the step runs.
fn static_len(text: &str) -> Option<usize> {
    static_text(text).map(|text| text.chars().count())
}

/// A bound on a text key that is known at load time.
fn check_len(key: &str, text: &str, min: usize, max: usize) -> Result<(), String> {
    match static_len(text) {
        Some(len) if len < min || len > max => Err(if min == 0 {
            format!("`{key}` must be at most {max} characters")
        } else {
            format!("`{key}` must be {min} to {max} characters")
        }),
        _ => Ok(()),
    }
}

/// Points every EVSE-bound 2.0.1 step at `evse` and every token at `id_token` (when given),
/// recursing into `repeat`. A `set_variable` component keeps its own EVSE.
pub(super) fn retarget_steps(steps: &mut [Step], evse: Option<u32>, id_token: Option<&str>) {
    let set_evse = |slot: &mut u32| {
        if let Some(evse) = evse {
            *slot = evse;
        }
    };
    let set_token = |slot: &mut String| {
        if let Some(token) = id_token {
            token.clone_into(slot);
        }
    };
    for step in steps {
        match &mut step.action {
            Action::Repeat { steps, .. } => retarget_steps(steps, evse, id_token),
            Action::V201(action) => match &mut **action {
                Action2::Plug { evse: e }
                | Action2::Unplug { evse: e }
                | Action2::EvReady { evse: e, .. }
                | Action2::PlugLoose { evse: e }
                | Action2::UnplugStation { evse: e }
                | Action2::Park { evse: e }
                | Action2::Unpark { evse: e }
                | Action2::StopTx { evse: e, .. }
                | Action2::Meter { evse: e, .. }
                | Action2::SetTransactionLimit { evse: e, .. }
                | Action2::ChargingState { evse: e, .. }
                | Action2::Fault { evse: e, .. }
                | Action2::ClearFault { evse: e, .. }
                | Action2::StatusNotification { evse: e, .. }
                | Action2::WebPaymentUrl { evse: e, .. }
                | Action2::BatteryIn { evse: e, .. }
                | Action2::BatteryOut { evse: e }
                | Action2::PayByCard { evse: Some(e), .. }
                | Action2::ValidateVatNumber { evse: Some(e), .. }
                | Action2::EvChargingNeeds { evse: e, .. }
                | Action2::WaitFor {
                    condition:
                        Condition2::ConnectorStatus { evse: e, .. }
                        | Condition2::TxActive { evse: e }
                        | Condition2::TxIdle { evse: e }
                        | Condition2::TxCost { evse: e, .. }
                        | Condition2::ChargingState { evse: e, .. },
                    ..
                } => set_evse(e),
                Action2::StartTx {
                    evse: e,
                    id_token: t,
                    ..
                } => {
                    set_evse(e);
                    set_token(t);
                }
                Action2::PresentToken {
                    evse: e,
                    id_token: t,
                    ..
                } => {
                    if let Some(e) = e {
                        set_evse(e);
                    }
                    set_token(t);
                }
                Action2::Authorize { id_token: t, .. }
                | Action2::PresentMasterPass { id_token: t, .. } => set_token(t),
                // EVSE 0 is the whole station and stays so.
                Action2::ExternalLimit { evse: e, .. }
                | Action2::UpdateExternalLimit { evse: e, .. }
                | Action2::ClearExternalLimit { evse: e }
                | Action2::SelectMasterPass { evse: Some(e) }
                    if *e != 0 =>
                {
                    set_evse(e);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

impl Action {
    pub(super) fn selects_current_boot(&self) -> bool {
        matches!(self, Self::V201(action) if matches!(**action, Action2::WaitFor {
            condition: Condition2::BasicAuth { current_boot: true, .. },
            ..
        }))
    }
}

impl Action2 {
    /// Stable snake_case name (the serde tag).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Plug { .. } => "plug",
            Self::Unplug { .. } => "unplug",
            Self::EvReady { .. } => "ev_ready",
            Self::PlugLoose { .. } => "plug_loose",
            Self::UnplugStation { .. } => "unplug_station",
            Self::Park { .. } => "park",
            Self::Unpark { .. } => "unpark",
            Self::Authorize { .. } => "authorize",
            Self::StartTx { .. } => "start_tx",
            Self::PresentToken { .. } => "present_token",
            Self::PresentMasterPass { .. } => "present_master_pass",
            Self::SelectMasterPass { .. } => "select_master_pass",
            Self::CheckSubprotocol {} => "check_subprotocol",
            Self::PowerOff {} => "power_off",
            Self::PowerOn {} => "power_on",
            Self::StopTx { .. } => "stop_tx",
            Self::Meter { .. } => "meter",
            Self::SetTransactionLimit { .. } => "set_transaction_limit",
            Self::ChargingState { .. } => "charging_state",
            Self::Fault { .. } => "fault",
            Self::ClearFault { .. } => "clear_fault",
            Self::StatusNotification { .. } => "status_notification",
            Self::SetVariable { .. } => "set_variable",
            Self::SecurityEvent { .. } => "security_event",
            Self::DataTransfer { .. } => "data_transfer",
            Self::DerAlarm { .. } => "der_alarm",
            Self::OpenEventStream { .. } => "open_event_stream",
            Self::CloseEventStream { .. } => "close_event_stream",
            Self::PayByCard { .. } => "pay_by_card",
            Self::ValidateVatNumber { .. } => "validate_vat_number",
            Self::WebPaymentUrl { .. } => "web_payment_url",
            Self::BatteryIn { .. } => "battery_in",
            Self::BatteryOut { .. } => "battery_out",
            Self::BatterySwap { .. } => "battery_swap",
            Self::ExternalLimit { .. } => "external_limit",
            Self::UpdateExternalLimit { .. } => "update_external_limit",
            Self::ClearExternalLimit { .. } => "clear_external_limit",
            Self::EvChargingNeeds { .. } => "ev_charging_needs",
            Self::WaitFor { .. } => "wait_for",
            Self::RequestCertificate { .. } => "request_certificate",
            Self::CertificateStatus {} => "certificate_status",
            Self::EvCertificate { .. } => "ev_certificate",
        }
    }

    /// Checks what can be known before the step runs: EVSE and connector numbers, wait
    /// limits and the lengths the OCPP 2.0.1 schemas set. Text with a `${name}` placeholder is
    /// checked when the step runs.
    ///
    /// # Errors
    /// A message naming the offending key.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_for(Protocol::V201)
    }

    /// [`Self::validate`] with the lengths of `protocol`: an `id_token` may have 255
    /// characters in OCPP 2.1 and 36 in 2.0.1.
    ///
    /// # Errors
    /// A message naming the offending key.
    pub fn validate_for(&self, protocol: Protocol) -> Result<(), String> {
        self.validate_numbers()?;
        self.validate_der_streams()?;
        self.validate_battery_steps()?;
        self.validate_texts(protocol)
    }

    /// The keys of the OCPP 2.1 battery swap steps.
    fn validate_battery_steps(&self) -> Result<(), String> {
        let battery = |key: &str, input: &BatteryInput| {
            check_len(&format!("{key}serial"), &input.serial, 1, 50)?;
            if input.soc > 100 || input.soh.is_some_and(|soh| soh > 100) {
                return Err(format!("`{key}soc` and `{key}soh` must be 0 to 100"));
            }
            if input.capacity_wh == Some(0) {
                return Err(format!("`{key}capacity_wh` must be 1 or more"));
            }
            Ok(())
        };
        match self {
            Self::BatteryIn {
                evse,
                serial,
                soc,
                soh,
                capacity_wh,
            } => {
                if *evse == 0 {
                    return Err("`evse` must be 1 or more".to_owned());
                }
                let input = BatteryInput {
                    serial: serial.clone(),
                    soc: *soc,
                    soh: *soh,
                    capacity_wh: *capacity_wh,
                };
                battery("", &input)
            }
            Self::BatteryOut { evse: 0 } => Err("`evse` must be 1 or more".to_owned()),
            Self::BatterySwap {
                id_token,
                token_type,
                batteries,
                take,
            } => {
                if let Some(id_token) = id_token {
                    check_len("id_token", id_token, 1, 255)?;
                }
                if let Some(IdTokenType::Other(text)) = token_type {
                    check_len("type", text, 0, 20)?;
                }
                for input in batteries {
                    battery("batteries.", input)?;
                }
                if id_token.is_none() && batteries.is_empty() && !take {
                    return Err("give `id_token`, `batteries` or `take`".to_owned());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The keys of the OCPP 2.1 DER alarm and event stream steps.
    fn validate_der_streams(&self) -> Result<(), String> {
        use crate::station2::{DER_CONTROL_TYPES, GRID_EVENT_FAULTS, MAX_SAMPLE_S, MAX_VALUES};
        let one_of = |key: &str, text: &str, known: &[&str]| {
            if known.contains(&text) {
                return Ok(());
            }
            let list = known
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ");
            Err(super::with_suggestion(format!(
                "`{key}`: unknown variant `{text}`, expected one of {list}"
            )))
        };
        match self {
            Self::DerAlarm {
                control_type,
                grid_event_fault,
                extra_info,
                ..
            } => {
                one_of("control_type", control_type, &DER_CONTROL_TYPES)?;
                one_of("grid_event_fault", grid_event_fault, &GRID_EVENT_FAULTS)?;
                extra_info
                    .as_deref()
                    .map_or(Ok(()), |text| check_len("extra_info", text, 0, 200))
            }
            Self::OpenEventStream {
                component,
                variable,
                evse,
                connector,
                instance,
                sample_s,
                interval,
                values,
            } => {
                check_len("component", component, 1, 50)?;
                check_len("variable", variable, 1, 50)?;
                if let Some(instance) = instance {
                    check_len("instance", instance, 1, 50)?;
                }
                if *evse == Some(0) {
                    return Err("`evse` must be 1 or more".to_owned());
                }
                if *connector == Some(0) {
                    return Err("`connector` must be 1 or more".to_owned());
                }
                if connector.is_some() && evse.is_none() {
                    return Err("`connector` needs `evse`".to_owned());
                }
                if !(1..=MAX_SAMPLE_S).contains(sample_s) {
                    return Err(format!("`sample_s` must be 1 to {MAX_SAMPLE_S}"));
                }
                if interval.unwrap_or(0) == 0 && values.unwrap_or(0) == 0 {
                    return Err("give `interval` or `values` (or both) above 0".to_owned());
                }
                if values.is_some_and(|values| values > MAX_VALUES) {
                    return Err(format!("`values` must be at most {MAX_VALUES}"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// A token `type` outside the 2.0.1 list (OCPP 2.1 allows other kinds) has at most 20
    /// characters. Text with a `${name}` placeholder passes here; the runner calls this again
    /// on the substituted step.
    ///
    /// # Errors
    /// A message naming the `type` key.
    pub fn validate_token_type(&self) -> Result<(), String> {
        match self {
            Self::Authorize { token_type, .. }
            | Self::StartTx { token_type, .. }
            | Self::PresentMasterPass { token_type, .. }
            | Self::PresentToken { token_type, .. } => match token_type {
                IdTokenType::Other(text) => check_len("type", text, 0, 20),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// The texts of the OCPP 2.1 payment steps.
    fn validate_payment_texts(&self) -> Result<(), String> {
        match self {
            Self::PayByCard {
                psp_ref, details, ..
            } => {
                if let Some(psp_ref) = psp_ref {
                    check_len("psp_ref", psp_ref, 1, 255)?;
                }
                for (kind, value) in details {
                    if !PAYMENT_DETAILS.contains(&kind.as_str()) {
                        return Err(format!(
                            "`details`: unknown payment detail `{kind}`, expected one of {}",
                            PAYMENT_DETAILS.join(", ")
                        ));
                    }
                    check_len(&format!("details.{kind}"), value, 1, 255)?;
                }
                Ok(())
            }
            Self::ValidateVatNumber { vat_number, .. } => {
                check_len("vat_number", vat_number, 1, 20)
            }
            _ => Ok(()),
        }
    }

    fn validate_texts(&self, protocol: Protocol) -> Result<(), String> {
        let max_token = if protocol == Protocol::V21 { 255 } else { 36 };
        let token = |id_token: &str, token_type: &IdTokenType| {
            // `NoAuthorization` tokens carry no value.
            let min = usize::from(*token_type != IdTokenType::NoAuthorization);
            check_len("id_token", id_token, min, max_token)
        };
        match self {
            Self::Authorize {
                id_token,
                token_type,
            }
            | Self::StartTx {
                id_token,
                token_type,
                ..
            }
            | Self::PresentMasterPass {
                id_token,
                token_type,
            }
            | Self::PresentToken {
                id_token,
                token_type,
                ..
            } => {
                token(id_token, token_type)?;
                self.validate_token_type()
            }
            Self::SecurityEvent {
                event_type,
                tech_info,
            } => {
                check_len("event_type", event_type, 1, 50)?;
                tech_info
                    .as_deref()
                    .map_or(Ok(()), |text| check_len("tech_info", text, 0, 255))
            }
            Self::DataTransfer {
                vendor_id,
                message_id,
                ..
            } => {
                check_len("vendor_id", vendor_id, 1, 255)?;
                message_id
                    .as_deref()
                    .map_or(Ok(()), |text| check_len("message_id", text, 0, 50))
            }
            Self::SetVariable {
                component,
                variable,
                value,
            } => {
                check_len("component", &component.name, 1, 50)?;
                if let Some(instance) = &component.instance {
                    check_len("component.instance", instance, 1, 50)?;
                }
                check_len("variable", &variable.name, 1, 50)?;
                if let Some(instance) = &variable.instance {
                    check_len("variable.instance", instance, 1, 50)?;
                }
                check_len("value", value, 0, 2500)
            }
            Self::EvCertificate {
                exi_request,
                schema_version,
                ..
            } => {
                let max_exi = if protocol == Protocol::V21 {
                    11_000
                } else {
                    5_600
                };
                check_len("exi_request", exi_request, 1, max_exi)?;
                schema_version
                    .as_deref()
                    .map_or(Ok(()), |text| check_len("schema_version", text, 1, 50))
            }
            Self::WaitFor { condition, .. } => condition.validate(),
            Self::PayByCard { .. } | Self::ValidateVatNumber { .. } => {
                self.validate_payment_texts()
            }
            _ => Ok(()),
        }
    }

    fn validate_numbers(&self) -> Result<(), String> {
        let evse = match self {
            Self::Plug { evse }
            | Self::Unplug { evse }
            | Self::EvReady { evse, .. }
            | Self::PlugLoose { evse }
            | Self::UnplugStation { evse }
            | Self::Park { evse }
            | Self::Unpark { evse }
            | Self::StartTx { evse, .. }
            | Self::StopTx { evse, .. }
            | Self::Meter { evse, .. }
            | Self::SetTransactionLimit { evse, .. }
            | Self::ChargingState { evse, .. }
            | Self::Fault { evse, .. }
            | Self::ClearFault { evse, .. }
            | Self::StatusNotification { evse, .. }
            | Self::PresentToken {
                evse: Some(evse), ..
            }
            | Self::WaitFor {
                condition:
                    Condition2::ConnectorStatus { evse, .. }
                    | Condition2::TxActive { evse }
                    | Condition2::TxIdle { evse }
                    | Condition2::TxCost { evse, .. }
                    | Condition2::ChargingState { evse, .. },
                ..
            } => Some(*evse),
            _ => None,
        };
        if evse == Some(0) {
            return Err("`evse` must be 1 or more".to_owned());
        }
        let connector = match self {
            Self::Fault {
                connector: Some(connector),
                ..
            }
            | Self::ClearFault {
                connector: Some(connector),
                ..
            }
            | Self::StatusNotification { connector, .. }
            | Self::WaitFor {
                condition: Condition2::ConnectorStatus { connector, .. },
                ..
            } => Some(*connector),
            _ => None,
        };
        if connector == Some(0) {
            return Err("`connector` must be 1 or more".to_owned());
        }
        if let Self::SetVariable { component, .. } = self
            && component.evse == Some(0)
        {
            return Err("`component.evse` must be 1 or more".to_owned());
        }
        if let Self::EvCertificate {
            max_chains: Some(chains),
            ..
        } = self
            && *chains < 0
        {
            return Err("`max_chains` must be 0 or more".to_owned());
        }
        self.validate_payment_and_limit_numbers()?;
        self.validate_ev_needs()?;
        if let Self::WaitFor { timeout_ms, .. } = self {
            if *timeout_ms == 0 {
                return Err("`timeout_ms` must be positive".to_owned());
            }
            if *timeout_ms > MAX_WAIT_MS {
                return Err("`timeout_ms` must be at most 86400000 (one day)".to_owned());
            }
        }
        Ok(())
    }

    /// The numbers of the payment and limit steps.
    fn validate_payment_and_limit_numbers(&self) -> Result<(), String> {
        match self {
            Self::SetTransactionLimit {
                max_energy_wh,
                max_time_s,
                max_cost,
                ..
            } => {
                if max_energy_wh.is_none() && max_time_s.is_none() && max_cost.is_none() {
                    return Err(
                        "supply at least one of `max_energy_wh`, `max_time_s` or `max_cost`"
                            .to_owned(),
                    );
                }
                // E16.FR.10 also covers limits that have already been exceeded.
                for (key, value) in [("max_energy_wh", max_energy_wh), ("max_cost", max_cost)] {
                    if value.is_some_and(|value| !value.is_finite()) {
                        return Err(format!("`{key}` must be a finite number"));
                    }
                }
            }
            Self::PayByCard { evse: Some(0), .. }
            | Self::ValidateVatNumber { evse: Some(0), .. }
            | Self::WebPaymentUrl { evse: 0, .. } => {
                return Err("`evse` must be 1 or more".to_owned());
            }
            Self::WebPaymentUrl {
                max_energy_wh,
                max_time_s,
                max_cost,
                ..
            } => {
                for (key, value) in [("max_energy_wh", max_energy_wh), ("max_cost", max_cost)] {
                    if value.is_some_and(|value| !value.is_finite() || value <= 0.0) {
                        return Err(format!("`{key}` must be a positive number"));
                    }
                }
                if max_time_s.is_some_and(|value| value <= 0) {
                    return Err("`max_time_s` must be 1 or more".to_owned());
                }
            }
            _ => {}
        }
        // A `${name}` placeholder may stand for the whole table.
        if let Self::ExternalLimit { limit, .. } = self
            && !limit.is_object()
            && limit
                .as_str()
                .is_none_or(|text| static_text(text).is_some())
        {
            return Err(
                "`limit` must be a table: a ChargingScheduleType or a charging profile".to_owned(),
            );
        }
        if let Self::UpdateExternalLimit {
            limit: Some(limit), ..
        } = self
            && !(limit.is_finite() && *limit >= 0.0)
        {
            return Err("`limit` must be 0 or more".to_owned());
        }
        if let Self::UpdateExternalLimit {
            setpoint: Some(setpoint),
            ..
        } = self
            && !setpoint.is_finite()
        {
            return Err("`setpoint` must be a number".to_owned());
        }
        Ok(())
    }

    /// The numbers of `ev_charging_needs`.
    fn validate_ev_needs(&self) -> Result<(), String> {
        if let Self::EvChargingNeeds {
            evse, target_soc, ..
        } = self
        {
            if *evse == 0 {
                return Err("`evse` must be 1 or more".to_owned());
            }
            if target_soc.is_some_and(|soc| soc == 0 || soc > 100) {
                return Err("`target_soc` must be 1 to 100".to_owned());
            }
        }
        Ok(())
    }
}
