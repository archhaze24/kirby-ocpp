//! Commands accepted by an OCPP 2.0.1 station and the outcomes they produce.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::TransactionLimit2;
use super::certificates::CertificateRequestKind;
use super::payment::SettlementOutcome;
use crate::ocpp::v2::messages::CertificateAction;
use crate::ocpp::v2::types::{ChargingState, Component, IdTokenType, StopReason, Variable};
use crate::station::scripted_reply::ScriptedReply;

/// Everything a UI, a headless runner or a scenario can ask the station to do.
///
/// Commands are plain data (`Clone`, `Debug`, serde) and carry no reply channel: the answer
/// is the `Result<Outcome2, StationError>` returned by
/// [`Station2Handle::send`](super::Station2Handle::send). The future resolves when the
/// command has completed: commands that are a CALL complete when the CSMS answered, commands
/// that change local state as soon as the state changed. EVSE and connector numbers are
/// integers; transaction ids are strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Command2 {
    /// Open the connection. Resets the reconnect attempt counter.
    Connect,
    /// Close the connection and stop automatic reconnects.
    Disconnect,
    /// Check WebSocket version negotiation while disconnected (TC_B_58_CSMS).
    CheckSubprotocol,
    /// `Disconnect` followed by `Connect`.
    Reconnect,
    /// Simulate a power interruption until `PowerOn` or `Shutdown` (OCPP 2.1).
    PowerOff,
    /// Restore the interrupted station and start a fresh connection (OCPP 2.1).
    PowerOn,
    /// Send `BootNotification`.
    Boot,
    /// Send `Heartbeat`.
    Heartbeat,
    /// Stop waiting for the oldest unanswered CALL of this action. The sending command
    /// completes with a cancelled error; a late answer is logged and ignored.
    /// `TransactionEvent` cannot be cancelled because its answer determines station state.
    CancelCall { action: String },
    /// Simulate an EV plugging in.
    PlugIn { evse: u32 },
    /// Simulate the EV being unplugged.
    Unplug { evse: u32 },
    /// Set whether the EV will accept energy. Can be set before connecting the EV.
    SetEvReady { evse: u32, ready: bool },
    /// Connect the EV with a plug that the socket cannot lock.
    PlugLoose { evse: u32 },
    /// Remove an unlocked cable from the station socket.
    UnplugStation { evse: u32 },
    /// Simulate an EV driving into the parking bay of the EVSE (its detector sees it).
    Park { evse: u32 },
    /// Simulate the EV leaving the parking bay of the EVSE.
    Unpark { evse: u32 },
    /// The driver presents a token: authorizes it, then starts or stops a transaction
    /// according to the start and stop points. Without `evse` the first EVSE with an EV
    /// connected and no transaction is used.
    PresentToken {
        evse: Option<u32>,
        id_token: String,
        token_type: IdTokenType,
    },
    /// Present a master pass and wait for the user to select transactions (C16).
    PresentMasterPass {
        id_token: String,
        token_type: IdTokenType,
    },
    /// Select an EVSE, all displayed EVSEs (0), or cancel the selection (None).
    SelectMasterPass { evse: Option<u32> },
    /// Send a bare `Authorize`.
    Authorize {
        id_token: String,
        token_type: IdTokenType,
    },
    /// Stop the transaction of an EVSE locally.
    StopTransaction { evse: u32, reason: StopReason },
    /// Advance the simulated meter of an EVSE by `wh_delta`.
    AdvanceMeter { evse: u32, wh_delta: u64 },
    /// Set the charging state of the transaction on an EVSE.
    SetChargingState { evse: u32, state: ChargingState },
    /// Inject a fault on an EVSE, or on one of its connectors.
    Fault { evse: u32, connector: Option<u32> },
    /// Clear a fault.
    ClearFault { evse: u32, connector: Option<u32> },
    /// Re-send a `StatusNotification` with the current state of a connector.
    StatusNotification { evse: u32, connector: u32 },
    /// Send `SecurityEventNotification`.
    SendSecurityEvent {
        event_type: String,
        tech_info: Option<String>,
    },
    /// Send `DataTransfer`.
    DataTransfer {
        vendor_id: String,
        message_id: Option<String>,
        data: Option<Value>,
    },
    /// Send an arbitrary CALL, optionally bypassing local schema validation.
    SendRaw {
        action: String,
        payload: Value,
        validate: bool,
    },
    /// Change a device-model variable locally, as `SetVariables` would. The field names
    /// follow `SetVariableData`, so recordings redact secret values.
    SetVariable {
        component: Component,
        variable: Variable,
        #[serde(rename = "attributeValue")]
        value: String,
    },
    /// Take one meter sample on an EVSE as the periodic timer would: inside a transaction an
    /// `Updated` event with trigger reason `MeterValuePeriodic`, outside one a `MeterValues`.
    SampleMeter { evse: u32 },
    /// An external system (an energy management system) limits `evse`; 0 is the whole
    /// station. `limit` is a `ChargingScheduleType`, or a whole `ChargingProfileType` (its
    /// purpose becomes `ChargingStationExternalConstraints`). The limit is in force at once;
    /// the CSMS is told with `NotifyChargingLimit` (carrying the schedule when
    /// `SmartChargingCtrlr.NotifyChargingLimitWithSchedules` is true) and the command
    /// completes with its answer. With `local_generation` (OCPP 2.1) the purpose is
    /// `LocalGeneration` instead: the limit is added on top of the others (K27).
    SetExternalLimit {
        evse: u32,
        limit: Value,
        #[serde(default)]
        local_generation: bool,
    },
    /// Set one or more limits of the ongoing OCPP 2.1 transaction.
    SetTransactionLimit { evse: u32, limit: TransactionLimit2 },
    /// Activate or deactivate priority charging for the ongoing OCPP 2.1 transaction.
    SetPriorityCharging { evse: u32, activate: bool },
    /// The external system releases its limits on `evse`; the CSMS is told with
    /// `ClearedChargingLimit`.
    ClearExternalLimit { evse: u32 },
    /// OCPP 2.1: a simulated grid event makes the station deviate because of the active DER
    /// control of `control_type` (R05): sends `NotifyDERAlarm` and completes with its answer.
    /// With `ended` it reports the end of the alarm in force for that type. Refused when no
    /// control of the type is active (or, with `ended`, no alarm of it is in force).
    DerAlarm {
        control_type: String,
        grid_event_fault: String,
        #[serde(default)]
        ended: bool,
        #[serde(default)]
        extra_info: Option<String>,
    },
    /// OCPP 2.1: a hardwired monitor reads `variable` of `component` every `sample_s` seconds
    /// and the station opens a periodic event stream for it (`OpenPeriodicEventStream`, flushed
    /// every `interval` seconds and/or at `values` values). Completes with the CSMS answer
    /// plus the `id` and `variableMonitoringId` the station gave.
    OpenEventStream {
        component: Component,
        variable: Variable,
        sample_s: u32,
        #[serde(default)]
        interval: Option<u32>,
        #[serde(default)]
        values: Option<u32>,
    },
    /// OCPP 2.1: flush and close the periodic event stream `id` (`ClosePeriodicEventStream`);
    /// its monitor then reports with `NotifyEvent`, or is removed with `remove_monitor`.
    CloseEventStream {
        id: u32,
        #[serde(default)]
        remove_monitor: bool,
    },
    /// OCPP 2.1, C18: the driver pays with a card at the integrated payment terminal, which the
    /// payment service provider approves. The `DirectPayment` token (`psp_ref`, or a generated
    /// one) carries the `PaymentCtrlr.PaymentDetails` from `details` (or simulated values) and
    /// is authorized locally or, with `AuthorizeDirectPayment`, by `Authorize`; then it acts
    /// as `PresentToken`. `settlement` is what the terminal reports when the transaction ends.
    PayByCard {
        #[serde(default)]
        evse: Option<u32>,
        #[serde(default)]
        psp_ref: Option<String>,
        #[serde(default)]
        details: BTreeMap<String, String>,
        #[serde(default)]
        settlement: SettlementOutcome,
    },
    /// OCPP 2.1, C18.FR.08: send `VatNumberValidation`; an accepted number goes on the
    /// settlement of the card payment on `evse` (or of any EVSE without `evse`).
    ValidateVatNumber {
        vat_number: String,
        #[serde(default)]
        evse: Option<u32>,
    },
    /// OCPP 2.1, C25: the URL of the dynamic QR code for `evse`, from
    /// `WebPaymentsCtrlr.URLTemplate`, with the requested limits as query parameters. The
    /// outcome is a `Response` with `{"url": ...}`.
    WebPaymentUrl {
        evse: u32,
        #[serde(default)]
        max_energy_wh: Option<f64>,
        #[serde(default)]
        max_time_s: Option<i64>,
        #[serde(default)]
        max_cost: Option<f64>,
    },
    /// OCPP 2.1 (K29): the external system updates a Dynamic limit on `evse`: the profile
    /// `profile_id`, else a Dynamic `TxProfile` or `TxDefaultProfile` of the CSMS with
    /// `operationMode` `ExternalLimits` (of the EVSE, then a `TxDefaultProfile` of EVSE 0),
    /// else its own Dynamic profile (`LocalGeneration` with `local_generation`). `limit` is in
    /// the unit of that profile; a `unit` that differs is refused. Without one, `limit` (in
    /// `unit`, default `W`) becomes a new Dynamic profile of the external system, unless
    /// `SmartChargingCtrlr.ExternalConstraintsProfileDisallowed` is true. No `limit` renews
    /// the profile as it is. A change by more than `LimitChangeSignificance` sends
    /// `NotifyChargingLimit` and the command completes with its answer; otherwise with `Done`.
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
        /// OCPP 2.1 V2X (Q05): the setpoint of a profile with `operationMode`
        /// `ExternalSetpoint`, in its unit; negative discharges.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setpoint: Option<f64>,
    },
    /// ISO 15118 (K20.FR.01): the EV on `evse` announces a new departure time (`departure_s`
    /// from now) and/or target SoC and sends its charging needs again with
    /// `NotifyEVChargingNeeds`. Needs `--ev-iso15118`, `ISO15118Ctrlr.Enabled` and a
    /// transaction with the EV connected that has sent its token. Completes with the CSMS
    /// answer, or with `Done` when
    /// the needs wait for the connection or for queued events of the transaction.
    EvChargingNeeds {
        evse: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departure_s: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_soc: Option<u8>,
    },
    /// OCPP 2.1 battery swap (S04): the operator puts a battery into the empty slot `evse`.
    /// The slot reports `Occupied` and the battery charges in a transaction of its own. Needs
    /// `BatterySwapCtrlr.Enabled`. `soh` defaults to 100, `capacity_wh` to `--ev-battery-wh`
    /// (else 2000 Wh). The outcome is a `Response` with `evse` and `transaction_id`.
    BatteryIn {
        evse: u32,
        serial: String,
        soc: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        soh: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capacity_wh: Option<u32>,
    },
    /// OCPP 2.1 battery swap: the operator takes the battery out of slot `evse`; its
    /// transaction ends and the slot reports `Available`.
    BatteryOut { evse: u32 },
    /// OCPP 2.1 battery swap (S01-S03), one phase or several at once: with `id_token` the
    /// driver authorizes at the station (`Authorize`); `batteries` go into empty slots
    /// (`BatterySwap` `BatteryIn`) of the swap the station waits for (authorized here or by
    /// `RequestBatterySwap`), and as many charged batteries are offered; with `take` (the
    /// default) the driver takes the offered batteries (`BatteryOut`). The outcome is a
    /// `Response` with `status`, `request_id`, `phase` and the batteries that went `in` and
    /// `out`; `status` is `Rejected` with `NoBatteryAvailable` when no charged battery is
    /// there.
    BatterySwap {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id_token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_type: Option<IdTokenType>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        batteries: Vec<super::BatteryInput>,
        #[serde(default = "take_by_default")]
        take: bool,
    },
    /// Arm an answer for the next inbound CALLs of one action (a scenario `reply` step). See
    /// [`crate::station::scripted_reply`]; the action name is checked against the 2.0.1
    /// registry.
    ArmScriptedReply { reply: ScriptedReply },
    /// Remove every armed scripted reply. The outcome is a `Response` whose payload lists the
    /// ones that were not fully used: `{"unused":[{"tag":..,"action":..,"remaining":..}]}`.
    ClearScriptedReplies,
    /// Make a key pair and a CSR and send `SignCertificate` (A03). It starts the back-off of
    /// `CertSigningWaitMinimum` and `CertSigningRepeatTimes`; the outcome is the answer to the
    /// first `SignCertificate`. A V2G request needs `ISO15118Ctrlr.SeccId`.
    RequestCertificate {
        #[serde(default)]
        certificate_type: CertificateRequestKind,
    },
    /// Send `GetCertificateStatus` for every certificate of the V2G chain that names an OCSP
    /// responder (M06). The outcome is the last answer; without a V2G certificate or a
    /// responder the command fails.
    CertificateStatus,
    /// Send `Get15118EVCertificate` with an EXI request of the EV (M01, M02). On OCPP 2.1 the
    /// request is repeated while contract certificates remain (at most 16 times); the outcome
    /// is the last answer. `max_chains` is OCPP 2.1 only; `schema_version` defaults to
    /// `urn:iso:15118:2:2013:MsgDef`. It fails while
    /// `ISO15118Ctrlr.ContractCertificateInstallationEnabled` is `false`.
    EvCertificate {
        action: CertificateAction,
        exi_request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema_version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chains: Option<i32>,
    },
    /// Stop the station: close the connection gracefully, flush state, end the actor.
    Shutdown,
}

