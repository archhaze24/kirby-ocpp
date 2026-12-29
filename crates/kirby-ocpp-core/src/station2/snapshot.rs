//! The read model of an OCPP 2.0.1 station: an immutable copy of its state for UIs.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::TransactionLimit2;
use super::network::NetworkView;
use super::payment::PaymentView;
use crate::config::StationConfig;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{BootReason, ConnectorStatus, Mutability, RegistrationStatus};
use crate::ocpp::v2::types::ChargingState;
use crate::pki::x509::CertificateSummary;
use crate::ws::{ClientCertificate, ConnectionState};

/// The OCPP 2.x version a station built from `config` speaks: 2.1 when `config` asks for it,
/// else 2.0.1. Schemas, the action catalog and the reported protocol follow it.
pub(super) fn wire_protocol(config: &StationConfig) -> Protocol {
    if config.protocol == Protocol::V21 {
        Protocol::V21
    } else {
        Protocol::V201
    }
}

/// Correlates a local scenario with the boot on this connection.
#[derive(Clone, Default, PartialEq)]
pub struct BootCall(pub(crate) Option<Arc<str>>);

impl std::fmt::Debug for BootCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootCall").finish_non_exhaustive()
    }
}

/// Snapshot of the whole station.
///
/// `variables` lists station-level device-model variables only (at most 256); per-EVSE and
/// per-connector variables are reachable through `GetVariables`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot2 {
    pub charge_point_id: String,
    /// The WebSocket subprotocol token of the station: `ocpp2.0.1` or `ocpp2.1`.
    pub protocol: String,
    pub connection: ConnectionState,
    /// Result of the last `BootNotification`; `None` before any boot.
    pub registration: Option<RegistrationStatus>,
    /// Reason of the last `BootNotification` sent.
    pub boot_reason: Option<BootReason>,
    /// Effective heartbeat interval: from `BootNotification.conf`, else the configured fallback.
    pub heartbeat_interval_secs: u32,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Availability of the whole station.
    pub availability_operative: bool,
    /// EVSEs `1..=n`, ordered by id.
    pub evses: Vec<EvseSnapshot>,
    /// EVSEs on the master pass selection screen. Empty when no selection is pending.
    #[serde(default)]
    pub master_pass_evses: Vec<u32>,
    /// The simulated station is waiting for power to return.
    #[serde(default)]
    pub powered_off: bool,
    /// Transaction events waiting to be delivered.
    pub queued_events: u32,
    pub variables: Vec<VariableView>,
    /// Why the automatic reconnect loop ended; `None` while the link is up, retrying or
    /// closed on purpose. Cleared by the next `Connect`.
    #[serde(default)]
    pub reconnect_stopped: Option<String>,
    /// `SecurityProfile` (0..=3).
    pub security_profile: u8,
    /// The current connection sent Basic authentication matching A_01 for this station.
    #[serde(skip)]
    pub basic_auth: bool,
    /// For an isolated bootstrap run, did this connection use the one password
    /// replacement accepted through `SetVariables`? No value means no such evidence.
    #[serde(skip)]
    pub(crate) basic_auth_updated: Option<bool>,
    /// The latest boot sent on this Basic authenticated connection.
    #[serde(skip)]
    pub basic_auth_boot: BootCall,
    /// The client leaf used by the current verified profile 3 connection, excluding fallback.
    #[serde(skip)]
    pub(crate) client_certificate: Option<ClientCertificate>,
    /// The current installed leaf can change before the old connection closes.
    #[serde(skip)]
    pub(crate) installed_client_certificate: Option<ClientCertificate>,
    /// The V2G leaf, independent of the client certificate used for the CSMS.
    #[serde(skip)]
    pub(crate) installed_v2g_certificate: Option<ClientCertificate>,
    /// Version of the Local Authorization List; `0` while no list was ever sent.
    #[serde(default)]
    pub local_list_version: i32,
    /// Tokens in the Local Authorization List.
    #[serde(default)]
    pub local_list_entries: usize,
    /// Charging profiles installed, external constraints included.
    #[serde(default)]
    pub charging_profiles: usize,
    /// Installed certificates: the root certificates, the charging station certificate (with
    /// the previous one while a renewed one is unproven) and the V2G certificate chain. Never
    /// key material.
    #[serde(default)]
    pub certificates: Vec<CertificateSummary>,
    /// `SignCertificate` back-off series in progress (at most one per certificate kind).
    #[serde(default)]
    pub pending_certificate_requests: u32,
    /// Security events not yet answered by the CSMS.
    #[serde(default)]
    pub pending_security_events: u32,
    /// OCPP 2.1 DER controls the station stores (at most 24), in the order they were set.
    #[serde(default)]
    pub der_controls: Vec<DerControlView>,
    /// The OCPP 2.1 DER alarm in force, reported with `NotifyDERAlarm`.
    #[serde(default)]
    pub der_alarm: Option<DerAlarmView>,
    /// OCPP 2.1 hardwired monitors with a periodic event stream (at most 16).
    #[serde(default)]
    pub event_streams: Vec<EventStreamView>,
    /// OCPP 2.1 payments: card sessions, web payments and settlements waiting to be sent.
    #[serde(default)]
    pub payment: PaymentView,
    /// Network connection profiles: the slot in use, the priority and the configured slots
    /// (never a password).
    #[serde(default)]
    pub network: NetworkView,
    /// OCPP 2.1 battery swap: the batteries in the slots and the swap in progress.
    #[serde(default)]
    pub battery_swap: super::BatterySwapView,
}

