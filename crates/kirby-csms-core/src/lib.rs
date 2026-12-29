//! OCPP 1.6J, 2.0.1 and 2.1 central system (CSMS) engine: a multi-station WebSocket server with a station
//! registry, bounded per-station frame history, an event stream, CSMS-originated CALLs and
//! scripted replies. No UI; a terminal tool or a load test drives it through [`CsmsHandle`].
//!
//! * Stations connect to `ws(s)://host:port/<any prefix>/<station id>`; see [`CsmsServer`]
//!   for identity, replacement and outbound-call rules.
//! * Inbound CALLs are checked against the schemas of the session's protocol
//!   ([`CsmsConfig::validate_inbound`]):
//!   an invalid payload gets a CALLERROR (a [`Fault`] on the same action still wins).
//! * Inbound CALLs get the canned answers of the test mock ([`default_reply`]), unless a
//!   [`Fault`] or a responder ([`CsmsHandle::respond`]) applies. Actions a charge point may
//!   not send get a `NotSupported` CALLERROR (known action names) or `NotImplemented` (unknown names).
//! * [`CsmsHandle::state`] is the per-station protocol read model ([`StationState`]: boot info,
//!   connector statuses, transactions with meter readings); [`CsmsEvent::StateChanged`] tells
//!   when it changed. [`CsmsHandle::call_typed`] and the command helpers (`reset`,
//!   `remote_start_transaction`, ...) send typed, schema-checked commands.
//! * With [`CsmsConfig::signing_ca`] the engine signs the CSR of every `SignCertificate` it
//!   answers `Accepted` and sends `CertificateSigned` ([`SigningCa`]);
//!   [`CsmsHandle::sign_certificate`] signs a station's last CSR again.
//! * [`CsmsHandle::subscribe`] streams [`CsmsEvent`]s; [`CsmsHandle::stations`] and
//!   [`CsmsHandle::history`] are the read model.
//!
//! # Example
//!
//! ```no_run
//! use kirby_csms_core::{CsmsConfig, CsmsError, CsmsEvent, CsmsServer};
//! use serde_json::json;
//!
//! # async fn run() -> Result<(), CsmsError> {
//! let csms = CsmsServer::start(CsmsConfig::new("0.0.0.0:9000".parse().unwrap())).await?;
//! let mut events = csms.subscribe();
//! while let Ok(event) = events.recv().await {
//!     if let CsmsEvent::Connected { station, .. } = event {
//!         let reply = csms
//!             .call(&station, "ChangeConfiguration", json!({ "key": "HeartbeatInterval", "value": "60" }))
//!             .await?;
//!         println!("{station}: {}", reply.to_json_string());
//!     }
//! }
//! csms.shutdown().await;
//! # Ok(())
//! # }
//! ```

mod auth;
mod config;
mod defaults;
mod defaults201;
mod defaults21;
mod error;
mod event;
mod fault;
mod gate;
mod ids;
mod observe;
mod policy;
pub mod registry;
mod rules;
mod schemas;
mod server;
mod signing;
mod state;
mod state201;
mod state21;
mod state_needs;
mod tls;
mod typed;

pub use config::{CsmsConfig, SecurityPolicy, SecurityProfile, UpstreamConfig};
pub use defaults::{
    ACTIONS_PROTOCOL, CHARGE_POINT_ACTIONS, default_reply, default_reply_for,
    is_charge_point_action, is_charge_point_action_for,
};
pub use error::CsmsError;
pub use event::{CsmsEvent, Direction, DisconnectReason, FrameEntry, StationInfo};
pub use fault::{Fault, Reply, Responder};
pub use kirby_ocpp_core::ocpp::{ErrorCode, Frame, Protocol};
pub use observe::{
    MAX_OBSERVED_ID_TAG, Observation, ObserveError, ObservedIdToken, Observer, SessionId,
};
pub use policy::{SubprotocolPolicy, TransactionIdAllocator, TransactionIds};
pub use rules::{
    FaultInfo, MAX_FAULT_BYTES, MAX_FAULTS, MAX_FAULTS_PER_STATION, MAX_RULE_BYTES,
    MAX_RULES_PER_STATION, MAX_SCOPED_RULES, RuleInfo, Scope, reply_kind,
};
pub use server::{
    ConnectedSession, CsmsHandle, CsmsServer, DeferredSigning, HistoryPage, InitError,
    MAX_DEFERRED_REQUESTS, MAX_STATION_ID_LEN, OfflineHold, OutstandingCall, PasswordChange,
    ProfileRoute, ProfileWatch, ReconnectTiming, StartOptions, event_frame, station_id_from_path,
};
pub use signing::{CheckedCsr, DEFAULT_VALID_DAYS, MAX_VALID_DAYS, SignOptions, SigningCa};
pub use state::{ActiveTransaction, InferredStop, TransactionId, TransactionRow};
pub use state::{
    BootInfo, CertificateRequest, ConnectorState, InstalledCertificates, LogReport,
    MAX_ACTIVE_TRANSACTIONS, MAX_CONNECTORS, MAX_INSTALLED_CERTIFICATES, MAX_SECURITY_EVENTS,
    Reported, SecurityEventRecord, SignedFirmwareReport, StationState, TransactionRecord,
    TransactionStatus,
};
pub use state_needs::{EvChargingNeeds2, MAX_NEEDS_EVSES, MAX_NEEDS_SUMMARY_LEN};
pub use state21::{
    BatterySwap21, DerAlarm21, EventStream21, MAX_BATTERY_SWAPS, MAX_DER_RECORDS,
    MAX_EVENT_STREAMS, MAX_PAYMENT_RECORDS, MAX_SWAP_BATTERIES, Settlement21, State21,
    SwapBattery21, VatNumber21,
};
pub use state201::{
    Connector2State, Counters2, EvseState, MAX_METER_EVSES, MAX_REPORT_ROWS, MAX_SEQ_RANGES,
    MeterReading, ReportInfo, ReportRow, SeqTracker, StationState2, Tx2Record, TxCost, TxLimit,
};
pub use tls::{server_config_from_pem, server_config_with_client_ca};