impl Command2 {
    /// Stable snake_case name (the serde tag), for logs and error messages.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
            Self::Reconnect => "reconnect",
            Self::CheckSubprotocol => "check_subprotocol",
            Self::PowerOff => "power_off",
            Self::PowerOn => "power_on",
            Self::Boot => "boot",
            Self::Heartbeat => "heartbeat",
            Self::CancelCall { .. } => "cancel_call",
            Self::PlugIn { .. } => "plug_in",
            Self::Unplug { .. } => "unplug",
            Self::SetEvReady { .. } => "set_ev_ready",
            Self::PlugLoose { .. } => "plug_loose",
            Self::UnplugStation { .. } => "unplug_station",
            Self::Park { .. } => "park",
            Self::Unpark { .. } => "unpark",
            Self::PresentToken { .. } => "present_token",
            Self::PresentMasterPass { .. } => "present_master_pass",
            Self::SelectMasterPass { .. } => "select_master_pass",
            Self::Authorize { .. } => "authorize",
            Self::StopTransaction { .. } => "stop_transaction",
            Self::AdvanceMeter { .. } => "advance_meter",
            Self::SetChargingState { .. } => "set_charging_state",
            Self::Fault { .. } => "fault",
            Self::ClearFault { .. } => "clear_fault",
            Self::StatusNotification { .. } => "status_notification",
            Self::SendSecurityEvent { .. } => "send_security_event",
            Self::DataTransfer { .. } => "data_transfer",
            Self::SendRaw { .. } => "send_raw",
            Self::SetVariable { .. } => "set_variable",
            Self::SampleMeter { .. } => "sample_meter",
            Self::SetExternalLimit { .. } => "set_external_limit",
            Self::SetTransactionLimit { .. } => "set_transaction_limit",
            Self::SetPriorityCharging { .. } => "set_priority_charging",
            Self::ClearExternalLimit { .. } => "clear_external_limit",
            Self::DerAlarm { .. } => "der_alarm",
            Self::OpenEventStream { .. } => "open_event_stream",
            Self::CloseEventStream { .. } => "close_event_stream",
            Self::PayByCard { .. } => "pay_by_card",
            Self::ValidateVatNumber { .. } => "validate_vat_number",
            Self::WebPaymentUrl { .. } => "web_payment_url",
            Self::UpdateExternalLimit { .. } => "update_external_limit",
            Self::EvChargingNeeds { .. } => "ev_charging_needs",
            Self::BatteryIn { .. } => "battery_in",
            Self::BatteryOut { .. } => "battery_out",
            Self::BatterySwap { .. } => "battery_swap",
            Self::ArmScriptedReply { .. } => "arm_scripted_reply",
            Self::ClearScriptedReplies => "clear_scripted_replies",
            Self::RequestCertificate { .. } => "request_certificate",
            Self::CertificateStatus => "certificate_status",
            Self::EvCertificate { .. } => "ev_certificate",
            Self::Shutdown => "shutdown",
        }
    }

    /// Whether the answer waits on a CALL. A ticketed command of this kind waits for the
    /// connection's CALL queue to go idle before it runs, so it can still be withdrawn until
    /// then (see [`crate::ticket`]). Every new command must be classified here.
    pub fn awaits_call(&self) -> bool {
        match self {
            Self::Boot
            | Self::Heartbeat
            | Self::PresentToken { .. }
            | Self::PresentMasterPass { .. }
            | Self::Authorize { .. }
            | Self::StatusNotification { .. }
            | Self::SendSecurityEvent { .. }
            | Self::SendRaw { .. }
            | Self::DataTransfer { .. }
            | Self::SetExternalLimit { .. }
            | Self::ClearExternalLimit { .. }
            | Self::RequestCertificate { .. }
            | Self::CertificateStatus
            | Self::EvCertificate { .. }
            | Self::DerAlarm { .. }
            | Self::OpenEventStream { .. }
            | Self::CloseEventStream { .. }
            | Self::PayByCard { .. }
            | Self::ValidateVatNumber { .. }
            | Self::UpdateExternalLimit { .. }
            | Self::EvChargingNeeds { .. }
            | Self::BatterySwap { .. } => true,
            Self::Connect
            | Self::Disconnect
            | Self::Reconnect
            | Self::CheckSubprotocol
            | Self::PowerOff
            | Self::PowerOn
            | Self::CancelCall { .. }
            | Self::PlugIn { .. }
            | Self::Unplug { .. }
            | Self::SetEvReady { .. }
            | Self::PlugLoose { .. }
            | Self::UnplugStation { .. }
            | Self::SelectMasterPass { .. }
            | Self::Park { .. }
            | Self::Unpark { .. }
            | Self::StopTransaction { .. }
            | Self::AdvanceMeter { .. }
            | Self::SetChargingState { .. }
            | Self::Fault { .. }
            | Self::ClearFault { .. }
            | Self::SetVariable { .. }
            | Self::SampleMeter { .. }
            | Self::SetTransactionLimit { .. }
            | Self::SetPriorityCharging { .. }
            | Self::WebPaymentUrl { .. }
            | Self::BatteryIn { .. }
            | Self::BatteryOut { .. }
            | Self::ArmScriptedReply { .. }
            | Self::ClearScriptedReplies
            | Self::Shutdown => false,
        }
    }
}

fn take_by_default() -> bool {
    true
}

/// What a successfully handled command produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome2 {
    /// Done; nothing to report.
    Done,
    /// The station declined the requested change.
    Rejected { reason: String },
    /// A CALL was answered: its CALLRESULT payload.
    Response { payload: Value },
    /// A transaction started on `evse`.
    TransactionStarted { evse: u32, transaction_id: String },
    /// An authorization finished. `status` is the `idTokenInfo` status; `id_token_info` the
    /// answer's `idTokenInfo` as received, when there was one.
    Authorized {
        status: String,
        id_token_info: Option<Value>,
    },
}