/// An OCPP 2.1 DER control as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerControlView {
    pub id: String,
    /// The `DERControlEnumType` value.
    pub control_type: String,
    pub is_default: bool,
    pub is_superseded: bool,
    /// The control runs now: a scheduled control in its time window, or the default one while
    /// no scheduled control of its type runs.
    pub active: bool,
    pub priority: i64,
    /// Scheduled controls only.
    pub start_time: Option<DateTime<Utc>>,
    /// Scheduled controls only, in seconds.
    pub duration_s: Option<f64>,
}

/// The OCPP 2.1 DER alarm in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerAlarmView {
    pub control_type: String,
    pub grid_event_fault: String,
    pub since: DateTime<Utc>,
}

/// An OCPP 2.1 hardwired monitor and its periodic event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventStreamView {
    /// The stream id (`constantStreamData.id`).
    pub id: u32,
    pub variable_monitoring_id: u32,
    pub component: String,
    pub evse: Option<u32>,
    pub connector: Option<u32>,
    pub variable: String,
    /// The variable instance.
    pub instance: Option<String>,
    /// Seconds between two values of the monitor.
    pub sample_s: u32,
    pub interval: Option<u32>,
    pub values: Option<u32>,
    /// `opening` (waiting for the CSMS), `open`, or `monitor` (no stream: each value goes out
    /// as `NotifyEvent`).
    pub state: String,
    /// Values waiting to be sent.
    pub buffered: usize,
}

fn ev_ready_by_default() -> bool {
    true
}

/// A local or remote authorization waiting for a transaction start point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAuthorization {
    pub id_token: String,
    pub remote_start_id: Option<i32>,
    /// EV connection deadline. Once the EV connects, the station can wait for power.
    pub expires_at: Option<DateTime<Utc>>,
}

/// The latest transaction to end on this EVSE. A running estimate is never a final price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastTransaction {
    pub transaction_id: String,
    /// Local total including tax, otherwise the total in the reply to `Ended`.
    pub total_cost: Option<f64>,
    pub cost_currency: Option<String>,
}

/// State of one EVSE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts about one EVSE, as the API shows them"
)]
pub struct EvseSnapshot {
    pub id: u32,
    pub operative: bool,
    pub connectors: Vec<ConnectorSnapshot2>,
    pub transaction: Option<TransactionSnapshot>,
    /// Kept in memory until the next transaction starts on this EVSE.
    #[serde(default)]
    pub last_transaction: Option<LastTransaction>,
    #[serde(default)]
    pub pending_authorization: Option<PendingAuthorization>,
    /// Simulated meter, Wh.
    pub meter_wh: u64,
    /// EV battery SoC in percent during an active modeled transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev_soc: Option<u8>,
    /// The reservation that holds this EVSE; `None` when none is in force.
    #[serde(default)]
    pub reservation: Option<ReservationView2>,
    /// Power in watts the charging profiles in force allow on this EVSE; `None` when no
    /// profile limits it below the nominal power.
    #[serde(default)]
    pub offered_w: Option<f64>,
    /// An external constraint (`ChargingStationExternalConstraints`) covers this EVSE or the
    /// whole station.
    #[serde(default)]
    pub external_limit: bool,
    /// Whether the EV will accept energy when offered.
    #[serde(default = "ev_ready_by_default")]
    pub ev_ready: bool,
    /// The parking bay detector of the EVSE sees an EV.
    #[serde(default)]
    pub bay_occupied: bool,
    /// Limits of the ongoing transaction, when at least one is set.
    #[serde(default)]
    pub transaction_limit: Option<TransactionLimit2>,
    /// Trigger reason of the limit that suspended energy transfer.
    #[serde(default)]
    pub limit_reached: Option<String>,
    /// Local cost including tax, or the last cost reported by the CSMS.
    #[serde(default)]
    pub total_cost: Option<f64>,
    /// Currency of total_cost (ISO 4217), when known.
    #[serde(default)]
    pub cost_currency: Option<String>,
    #[serde(default)]
    pub tariff_id: Option<String>,
    #[serde(default)]
    pub default_tariff_id: Option<String>,
    /// Priority charging is active for the ongoing transaction.
    #[serde(default)]
    pub priority_charging: bool,
    /// ISO 15118: the answer of the CSMS to the last `NotifyEVChargingNeeds` of the ongoing
    /// transaction (`Pending` while unanswered); `None` before the needs went out.
    #[serde(default)]
    pub ev_needs_status: Option<String>,
    /// OCPP 2.1 V2X: the export register (the energy EVs gave back), Wh.
    #[serde(default)]
    pub export_wh: u64,
    /// OCPP 2.1 V2X: the operation mode of the ongoing transaction; `None` outside one.
    #[serde(default)]
    pub operation_mode: Option<String>,
    /// The power of the EVSE in watts; negative while the EV discharges.
    #[serde(default)]
    pub power_w: f64,
}

/// A reservation as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationView2 {
    pub id: i32,
    /// The text of the reserved token.
    pub id_token: String,
    pub expires_at: DateTime<Utc>,
}

/// The station end of a removable cable. The EV end is independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketCable {
    Empty,
    Unlocked,
    Locked,
    Loose,
    LockFailed,
}

/// State of one connector of an EVSE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSnapshot2 {
    pub id: u32,
    pub status: ConnectorStatus,
    pub ev_connected: bool,
    /// `None` for a permanently attached cable.
    #[serde(default)]
    pub socket_cable: Option<SocketCable>,
    pub fault: bool,
}

/// The transaction running on an EVSE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionSnapshot {
    pub transaction_id: String,
    /// `seqNo` of the next `TransactionEvent`.
    pub next_seq_no: i32,
    pub charging_state: ChargingState,
    pub id_token: Option<String>,
    pub started_at: DateTime<Utc>,
    /// Energy delivered in this transaction, Wh.
    pub energy_wh: u64,
    pub remote_start_id: Option<i32>,
}

/// One device-model variable as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableView {
    pub component: String,
    pub instance: Option<String>,
    pub variable: String,
    /// `None` for a write-only variable.
    pub value: Option<String>,
    pub mutability: Mutability,
}

impl Snapshot2 {
    /// The state of a station that has just been created from `config`.
    pub fn initial(config: &StationConfig) -> Self {
        Self {
            charge_point_id: config.charge_point_id.clone(),
            protocol: wire_protocol(config).token().to_owned(),
            connection: ConnectionState::Disconnected,
            registration: None,
            boot_reason: None,
            heartbeat_interval_secs: config.heartbeat_interval_secs,
            last_heartbeat_at: None,
            availability_operative: true,
            evses: Vec::new(),
            master_pass_evses: Vec::new(),
            powered_off: false,
            queued_events: 0,
            variables: Vec::new(),
            reconnect_stopped: None,
            security_profile: 0,
            basic_auth: false,
            basic_auth_updated: None,
            basic_auth_boot: BootCall::default(),
            client_certificate: None,
            installed_client_certificate: None,
            installed_v2g_certificate: None,
            local_list_version: 0,
            local_list_entries: 0,
            charging_profiles: 0,
            certificates: Vec::new(),
            pending_certificate_requests: 0,
            pending_security_events: 0,
            der_controls: Vec::new(),
            der_alarm: None,
            event_streams: Vec::new(),
            payment: PaymentView::default(),
            network: NetworkView::default(),
            battery_swap: super::BatterySwapView::default(),
        }
    }

    /// `true` once a `BootNotification` was `Accepted`.
    pub fn booted(&self) -> bool {
        self.registration == Some(RegistrationStatus::Accepted)
    }

    /// An EVSE by id.
    pub fn evse(&self, id: u32) -> Option<&EvseSnapshot> {
        self.evses.iter().find(|evse| evse.id == id)
    }
}
