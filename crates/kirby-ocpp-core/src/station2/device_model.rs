//! The device model: variables, their values and the typed accessors the other modules read.
//!
//! The variables are described by one static table ([`TABLE`]); values live in
//! [`DeviceModel`]. A variable is `Station` scoped (one row), `Evse` scoped (one row per EVSE)
//! or `Connector` scoped (one row per EVSE, each EVSE has one connector). Only the `Actual`
//! attribute is supported. Live variables are computed on read from the actor state.
//!
//! `BasicAuthPassword` is write-only: it never appears in a read, a report, a snapshot view,
//! a persisted value or a `Debug` print.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::actor::{Station2Actor, TimerKey2};
use super::battery_swap::CartridgeVar;
use super::iso15118::ConnectedEvVar;
use super::smart_charging::MAX_PROFILES;
use super::snapshot::VariableView;
use super::snapshot::wire_protocol;
use super::types::{ItemsPer, LiveVar, Reply2, StartStopPoint};
use crate::config::{StationConfig, StationHardware};
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{
    ChargingRateUnit, ComponentCriterion, ComponentVariable, DataType, Mutability,
    NotifyReportRequest, ReportBase, ReportData, VariableAttribute, VariableCharacteristics,
};
use crate::ocpp::v2::types::{
    AttributeType, Component, Evse as EvseRef, Measurand, Variable, WireEnum,
};
use crate::ocpp::v2::{
    MAX_PASSWORD_CHARS, MIN_PASSWORD_CHARS, basic_auth_password_length_ok, is_basic_auth_password,
};
use crate::station::LogLevel;
use crate::station2::command::Outcome2;

/// The values that differ from their defaults and are not secret, keyed by
/// `Component.Variable` text, with `.Instance` appended for an instanced variable.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceModelPersist {
    pub values: BTreeMap<String, String>,
}

/// Bound of `Snapshot2::variables`.
const MAX_VIEWS: usize = 256;
pub(super) const PLUG_LOCK: &str = "ConnectorPlugRetentionLock";
const RETRY_MINIMUM: VarSpec = int(OCPP, "RetryBackOffWaitMinimum", Dflt::RetryMinimum)
    .rw()
    .u("s")
    .lo(1);
const FIXED_UNLOCK: VarSpec = flag(OCPP, "UnlockOnEVSideDisconnect", "false");
const BASIC_GET_LIMIT: VarSpec = int(DEVICE, "ItemsPerMessage", Fixed("4"))
    .at("GetVariables")
    .lo(1);
const BASIC_RATE_UNIT: VarSpec = members(SMART, "RateUnit", "A", "A,W");
const BASIC_RESERVATIONS: VarSpec = flag(RESERVATION, "NonEvseSpecific", "false");

const AVAILABILITY: &str = "Available,Occupied,Reserved,Unavailable,Faulted";
const POINTS: &str = "Authorized,EVConnected,PowerPathClosed,EnergyTransfer,ParkingBayOccupancy";
#[cfg(not(target_arch = "wasm32"))]
const START_POINTS: &str =
    "Authorized,EVConnected,PowerPathClosed,EnergyTransfer,ParkingBayOccupancy,DataSigned";
#[cfg(target_arch = "wasm32")]
const START_POINTS: &str = POINTS;
const MEASURANDS: &str = "Energy.Active.Import.Register,Power.Active.Import,Current.Import,Voltage";
const EV_MEASURANDS: &str =
    "Energy.Active.Import.Register,Power.Active.Import,Current.Import,Voltage,Power.Offered,SoC";

/// Which components a variable belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Station,
    Evse,
    Connector,
}

/// Where the default of a variable comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dflt {
    Fixed(&'static str),
    /// `--heartbeat`.
    Heartbeat,
    /// `--call-timeout-ms`, in seconds.
    CallTimeout,
    /// `--ws-ping`.
    WsPing,
    /// `--reconnect-initial-ms`, reported in whole seconds.
    RetryMinimum,
    /// Doublings to reach `--reconnect-max-ms`.
    RetryRepeats,
    /// `--phases`.
    Phases,
    /// `--additional-root-certificate-check`.
    AdditionalRootCheck,
    EvseReset,
    ConnectorType,
}
use Dflt::{AdditionalRootCheck, CallTimeout, Fixed, Heartbeat, Phases, WsPing};

/// One variable of the device model (without a description).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct VarSpec {
    pub component: &'static str,
    pub scope: Scope,
    pub instance: Option<&'static str>,
    pub variable: &'static str,
    pub data_type: DataType,
    pub mutability: Mutability,
    pub unit: Option<&'static str>,
    pub min: Option<i32>,
    pub max: Option<i32>,
    pub values_list: Option<&'static str>,
    pub default: Dflt,
    pub supports_monitoring: bool,
    /// Computed from the actor state on every read. The ids are bound per EVSE and connector.
    pub live: Option<LiveVar>,
    /// A list may be empty or an optional integer may be unset.
    pub empty_ok: bool,
    v21_only: bool,
}

impl VarSpec {
    const fn rw(mut self) -> Self {
        self.mutability = Mutability::ReadWrite;
        self
    }
    const fn wo(mut self) -> Self {
        self.mutability = Mutability::WriteOnly;
        self
    }
    const fn at(mut self, instance: &'static str) -> Self {
        self.instance = Some(instance);
        self
    }
    const fn u(mut self, unit: &'static str) -> Self {
        self.unit = Some(unit);
        self
    }
    const fn lo(mut self, min: i32) -> Self {
        self.min = Some(min);
        self
    }
    const fn hi(mut self, max: i32) -> Self {
        self.max = Some(max);
        self
    }
    const fn opts(mut self, values: &'static str) -> Self {
        self.values_list = Some(values);
        self
    }
    const fn live(mut self, live: LiveVar) -> Self {
        self.live = Some(live);
        self
    }
    const fn empty(mut self) -> Self {
        self.empty_ok = true;
        self
    }
    const fn v21_only(mut self) -> Self {
        self.v21_only = true;
        self
    }

    /// `Component.Variable[.Instance]`: the key of persisted values.
    fn key(&self) -> String {
        match self.instance {
            Some(instance) => format!("{}.{}.{instance}", self.component, self.variable),
            None => format!("{}.{}", self.component, self.variable),
        }
    }

    #[cfg(test)]
    fn is_list(&self) -> bool {
        matches!(
            self.data_type,
            DataType::MemberList | DataType::SequenceList
        )
    }
}

const fn row(
    component: &'static str,
    scope: Scope,
    variable: &'static str,
    data_type: DataType,
    default: Dflt,
) -> VarSpec {
    VarSpec {
        component,
        scope,
        instance: None,
        variable,
        data_type,
        mutability: Mutability::ReadOnly,
        unit: None,
        min: None,
        max: None,
        values_list: None,
        default,
        supports_monitoring: false,
        live: None,
        empty_ok: false,
        v21_only: false,
    }
}

/// A station-level boolean.
const fn flag(c: &'static str, v: &'static str, d: &'static str) -> VarSpec {
    row(c, Scope::Station, v, DataType::Boolean, Fixed(d))
}
/// A station-level integer, at least 0.
const fn int(c: &'static str, v: &'static str, d: Dflt) -> VarSpec {
    row(c, Scope::Station, v, DataType::Integer, d).lo(0)
}
/// A station-level text.
const fn text(c: &'static str, v: &'static str, d: &'static str) -> VarSpec {
    row(c, Scope::Station, v, DataType::String, Fixed(d))
}
/// A station-level member list.
const fn members(c: &'static str, v: &'static str, d: &'static str, all: &'static str) -> VarSpec {
    row(c, Scope::Station, v, DataType::MemberList, Fixed(d)).opts(all)
}
/// A station-level decimal, at least 0.
const fn decimal(c: &'static str, v: &'static str, d: &'static str) -> VarSpec {
    row(c, Scope::Station, v, DataType::Decimal, Fixed(d)).lo(0)
}
/// `V2X`: the component of the OCPP 2.1 V2X settings.
const V2X: &str = super::iso15118::V2X;
/// The measurands the 2.x station produces on OCPP 2.1, export included.
const V2X_MEASURANDS: &str = "Energy.Active.Import.Register,Energy.Active.Export.Register,\
Power.Active.Import,Power.Active.Export,Current.Import,Current.Export,Voltage,Power.Offered,SoC";
/// `OperationModeEnumType`.
const OPERATION_MODES: &str = "Idle,ChargingOnly,CentralSetpoint,ExternalSetpoint,ExternalLimits,\
CentralFrequency,LocalFrequency,LocalLoadBalancing";
/// `EnergyTransferModeEnumType`.
const ENERGY_TRANSFER_MODES: &str = "AC_single_phase,AC_two_phase,AC_three_phase,DC,AC_BPT,\
AC_BPT_DER,AC_DER,DC_BPT,DC_ACDP,DC_ACDP_BPT,WPT";
/// A `V2XChargingCtrlr` measurand list of each EVSE for one operation mode (Q01.FR.33 to FR.35).
const fn v2x_measurands(variable: &'static str, mode: &'static str) -> VarSpec {
    row(V2X, Scope::Evse, variable, DataType::MemberList, Fixed(""))
        .opts(V2X_MEASURANDS)
        .at(mode)
        .rw()
        .empty()
        .v21_only()
}
/// A live `ConnectedEV` variable of each EVSE.
const fn connected_ev(v: &'static str, data_type: DataType, var: ConnectedEvVar) -> VarSpec {
    let default = if matches!(data_type, DataType::Boolean) {
        "false"
    } else {
        ""
    };
    row(
        super::iso15118::CONNECTED_EV,
        Scope::Evse,
        v,
        data_type,
        Fixed(default),
    )
    .live(LiveVar::ConnectedEv(0, var))
}

const CS: &str = "ChargingStation";
const OCPP: &str = "OCPPCommCtrlr";
const AUTH: &str = "AuthCtrlr";
const TOKEN_TYPES_21: &str = "Central,DirectPayment,eMAID,EVCCID,ISO14443,ISO15693,KeyCode,Local,MacAddress,NEVI,NoAuthorization,VIN";
const CACHE: &str = "AuthCacheCtrlr";
const LOCAL_LIST: &str = "LocalAuthListCtrlr";
const RESERVATION: &str = "ReservationCtrlr";
const SMART: &str = "SmartChargingCtrlr";
const TX: &str = "TxCtrlr";
pub(super) const TARIFF: &str = "TariffCostCtrlr";
const SAMPLED: &str = "SampledDataCtrlr";
const ALIGNED: &str = "AlignedDataCtrlr";
const DEVICE: &str = "DeviceDataCtrlr";
pub(super) const SECURITY: &str = "SecurityCtrlr";
pub(super) const ISO15118: &str = "ISO15118Ctrlr";
const CLOCK: &str = "ClockCtrlr";
pub(super) const PAYMENT: &str = "PaymentCtrlr";
pub(super) const WEB_PAYMENTS: &str = "WebPaymentsCtrlr";
pub(super) const BATTERY_SWAP: &str = "BatterySwapCtrlr";
const CARTRIDGE: &str = "BatteryCartridge";
const MAX_EXTERNAL_ID: &str = "MaxExternalConstraintsId";

/// The members of `PaymentCtrlr.PaymentDetails` (part 2, 2.4.1).
pub(super) const PAYMENT_DETAILS: &str = "PspRef,SessionRef,MerchantRef,PaymentBrand,ReadingMethod,PaymentRecognition,CardBin,CardLast4Digits,CardExpiryDate,HashedCardNr,WalletUserId";
/// Shortest and longest accepted `WebPaymentsCtrlr.SharedSecret`.
const SHARED_SECRET_CHARS: std::ops::RangeInclusive<usize> = 8..=255;

/// Whether `spec` is `SecurityCtrlr.BasicAuthPassword`.
pub(super) fn is_password_variable(spec: &VarSpec) -> bool {
    spec.component == SECURITY && spec.variable == "BasicAuthPassword"
}

/// New station and network profile passwords follow A00.FR.205 and A00.FR.304.
pub(super) fn check_basic_auth_password(value: &str) -> Result<(), (&'static str, String)> {
    if is_basic_auth_password(value) {
        return Ok(());
    }
    if basic_auth_password_length_ok(value) {
        return Err((
            "InvalidValue",
            "use only ASCII letters, digits and the characters * - _ = : + | @ .".to_owned(),
        ));
    }
    Err((
        "ValueOutOfRange",
        format!("the password needs {MIN_PASSWORD_CHARS} to {MAX_PASSWORD_CHARS} characters"),
    ))
}

/// Whether `spec` is `WebPaymentsCtrlr.SharedSecret`.
fn is_web_payment_secret(spec: &VarSpec) -> bool {
    spec.component == WEB_PAYMENTS && spec.variable == "SharedSecret"
}

/// Every variable of the station. Stored (non-live) values of `Station` rows are the only
/// ones that can change.
pub(crate) static TABLE: &[VarSpec] = &[
    // ChargingStation
    row(
        CS,
        Scope::Station,
        "AvailabilityState",
        DataType::OptionList,
        Fixed("Available"),
    )
    .opts(AVAILABILITY)
    .live(LiveVar::StationAvailability),
    row(
        CS,
        Scope::Station,
        "Available",
        DataType::Boolean,
        Fixed("true"),
    ),
    row(
        CS,
        Scope::Station,
        "SupplyPhases",
        DataType::Integer,
        Phases,
    )
    .lo(1)
    .hi(3),
    // EVSE
    row(
        "EVSE",
        Scope::Evse,
        "AvailabilityState",
        DataType::OptionList,
        Fixed("Available"),
    )
    .opts(AVAILABILITY)
    .live(LiveVar::EvseAvailability(0)),
    row(
        "EVSE",
        Scope::Evse,
        "Available",
        DataType::Boolean,
        Fixed("true"),
    ),
    row("EVSE", Scope::Evse, "Power", DataType::Decimal, Fixed("0"))
        .u("W")
        .lo(0)
        .live(LiveVar::EvsePower(0)),
    row(
        "EVSE",
        Scope::Evse,
        "SupplyPhases",
        DataType::Integer,
        Phases,
    )
    .lo(1)
    .hi(3),
    row(
        "EVSE",
        Scope::Evse,
        "AllowReset",
        DataType::Boolean,
        Dflt::EvseReset,
    ),
    // Connector
    row(
        "Connector",
        Scope::Connector,
        "AvailabilityState",
        DataType::OptionList,
        Fixed("Available"),
    )
    .opts(AVAILABILITY)
    .live(LiveVar::ConnectorAvailability(0, 0)),
    row(
        PLUG_LOCK,
        Scope::Connector,
        "Problem",
        DataType::Boolean,
        Fixed("false"),
    )
    .live(LiveVar::LockProblem(0)),
    row(
        "Connector",
        Scope::Connector,
        "Available",
        DataType::Boolean,
        Fixed("true"),
    ),
    row(
        "Connector",
        Scope::Connector,
        "ConnectorType",
        DataType::String,
        Dflt::ConnectorType,
    ),
    row(
        "Connector",
        Scope::Connector,
        "SupplyPhases",
        DataType::Integer,
        Phases,
    )
    .lo(1)
    .hi(3),
    // ClockCtrlr
    row(
        CLOCK,
        Scope::Station,
        "DateTime",
        DataType::DateTime,
        Fixed(""),
    )
    .live(LiveVar::DateTime),
    row(
        CLOCK,
        Scope::Station,
        "TimeSource",
        DataType::SequenceList,
        Fixed("Heartbeat"),
    )
    .opts("Heartbeat,NTP,GPS,RealTimeClock,MobileNetwork,RadioTimeTransmitter")
    .rw(),
    // OCPPCommCtrlr
    int(OCPP, "HeartbeatInterval", Heartbeat).rw().u("s").lo(1),
    int(OCPP, "MessageTimeout", CallTimeout)
        .at("Default")
        .u("s")
        .lo(1)
        .hi(86_400),
    int(OCPP, "MessageAttempts", Fixed("3"))
        .at("TransactionEvent")
        .rw()
        .lo(1)
        .hi(1_000),
    int(OCPP, "MessageAttemptInterval", Fixed("60"))
        .at("TransactionEvent")
        .rw()
        .u("s")
        .hi(86_400),
    int(OCPP, "OfflineThreshold", Fixed("60")).rw().u("s"),
    RETRY_MINIMUM,
    int(OCPP, "RetryBackOffRandomRange", Fixed("0")).rw().u("s"),
    int(OCPP, "RetryBackOffRepeatTimes", Dflt::RetryRepeats).rw(),
    int(OCPP, "WebSocketPingInterval", WsPing).rw().u("s"),
    int(OCPP, "ResetRetries", Fixed("3")).rw().hi(1_000),
    flag(OCPP, "UnlockOnEVSideDisconnect", "true").rw(),
    members(
        OCPP,
        "FileTransferProtocols",
        "HTTPS",
        "FTP,FTPS,HTTP,HTTPS,SFTP",
    ),
    row(
        OCPP,
        Scope::Station,
        "NetworkConfigurationPriority",
        DataType::SequenceList,
        Fixed("0"),
    )
    .opts(super::network::PRIORITY_VALUES)
    .rw(),
    int(OCPP, "NetworkProfileConnectionAttempts", Fixed("1")).rw(),
    int(OCPP, "ActiveNetworkProfile", Fixed("0"))
        .hi(2)
        .live(LiveVar::ActiveNetworkProfile),
    flag(OCPP, "QueueAllMessages", "false").rw(),
    // AuthCtrlr
    flag(AUTH, "Enabled", "true").rw(),
    members(
        AUTH,
        "SupportedIdTokenTypes",
        TOKEN_TYPES_21,
        TOKEN_TYPES_21,
    )
    .v21_only(),
    flag(AUTH, "AuthorizeRemoteStart", "true").rw(),
    flag(AUTH, "LocalAuthorizeOffline", "true").rw(),
    flag(AUTH, "LocalPreAuthorize", "false").rw(),
    flag(AUTH, "OfflineTxForUnknownIdEnabled", "false").rw(),
    flag(AUTH, "DisableRemoteAuthorization", "false").rw(),
    text(AUTH, "MasterPassGroupId", "").rw().empty(),
    // LocalAuthListCtrlr
    flag(LOCAL_LIST, "Enabled", "true").rw(),
    flag(LOCAL_LIST, "Available", "true"),
    int(LOCAL_LIST, "Entries", Fixed("0"))
        .hi(1_000)
        .live(LiveVar::LocalListEntries),
    int(LOCAL_LIST, "ItemsPerMessage", Fixed("1000")),
    int(LOCAL_LIST, "BytesPerMessage", Fixed("262144")),
    flag(LOCAL_LIST, "SupportsExpiryDateTime", "true"),
    flag(LOCAL_LIST, "DisablePostAuthorize", "false").rw(),
    // ReservationCtrlr
    flag(RESERVATION, "Enabled", "true").rw(),
    flag(RESERVATION, "Available", "true"),
    flag(RESERVATION, "NonEvseSpecific", "true"),
    // SmartChargingCtrlr
    flag(SMART, "Enabled", "true").rw(),
    flag(SMART, "Available", "true"),
    int(SMART, "Entries", Fixed("0"))
        .at("ChargingProfiles")
        .hi(MAX_PROFILES)
        .live(LiveVar::SmartChargingEntries),
    row(
        SMART,
        Scope::Station,
        "LimitChangeSignificance",
        DataType::Decimal,
        Fixed("0"),
    )
    .rw()
    .u("Percent")
    .lo(0)
    .hi(100),
    int(SMART, "PeriodsPerSchedule", Fixed("24")).rw().lo(1),
    int(SMART, "ProfileStackLevel", Fixed("10")).rw(),
    members(SMART, "RateUnit", "A,W", "A,W"),
    flag(SMART, "ExternalControlSignalsEnabled", "true").rw(),
    flag(SMART, "NotifyChargingLimitWithSchedules", "true").rw(),
    flag(SMART, "ACPhaseSwitchingSupported", "false"),
    members(
        SMART,
        "SupportedAdditionalPurposes",
        "PriorityCharging,LocalGeneration",
        "PriorityCharging,LocalGeneration",
    )
    .v21_only(),
    flag(SMART, "SupportsFeature", "true")
        .at("DynamicProfiles")
        .v21_only(),
    row(
        SMART,
        Scope::Station,
        MAX_EXTERNAL_ID,
        DataType::Integer,
        Fixed(""),
    )
    .rw()
    .empty()
    .v21_only(),
    // ACDERCtrlr (OCPP 2.1 DER control, per EVSE)
    row(
        "ACDERCtrlr",
        Scope::Evse,
        "ModesSupported",
        DataType::MemberList,
        Fixed(super::der::MODES_SUPPORTED),
    )
    .opts(super::der::CONTROL_TYPES)
    .v21_only(),
    flag(SMART, "ExternalConstraintsProfileDisallowed", "false")
        .rw()
        .v21_only(),
    flag(SMART, "ChargingProfilePersistence", "false")
        .at("TxProfile")
        .v21_only(),
    flag(SMART, "ChargingProfilePersistence", "true")
        .at("ChargingStationExternalConstraints")
        .v21_only(),
    flag(SMART, "ChargingProfilePersistence", "true")
        .at("LocalGeneration")
        .v21_only(),
    // AuthCacheCtrlr
    flag(CACHE, "Enabled", "true").rw(),
    int(CACHE, "LifeTime", Fixed("86400")).rw().u("s"),
    int(CACHE, "Storage", Fixed("0")).hi(1_000),
    flag(CACHE, "DisablePostAuthorize", "false").rw(),
    // TxCtrlr
    members(TX, "TxStartPoint", "PowerPathClosed", START_POINTS).rw(),
    members(TX, "TxStopPoint", "EVConnected,Authorized", POINTS).rw(),
    members(
        TX,
        "SupportedLimits",
        "maxEnergy,maxTime,maxCost",
        "maxEnergy,maxTime,maxCost,maxSoC",
    )
    .v21_only(),
    int(TX, "EVConnectionTimeOut", Fixed("60")).rw().u("s"),
    int(TX, "TxResumptionTimeout", Fixed("0"))
        .rw()
        .u("s")
        .v21_only(),
    flag(TX, "TxAllowEnergyTransferResumption", "true")
        .rw()
        .v21_only(),
    flag(TX, "StopTxOnEVSideDisconnect", "true").rw(),
    flag(TX, "StopTxOnInvalidId", "true").rw(),
    int(TX, "MaxEnergyOnInvalidId", Fixed("0")).rw().u("Wh"),
    // TariffCostCtrlr
    flag(TARIFF, "Available", "true").at("Tariff").v21_only(),
    flag(TARIFF, "Enabled", "false")
        .at("Tariff")
        .rw()
        .v21_only(),
    flag(TARIFF, "Available", "true").at("Cost").v21_only(),
    flag(TARIFF, "Enabled", "false").at("Cost").rw().v21_only(),
    flag(TARIFF, "Enabled", "false")
        .at("RunningCost")
        .rw()
        .v21_only(),
    int(TARIFF, "Interval", Fixed("60"))
        .at("Cost")
        .rw()
        .u("s")
        .lo(1)
        .v21_only(),
    int(TARIFF, "Interval", Fixed("0"))
        .at("Tariff")
        .rw()
        .u("s")
        .v21_only(),
    int(TARIFF, "MaxElements", Fixed("10"))
        .at("Tariff")
        .v21_only(),
    flag(TARIFF, "ConditionsSupported", "false")
        .at("Tariff")
        .v21_only(),
    row(
        TARIFF,
        Scope::Station,
        "HandleFailedTariff",
        DataType::OptionList,
        Fixed("Deauthorize"),
    )
    .at("Tariff")
    .rw()
    .opts("Deauthorize,UseDefaultTariff,CentralCost")
    .v21_only(),
    text(TARIFF, "TariffFallbackMessage", "")
        .rw()
        .hi(512)
        .v21_only(),
    text(TARIFF, "TotalCostFallbackMessage", "")
        .rw()
        .hi(512)
        .v21_only(),
    flag(TARIFF, "Problem", "false")
        .live(LiveVar::TariffProblem)
        .v21_only(),
    // SampledDataCtrlr
    flag(SAMPLED, "Enabled", "true").rw(),
    #[cfg(not(target_arch = "wasm32"))]
    flag(SAMPLED, "SignReadings", "false").rw(),
    #[cfg(not(target_arch = "wasm32"))]
    flag(SAMPLED, "SignStartedReadings", "true").rw(),
    #[cfg(not(target_arch = "wasm32"))]
    flag(SAMPLED, "SignUpdatedReadings", "true").rw(),
    members(
        SAMPLED,
        "TxStartedMeasurands",
        "Energy.Active.Import.Register",
        MEASURANDS,
    )
    .rw()
    .empty(),
    members(
        SAMPLED,
        "TxUpdatedMeasurands",
        "Energy.Active.Import.Register,Power.Active.Import",
        MEASURANDS,
    )
    .rw()
    .empty(),
    members(
        SAMPLED,
        "TxEndedMeasurands",
        "Energy.Active.Import.Register",
        MEASURANDS,
    )
    .rw()
    .empty(),
    int(SAMPLED, "TxUpdatedInterval", Fixed("30")).rw().u("s"),
    int(SAMPLED, "TxEndedInterval", Fixed("0")).rw().u("s"),
    // AlignedDataCtrlr
    members(
        ALIGNED,
        "Measurands",
        "Energy.Active.Import.Register",
        MEASURANDS,
    )
    .rw()
    .empty(),
    int(ALIGNED, "Interval", Fixed("0")).rw().u("s"),
    members(ALIGNED, "TxEndedMeasurands", "", MEASURANDS)
        .rw()
        .empty(),
    int(ALIGNED, "TxEndedInterval", Fixed("0")).rw().u("s"),
    flag(ALIGNED, "SendDuringIdle", "false").rw(),
    #[cfg(not(target_arch = "wasm32"))]
    flag(ALIGNED, "SignReadings", "false").rw(),
    #[cfg(not(target_arch = "wasm32"))]
    flag(ALIGNED, "SignUpdatedReadings", "true").rw(),
    // DeviceDataCtrlr
    int(DEVICE, "ItemsPerMessage", Fixed("100"))
        .at("GetReport")
        .lo(1),
    int(DEVICE, "ItemsPerMessage", Fixed("100"))
        .at("GetVariables")
        .lo(1),
    int(DEVICE, "ItemsPerMessage", Fixed("100"))
        .at("SetVariables")
        .lo(1),
    int(DEVICE, "BytesPerMessage", Fixed("20000"))
        .at("GetReport")
        .lo(1),
    int(DEVICE, "BytesPerMessage", Fixed("20000"))
        .at("GetVariables")
        .lo(1),
    int(DEVICE, "BytesPerMessage", Fixed("20000"))
        .at("SetVariables")
        .lo(1),
    // SecurityCtrlr
    int(SECURITY, "SecurityProfile", Fixed("0")).hi(3),
    text(SECURITY, "OrganizationName", "kirby-ocpp").rw(),
    int(SECURITY, "CertificateEntries", Fixed("0"))
        .hi(super::certificates::MAX_ROOTS_I32)
        .live(LiveVar::CertificateEntries),
    text(SECURITY, "BasicAuthPassword", "")
        .wo()
        .lo(MIN_PASSWORD_CHARS)
        .hi(MAX_PASSWORD_CHARS),
    int(SECURITY, "MaxCertificateChainSize", Fixed("10000")).hi(10_000),
    int(SECURITY, "CertSigningWaitMinimum", Fixed("20"))
        .rw()
        .u("s")
        .lo(1),
    int(SECURITY, "CertSigningRepeatTimes", Fixed("5")).rw(),
    row(
        SECURITY,
        Scope::Station,
        "AdditionalRootCertificateCheck",
        DataType::Boolean,
        AdditionalRootCheck,
    ),
    // ISO15118Ctrlr (station level; the V2G certificate and the contract certificates)
    text(ISO15118, "SeccId", "").rw().hi(255),
    text(ISO15118, "CountryName", "NL").rw().hi(2),
    text(ISO15118, "OrganizationName", "kirby-ocpp").rw().hi(64),
    flag(ISO15118, "PnCEnabled", "false").rw(),
    flag(ISO15118, "V2GCertificateInstallationEnabled", "true").rw(),
    flag(ISO15118, "ContractCertificateInstallationEnabled", "true").rw(),
    // ISO15118Ctrlr: the charging needs of an ISO 15118 EV (K15, K18, K19).
    flag(ISO15118, "Enabled", "false").rw(),
    flag(ISO15118, "ServiceRenegotiationSupport", "false").v21_only(),
    text(ISO15118, "ProtocolSupported", super::iso15118::PROTOCOL_2)
        .at("1")
        .v21_only(),
    text(ISO15118, "ProtocolSupported", super::iso15118::PROTOCOL_20)
        .at("2")
        .v21_only(),
    // V2XChargingCtrlr (OCPP 2.1, per EVSE, Q01): V2X on the EVSE (Q01.FR.02, K01.FR.116), what
    // it supports (Q01.FR.30 to FR.32) and the extra measurands per operation mode (Q01.FR.33
    // to FR.35).
    row(
        V2X,
        Scope::Evse,
        "Enabled",
        DataType::Boolean,
        Fixed("false"),
    )
    .rw()
    .v21_only(),
    row(
        V2X,
        Scope::Evse,
        "SupportedEnergyTransferModes",
        DataType::MemberList,
        Fixed(super::v2x::SUPPORTED_ENERGY_TRANSFER_MODES),
    )
    .opts(ENERGY_TRANSFER_MODES)
    .v21_only(),
    row(
        V2X,
        Scope::Evse,
        "SupportedOperationModes",
        DataType::MemberList,
        Fixed(super::v2x::SUPPORTED_OPERATION_MODES),
    )
    .opts(OPERATION_MODES)
    .v21_only(),
    v2x_measurands("TxStartedMeasurands", "ChargingOnly"),
    v2x_measurands("TxStartedMeasurands", "CentralSetpoint"),
    v2x_measurands("TxStartedMeasurands", "CentralFrequency"),
    v2x_measurands("TxStartedMeasurands", "ExternalSetpoint"),
    v2x_measurands("TxStartedMeasurands", "ExternalLimits"),
    v2x_measurands("TxStartedMeasurands", "Idle"),
    v2x_measurands("TxUpdatedMeasurands", "ChargingOnly"),
    v2x_measurands("TxUpdatedMeasurands", "CentralSetpoint"),
    v2x_measurands("TxUpdatedMeasurands", "CentralFrequency"),
    v2x_measurands("TxUpdatedMeasurands", "ExternalSetpoint"),
    v2x_measurands("TxUpdatedMeasurands", "ExternalLimits"),
    v2x_measurands("TxUpdatedMeasurands", "Idle"),
    v2x_measurands("TxEndedMeasurands", "ChargingOnly"),
    v2x_measurands("TxEndedMeasurands", "CentralSetpoint"),
    v2x_measurands("TxEndedMeasurands", "CentralFrequency"),
    v2x_measurands("TxEndedMeasurands", "ExternalSetpoint"),
    v2x_measurands("TxEndedMeasurands", "ExternalLimits"),
    v2x_measurands("TxEndedMeasurands", "Idle"),
    // ConnectedEV (per EVSE): the EV plugged in, when it speaks ISO 15118 (Q01.FR.36).
    connected_ev("Available", DataType::Boolean, ConnectedEvVar::Available),
    connected_ev("VehicleId", DataType::String, ConnectedEvVar::VehicleId),
    connected_ev(
        "VehicleCertificate",
        DataType::String,
        ConnectedEvVar::VehicleCertificate,
    )
    .at("Leaf"),
    connected_ev(
        "ProtocolAgreed",
        DataType::String,
        ConnectedEvVar::ProtocolAgreed,
    ),
    connected_ev(
        "ProtocolSupportedByEV",
        DataType::String,
        ConnectedEvVar::ProtocolSupportedByEv(1),
    )
    .at("1"),
    connected_ev(
        "ProtocolSupportedByEV",
        DataType::String,
        ConnectedEvVar::ProtocolSupportedByEv(2),
    )
    .at("2"),
    // PaymentCtrlr (OCPP 2.1, C17-C23): the simulated payment terminal.
    flag(PAYMENT, "Enabled", "false").rw().v21_only(),
    flag(PAYMENT, "Problem", "false").v21_only(),
    flag(PAYMENT, "AuthorizeDirectPayment", "false")
        .rw()
        .v21_only(),
    decimal(PAYMENT, "AuthorizationAmount", "50")
        .rw()
        .v21_only(),
    decimal(PAYMENT, "IncrementalAuthorizationAmount", "0")
        .rw()
        .v21_only(),
    decimal(PAYMENT, "IncrementalAuthorizationThreshold", "0")
        .rw()
        .v21_only(),
    members(
        PAYMENT,
        "PaymentDetails",
        "CardLast4Digits",
        PAYMENT_DETAILS,
    )
    .rw()
    .empty()
    .v21_only(),
    flag(PAYMENT, "SettlementByCSMS", "false").rw().v21_only(),
    text(PAYMENT, "ReceiptServerUrl", "https://receipts.example.com")
        .rw()
        .hi(1000)
        .v21_only(),
    flag(PAYMENT, "ReceiptByCSMS", "false").rw().v21_only(),
    text(PAYMENT, "Merchant", "")
        .at("Id")
        .rw()
        .hi(255)
        .v21_only(),
    text(PAYMENT, "Merchant", "")
        .at("TaxId")
        .rw()
        .hi(255)
        .v21_only(),
    text(PAYMENT, "Merchant", "")
        .at("Name")
        .rw()
        .hi(255)
        .v21_only(),
    text(PAYMENT, "Merchant", "")
        .at("Address")
        .rw()
        .hi(255)
        .v21_only(),
    text(PAYMENT, "Merchant", "")
        .at("City")
        .rw()
        .hi(255)
        .v21_only(),
    text(PAYMENT, "TerminalID", "TERMINAL-1").v21_only(),
    text(PAYMENT, "PaymentServiceProvider", "Simulated PSP").v21_only(),
    text(PAYMENT, "VendorName", "Emulator").v21_only(),
    text(PAYMENT, "Model", "Virtual payment terminal").v21_only(),
    text(PAYMENT, "SerialNumber", "PT-0001").v21_only(),
    text(PAYMENT, "FirmwareVersion", "1.0").v21_only(),
    text(PAYMENT, "IMSI", "").v21_only(),
    text(PAYMENT, "ICCID", "").v21_only(),
    flag(PAYMENT, "Connected", "true").v21_only(),
    // WebPaymentsCtrlr (OCPP 2.1, C25): the dynamic QR code.
    flag(WEB_PAYMENTS, "Enabled", "false").rw().v21_only(),
    text(WEB_PAYMENTS, "URLTemplate", "")
        .rw()
        .hi(1000)
        .v21_only(),
    members(
        WEB_PAYMENTS,
        "URLParameters",
        "maxtime,maxenergy,maxcost",
        "maxtime,maxenergy,maxcost",
    )
    .rw()
    .empty()
    .v21_only(),
    row(
        WEB_PAYMENTS,
        Scope::Station,
        "TOTPVersion",
        DataType::OptionList,
        Fixed("v1"),
    )
    .opts("v1")
    .rw()
    .v21_only(),
    text(WEB_PAYMENTS, "RoamingEvseId", "")
        .rw()
        .hi(255)
        .v21_only(),
    int(WEB_PAYMENTS, "ValidityTime", Fixed("30"))
        .rw()
        .u("s")
        .lo(6)
        .hi(3600)
        .v21_only(),
    text(WEB_PAYMENTS, "SharedSecret", "").wo().v21_only(),
    int(WEB_PAYMENTS, "Length", Fixed("8"))
        .rw()
        .lo(6)
        .hi(64)
        .v21_only(),
    // BatterySwapCtrlr and BatteryCartridge (OCPP 2.1, S01-S04): the swap station mode.
    flag(BATTERY_SWAP, "Available", "true").v21_only(),
    flag(BATTERY_SWAP, "Enabled", "false").rw().v21_only(),
    row(
        BATTERY_SWAP,
        Scope::Station,
        "SwapOrder",
        DataType::OptionList,
        Fixed("In-Out"),
    )
    .opts("In-Out")
    .v21_only(),
    int(BATTERY_SWAP, "TargetSoc", Fixed("80"))
        .rw()
        .u("Percent")
        .hi(100)
        .v21_only(),
    int(BATTERY_SWAP, "MaxSoc", Fixed("90"))
        .rw()
        .u("Percent")
        .hi(100)
        .v21_only(),
    text(BATTERY_SWAP, "IdToken", "").rw().hi(255).v21_only(),
    int(BATTERY_SWAP, "Timeout", Fixed("60"))
        .at("In")
        .rw()
        .u("s")
        .v21_only(),
    int(BATTERY_SWAP, "Timeout", Fixed("60"))
        .at("Out")
        .rw()
        .u("s")
        .v21_only(),
    row(
        CARTRIDGE,
        Scope::Evse,
        "Available",
        DataType::Boolean,
        Fixed("false"),
    )
    .live(LiveVar::BatteryCartridge(CartridgeVar::Available, 0))
    .v21_only(),
    row(CARTRIDGE, Scope::Evse, "SoC", DataType::Integer, Fixed("0"))
        .u("Percent")
        .lo(0)
        .hi(100)
        .live(LiveVar::BatteryCartridge(CartridgeVar::Soc, 0))
        .v21_only(),
    row(CARTRIDGE, Scope::Evse, "SoH", DataType::Integer, Fixed("0"))
        .u("Percent")
        .lo(0)
        .hi(100)
        .live(LiveVar::BatteryCartridge(CartridgeVar::Soh, 0))
        .v21_only(),
    row(
        CARTRIDGE,
        Scope::Evse,
        "WorkingMode",
        DataType::OptionList,
        Fixed("Standby"),
    )
    .opts("CC,CV,Full,Ready,Standby")
    .live(LiveVar::BatteryCartridge(CartridgeVar::WorkingMode, 0))
    .v21_only(),
];

/// A table row addressed by a `GetVariables` or `SetVariables` item.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target {
    pub spec: &'static VarSpec,
    pub evse: Option<u32>,
    pub connector: Option<u32>,
}

/// What a component and variable name resolves to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Lookup {
    Found(Target),
    UnknownComponent,
    UnknownVariable,
}

/// Why a write was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetFailure {
    UnknownComponent,
    UnknownVariable,
    /// Only `Actual` exists.
    AttributeType,
    /// The variable exists but the value cannot be set: `reason` is a status reason code.
    Rejected {
        reason: &'static str,
        info: String,
    },
}

impl std::fmt::Display for SetFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownComponent => f.write_str("unknown component"),
            Self::UnknownVariable => f.write_str("unknown variable"),
            Self::AttributeType => f.write_str("only the Actual attribute is supported"),
            Self::Rejected { info, .. } => f.write_str(info),
        }
    }
}

fn reject(reason: &'static str, info: impl Into<String>) -> SetFailure {
    SetFailure::Rejected {
        reason,
        info: info.into(),
    }
}

/// Checks `text` against the type and limits of `spec`; returns the value to store.
fn validate(spec: &VarSpec, text: &str) -> Result<String, SetFailure> {
    match spec.data_type {
        DataType::Boolean => match text {
            "true" | "false" => Ok(text.to_owned()),
            _ => Err(reject("InvalidValue", "expected true or false")),
        },
        DataType::Integer if spec.empty_ok && text.is_empty() => Ok(String::new()),
        DataType::Integer => {
            let number: i64 = text
                .parse()
                .map_err(|_| reject("InvalidValue", "expected an integer"))?;
            let min = i64::from(spec.min.unwrap_or(i32::MIN));
            let max = i64::from(spec.max.unwrap_or(i32::MAX));
            if number < min || number > max {
                return Err(reject(
                    "ValueOutOfRange",
                    format!("expected a value from {min} to {max}"),
                ));
            }
            Ok(number.to_string())
        }
        DataType::Decimal => {
            let number: f64 = text
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| reject("InvalidValue", "expected a decimal number"))?;
            let min = spec.min.map_or(f64::MIN, f64::from);
            let max = spec.max.map_or(f64::MAX, f64::from);
            if number < min || number > max {
                return Err(reject("ValueOutOfRange", "value out of range"));
            }
            Ok(text.to_owned())
        }
        DataType::DateTime => DateTime::parse_from_rfc3339(text)
            .map(|_| text.to_owned())
            .map_err(|_| reject("InvalidValue", "expected an RFC 3339 date and time")),
        DataType::String => {
            if let Some(max) = spec.max
                && text.chars().count() > usize::try_from(max).unwrap_or(0)
            {
                return Err(reject(
                    "ValueOutOfRange",
                    format!("expected at most {max} characters"),
                ));
            }
            Ok(text.to_owned())
        }
        DataType::OptionList => {
            if spec
                .values_list
                .is_some_and(|list| list.split(',').any(|m| m == text))
            {
                Ok(text.to_owned())
            } else {
                Err(reject(
                    "InvalidValue",
                    "value is not in the list of allowed values",
                ))
            }
        }
        DataType::MemberList | DataType::SequenceList => validate_list(spec, text),
    }
}

fn validate_list(spec: &VarSpec, text: &str) -> Result<String, SetFailure> {
    let items: Vec<&str> = if text.trim().is_empty() {
        Vec::new()
    } else {
        text.split(',').map(str::trim).collect()
    };
    if items.is_empty() && !spec.empty_ok {
        return Err(reject("InvalidValue", "the list must not be empty"));
    }
    let allowed = spec.values_list.unwrap_or_default();
    for (index, item) in items.iter().enumerate() {
        if !allowed.split(',').any(|member| member == *item) {
            return Err(reject(
                "InvalidValue",
                format!("{item:?} is not an allowed member"),
            ));
        }
        if items[..index].contains(item) {
            return Err(reject("InvalidValue", format!("{item:?} is listed twice")));
        }
    }
    Ok(items.join(","))
}

/// A chunked `NotifyReport` in progress.
#[derive(Debug)]
pub(crate) struct ReportJob {
    pub request_id: i32,
    pub remaining: VecDeque<ReportData>,
    pub seq_no: i32,
    /// A `NotifyReport` of this job awaits its answer.
    pub in_flight: bool,
}

impl ReportJob {
    /// Cuts the next chunk of at most `size` items; `tbc` is set while items remain.
    pub(crate) fn take_chunk(
        &mut self,
        size: usize,
        generated_at: DateTime<Utc>,
    ) -> NotifyReportRequest {
        let count = size.max(1).min(self.remaining.len());
        let data: Vec<ReportData> = self.remaining.drain(..count).collect();
        let request = NotifyReportRequest {
            request_id: self.request_id,
            generated_at,
            report_data: Some(data),
            tbc: (!self.remaining.is_empty()).then_some(true),
            seq_no: self.seq_no,
            custom_data: None,
        };
        self.seq_no = self.seq_no.saturating_add(1);
        request
    }
}

/// Resolves a live variable to its text.
pub(crate) type LiveFn<'a> = &'a dyn Fn(LiveVar) -> String;

/// The values of the variables and the state of the report in progress.
pub(crate) struct DeviceModel {
    protocol: Protocol,
    hardware: StationHardware,
    ev_model: bool,
    /// A changed list can start or stop sampling without changing the interval.
    pub(super) ended_measurands_revision: u64,
    /// Values that differ from the default, by [`VarSpec::key`].
    values: BTreeMap<String, String>,
    password: Option<String>,
    /// `WebPaymentsCtrlr.SharedSecret`; like the password never read, reported or persisted
    /// outside the secrets file.
    web_secret: Option<String>,
    evse_count: u32,
    nominal_power_w: u32,
    heartbeat: u32,
    call_timeout_secs: u64,
    ws_ping: u32,
    retry_minimum_ms: u64,
    default_retry_repeats: u32,
    phases: u8,
    /// `--additional-root-certificate-check`.
    additional_root_check: bool,
    /// `SecurityCtrlr.SecurityProfile`, kept in step with the snapshot.
    pub(super) security_profile: u8,
    pub(super) report: Option<ReportJob>,
}

impl std::fmt::Debug for DeviceModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceModel")
            .field("values", &self.values)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("evse_count", &self.evse_count)
            .field("report", &self.report)
            .finish_non_exhaustive()
    }
}

impl Default for DeviceModel {
    fn default() -> Self {
        Self::new(&StationConfig::default())
    }
}

fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// Whether `selector` selects this report row. Omitted instances, EVSE, connector and variable
/// fields select every matching row at that level (B08.FR.20–25).
fn selector_matches(selector: &ComponentVariable, target: &Target) -> bool {
    let component = &selector.component;
    let spec = target.spec;
    // The model has no component instances; an empty instance is none.
    if component.name != spec.component || non_empty(component.instance.as_ref()).is_some() {
        return false;
    }
    let place_ok = component.evse.as_ref().is_none_or(|evse| {
        u32::try_from(evse.id).is_ok_and(|id| Some(id) == target.evse)
            && evse.connector_id.is_none_or(|connector| {
                u32::try_from(connector).is_ok_and(|id| Some(id) == target.connector)
            })
    });
    place_ok
        && selector.variable.as_ref().is_none_or(|variable| {
            variable.name == spec.variable
                && non_empty(variable.instance.as_ref())
                    .is_none_or(|instance| Some(instance) == spec.instance)
        })
}

impl DeviceModel {
    /// A model with the defaults of `config` and one connector per EVSE.
    pub(crate) fn new(config: &StationConfig) -> Self {
        let retry_minimum_ms = config.reconnect.initial_delay_ms;
        let ratio = config
            .reconnect
            .max_delay_ms
            .div_ceil(retry_minimum_ms.max(1));
        // Round log2(max / initial) up, with the same exponent limit as
        // ReconnectConfig::delay_for_attempt.
        let doublings = u64::BITS - ratio.saturating_sub(1).leading_zeros();
        Self {
            protocol: wire_protocol(config),
            hardware: config.hardware,
            ev_model: config.ev.is_some(),
            ended_measurands_revision: 0,
            values: BTreeMap::new(),
            password: None,
            web_secret: None,
            evse_count: config.connector_count.max(1),
            nominal_power_w: config.nominal_power_w,
            heartbeat: config.heartbeat_interval_secs.max(1),
            call_timeout_secs: config.call_timeout_ms.div_ceil(1_000).max(1),
            ws_ping: config.ws_ping_interval_secs,
            retry_minimum_ms,
            default_retry_repeats: doublings.min(u64::BITS - 1),
            phases: config.phases.clamp(1, 3),
            additional_root_check: config.additional_root_certificate_check,
            security_profile: 0,
            report: None,
        }
    }

    fn specs(&self) -> impl Iterator<Item = &'static VarSpec> + use<> {
        let v21 = self.protocol == Protocol::V21;
        let socket = self.hardware.detachable_cable;
        let basic = self.hardware.basic_profile;
        TABLE.iter().filter_map(move |spec| {
            if !v21 && spec.v21_only || !socket && spec.component == PLUG_LOCK {
                None
            } else if !socket && spec.variable == FIXED_UNLOCK.variable {
                Some(&FIXED_UNLOCK)
            } else if basic {
                match (spec.component, spec.variable, spec.instance) {
                    (DEVICE, "ItemsPerMessage", Some("GetVariables")) => Some(&BASIC_GET_LIMIT),
                    (RESERVATION, "NonEvseSpecific", _) => Some(&BASIC_RESERVATIONS),
                    (SMART, "RateUnit", _) => Some(&BASIC_RATE_UNIT),
                    (TX, "TxResumptionTimeout" | "TxAllowEnergyTransferResumption", _)
                    | (SMART, "SupportedAdditionalPurposes", _)
                    | (SMART, "ChargingProfilePersistence", Some("LocalGeneration")) => None,
                    _ => Some(spec),
                }
            } else {
                Some(spec)
            }
        })
    }

    fn effective_spec(&self, spec: &VarSpec) -> VarSpec {
        if self.ev_model && spec.values_list == Some(MEASURANDS) {
            // OCPP 2.1: the EV may discharge, so the export measurands count too.
            spec.opts(if self.protocol == Protocol::V21 {
                V2X_MEASURANDS
            } else {
                EV_MEASURANDS
            })
        } else if let Some(fixed) = self.swap_point_spec(spec) {
            fixed
        } else {
            *spec
        }
    }

    fn default_value(&self, spec: &VarSpec) -> String {
        match spec.default {
            Fixed(text) => text.to_owned(),
            Heartbeat => self.heartbeat.to_string(),
            CallTimeout => self.call_timeout_secs.to_string(),
            WsPing => self.ws_ping.to_string(),
            Dflt::RetryMinimum => i32::try_from(self.retry_minimum_ms.div_ceil(1_000).max(1))
                .unwrap_or(i32::MAX)
                .to_string(),
            Dflt::RetryRepeats => self.default_retry_repeats.to_string(),
            Phases => self.phases.to_string(),
            AdditionalRootCheck => self.additional_root_check.to_string(),
            Dflt::EvseReset => self.hardware.evse_reset.to_string(),
            Dflt::ConnectorType => self.hardware.connector_type().to_owned(),
        }
    }

    /// The stored value of a non-live variable.
    fn value(&self, spec: &VarSpec) -> String {
        self.value_at(spec, None)
    }

    /// The key of the value of `spec`: a writable EVSE variable keeps one value per EVSE
    /// (`EVSE<n>/Component.Variable`), every other variable one value.
    fn slot(spec: &VarSpec, evse: Option<u32>) -> String {
        match evse {
            Some(evse) if spec.scope == Scope::Evse && spec.mutability == Mutability::ReadWrite => {
                format!("EVSE{evse}/{}", spec.key())
            }
            _ => spec.key(),
        }
    }

    /// The stored value of a non-live variable of `evse` (the station when `None`).
    fn value_at(&self, spec: &VarSpec, evse: Option<u32>) -> String {
        if spec.variable == "SecurityProfile" && spec.component == SECURITY {
            return self.security_profile.to_string();
        }
        if let Some(fixed) = self.swap_point_spec(spec) {
            return self.default_value(&fixed);
        }
        self.values
            .get(&Self::slot(spec, evse))
            .cloned()
            .unwrap_or_else(|| self.default_value(spec))
    }

    /// The text of an EVSE-level variable of `evse`, empty for a name the table does not have.
    pub(super) fn evse_text(
        &self,
        component: &str,
        variable: &str,
        instance: Option<&str>,
        evse: u32,
    ) -> String {
        self.specs()
            .find(|s| {
                s.scope == Scope::Evse
                    && s.component == component
                    && s.variable == variable
                    && s.instance == instance
                    && s.live.is_none()
            })
            .map_or_else(String::new, |spec| self.value_at(spec, Some(evse)))
    }

    /// The measurands of an EVSE-level list of `evse`.
    pub(super) fn evse_measurands(
        &self,
        component: &str,
        variable: &str,
        instance: Option<&str>,
        evse: u32,
    ) -> Vec<Measurand> {
        self.evse_text(component, variable, instance, evse)
            .split(',')
            .filter_map(|item| Measurand::ALL.iter().find(|m| m.as_str() == item).copied())
            .collect()
    }

    /// Resolves a component and variable to a table row (FR.14, FR.15: an instance must match
    /// exactly, an empty instance is none).
    pub(crate) fn find(&self, component: &Component, variable: &Variable) -> Lookup {
        if non_empty(component.instance.as_ref()).is_some() {
            return Lookup::UnknownComponent;
        }
        let (scope, evse, connector) = match &component.evse {
            None => (Scope::Station, None, None),
            Some(EvseRef {
                id, connector_id, ..
            }) => {
                let Some(id) = u32::try_from(*id)
                    .ok()
                    .filter(|id| (1..=self.evse_count).contains(id))
                else {
                    return Lookup::UnknownComponent;
                };
                match connector_id {
                    None => (Scope::Evse, Some(id), None),
                    Some(1) => (Scope::Connector, Some(id), Some(1)),
                    Some(_) => return Lookup::UnknownComponent,
                }
            }
        };
        let instance = non_empty(variable.instance.as_ref());
        let mut component_known = false;
        for spec in self
            .specs()
            .filter(|s| s.scope == scope && s.component == component.name)
        {
            component_known = true;
            if spec.variable == variable.name && spec.instance == instance {
                return Lookup::Found(Target {
                    spec,
                    evse,
                    connector,
                });
            }
        }
        if component_known {
            Lookup::UnknownVariable
        } else {
            Lookup::UnknownComponent
        }
    }

    /// The `Actual` value of a variable; `None` for a write-only one.
    pub(crate) fn read(&self, target: &Target, live: LiveFn<'_>) -> Option<String> {
        let spec = target.spec;
        if spec.mutability == Mutability::WriteOnly {
            return None;
        }
        let Some(live_var) = spec.live else {
            return Some(self.value_at(spec, target.evse));
        };
        let evse = target.evse.unwrap_or(0);
        Some(live(match live_var {
            LiveVar::EvseAvailability(_) => LiveVar::EvseAvailability(evse),
            LiveVar::ConnectorAvailability(..) => {
                LiveVar::ConnectorAvailability(evse, target.connector.unwrap_or(0))
            }
            LiveVar::EvsePower(_) => LiveVar::EvsePower(evse),
            LiveVar::LockProblem(_) => LiveVar::LockProblem(evse),
            LiveVar::ConnectedEv(_, var) => LiveVar::ConnectedEv(evse, var),
            LiveVar::BatteryCartridge(kind, _) => LiveVar::BatteryCartridge(kind, evse),
            other => other,
        }))
    }

    /// Sets the `Actual` value of a variable as `SetVariables` does.
    pub(crate) fn set_value(
        &mut self,
        component: &Component,
        variable: &Variable,
        attribute: Option<AttributeType>,
        text: &str,
    ) -> Result<&'static VarSpec, SetFailure> {
        let target = match self.find(component, variable) {
            Lookup::Found(target) => target,
            Lookup::UnknownComponent => return Err(SetFailure::UnknownComponent),
            Lookup::UnknownVariable => return Err(SetFailure::UnknownVariable),
        };
        if attribute.is_some_and(|kind| kind != AttributeType::Actual) {
            return Err(SetFailure::AttributeType);
        }
        let spec = target.spec;
        if self.effective_spec(spec).mutability == Mutability::ReadOnly {
            return Err(reject("ReadOnly", "the variable is read-only"));
        }
        if spec.mutability == Mutability::WriteOnly && is_web_payment_secret(spec) {
            if !SHARED_SECRET_CHARS.contains(&text.chars().count()) {
                return Err(reject(
                    "ValueOutOfRange",
                    format!(
                        "the shared secret needs {} to {} characters",
                        SHARED_SECRET_CHARS.start(),
                        SHARED_SECRET_CHARS.end()
                    ),
                ));
            }
            self.web_secret = Some(text.to_owned());
            return Ok(spec);
        }
        if is_password_variable(spec) {
            check_basic_auth_password(text).map_err(|(reason, info)| reject(reason, info))?;
            self.password = Some(text.to_owned());
            return Ok(spec);
        }
        let value = validate(&self.effective_spec(spec), text)?;
        self.check_swap_soc(spec, &value)?;
        self.store_at(spec, target.evse, value);
        Ok(spec)
    }

    /// Keeps `value` only when it differs from the default.
    fn store(&mut self, spec: &VarSpec, value: String) {
        self.store_at(spec, None, value);
    }

    /// Keeps `value` of `evse` (see [`Self::slot`]) only when it differs from the default.
    fn store_at(&mut self, spec: &VarSpec, evse: Option<u32>, value: String) {
        if spec.variable == "TxEndedMeasurands" {
            self.ended_measurands_revision = self.ended_measurands_revision.wrapping_add(1);
        }
        let key = Self::slot(spec, evse);
        // Writing one second must override a subsecond launch delay even if
        // the rounded GetVariables value was already "1".
        let is_default = match spec.default {
            Dflt::RetryMinimum => value
                .parse::<u32>()
                .is_ok_and(|seconds| u64::from(seconds) * 1_000 == self.retry_minimum_ms),
            _ => value == self.default_value(spec),
        };
        if is_default {
            self.values.remove(&key);
        } else {
            self.values.insert(key, value);
        }
    }

    /// The `BasicAuthPassword`, if one was set.
    pub(crate) fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// Sets or clears the password without validation (restore from the secrets file).
    pub(super) fn set_password(&mut self, password: Option<String>) {
        self.password = password;
    }

    /// `WebPaymentsCtrlr.SharedSecret`, if one is set.
    pub(super) fn web_payment_secret(&self) -> Option<&str> {
        self.web_secret.as_deref()
    }

    /// Sets the shared secret without validation (restore from the secrets file, generation).
    pub(super) fn set_web_payment_secret(&mut self, secret: Option<String>) {
        self.web_secret = secret;
    }

    /// The values to write to the state file.
    pub(super) fn persist(&self) -> DeviceModelPersist {
        DeviceModelPersist {
            values: self.values.clone(),
        }
    }

    /// Restores persisted values. Keys that are not writable variables of this station and
    /// values that no longer validate are ignored.
    pub(super) fn restore(&mut self, persisted: &DeviceModelPersist) {
        for (key, text) in &persisted.values {
            // A writable EVSE variable is stored as `EVSE<n>/Component.Variable`.
            let (scope, evse, key) = match key
                .strip_prefix("EVSE")
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(evse, key)| Some((evse.parse::<u32>().ok()?, key)))
            {
                Some((evse, key)) if (1..=self.evse_count).contains(&evse) => {
                    (Scope::Evse, Some(evse), key)
                }
                Some(_) => continue,
                None => (Scope::Station, None, key.as_str()),
            };
            let Some(spec) = self.specs().find(|spec| {
                spec.scope == scope
                    && spec.mutability == Mutability::ReadWrite
                    && spec.live.is_none()
                    && spec.key() == key
            }) else {
                continue;
            };
            // A start or stop point fixed by the battery swap mode keeps its own value.
            let check = match self.swap_point_spec(spec) {
                Some(_) => *spec,
                None => self.effective_spec(spec),
            };
            if let Ok(value) = validate(&check, text) {
                self.store_at(spec, evse, value);
            }
        }
    }

    /// The text of a station-level variable, empty for a name the table does not have.
    pub(super) fn station_text(
        &self,
        component: &str,
        variable: &str,
        instance: Option<&str>,
    ) -> String {
        self.specs()
            .find(|s| {
                s.scope == Scope::Station
                    && s.component == component
                    && s.variable == variable
                    && s.instance == instance
            })
            .map_or_else(String::new, |spec| self.value(spec))
    }

    pub(super) fn uint(&self, component: &str, variable: &str, instance: Option<&str>) -> u32 {
        self.station_text(component, variable, instance)
            .parse()
            .unwrap_or(0)
    }

    /// Preserve the launch delay until the CSMS or a local command writes a minimum.
    pub(super) fn retry_minimum(&self) -> Duration {
        self.values
            .get(&RETRY_MINIMUM.key())
            .and_then(|value| value.parse().ok())
            .map_or(
                Duration::from_millis(self.retry_minimum_ms),
                Duration::from_secs,
            )
    }

    pub(super) fn retry_random_range(&self) -> Duration {
        Duration::from_secs(u64::from(self.uint(OCPP, "RetryBackOffRandomRange", None)))
    }

    pub(super) fn retry_repeats(&self) -> u32 {
        self.uint(OCPP, "RetryBackOffRepeatTimes", None)
    }

    fn flag(&self, component: &str, variable: &str) -> bool {
        self.station_text(component, variable, None) == "true"
    }

    fn list(&self, component: &str, variable: &str) -> Vec<String> {
        self.station_text(component, variable, None)
            .split(',')
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn points(&self, variable: &str) -> Vec<StartStopPoint> {
        self.list(TX, variable)
            .iter()
            .filter_map(|item| match item.as_str() {
                "Authorized" => Some(StartStopPoint::Authorized),
                "EVConnected" => Some(StartStopPoint::EvConnected),
                "PowerPathClosed" => Some(StartStopPoint::PowerPathClosed),
                "EnergyTransfer" => Some(StartStopPoint::EnergyTransfer),
                "ParkingBayOccupancy" => Some(StartStopPoint::ParkingBayOccupancy),
                "DataSigned" => Some(StartStopPoint::DataSigned),
                _ => None,
            })
            .collect()
    }

    fn measurands(&self, component: &str, variable: &str) -> Vec<Measurand> {
        self.list(component, variable)
            .iter()
            .filter_map(|item| Measurand::ALL.iter().find(|m| m.as_str() == item).copied())
            .collect()
    }

    /// Station-level variables for the snapshot. `DateTime` is left out: it changes on every
    /// read and would make every snapshot differ from the last.
    pub(crate) fn views(&self, live: LiveFn<'_>) -> Vec<VariableView> {
        self.specs()
            .filter(|spec| spec.scope == Scope::Station && spec.live != Some(LiveVar::DateTime))
            .take(MAX_VIEWS)
            .map(|spec| {
                let target = Target {
                    spec,
                    evse: None,
                    connector: None,
                };
                VariableView {
                    component: spec.component.to_owned(),
                    instance: spec.instance.map(str::to_owned),
                    variable: spec.variable.to_owned(),
                    value: self.read(&target, live),
                    mutability: spec.mutability,
                }
            })
            .collect()
    }

    /// The report data of a `GetBaseReport`. Write-only variables are listed without a value.
    pub(crate) fn report_items(&self, base: ReportBase, live: LiveFn<'_>) -> Vec<ReportData> {
        let wanted = |spec: &VarSpec| match base {
            ReportBase::FullInventory => true,
            ReportBase::ConfigurationInventory => spec.mutability != Mutability::ReadOnly,
            ReportBase::SummaryInventory => spec.variable == "AvailabilityState",
        };
        let mut items = Vec::new();
        let mut add = |spec: &'static VarSpec, evse: Option<u32>, connector: Option<u32>| {
            let target = Target {
                spec,
                evse,
                connector,
            };
            // Characteristics in every base report: required for the configuration and full
            // inventories (B07.FR.07/08), optional but useful for the summary.
            items.push(self.report_item(&target, true, live));
        };
        for spec in self
            .specs()
            .filter(|s| s.scope == Scope::Station && wanted(s))
        {
            add(spec, None, None);
        }
        for evse in 1..=self.evse_count {
            for spec in self.specs().filter(|s| s.scope == Scope::Evse && wanted(s)) {
                add(spec, Some(evse), None);
            }
            for spec in self
                .specs()
                .filter(|s| s.scope == Scope::Connector && wanted(s))
            {
                add(spec, Some(evse), Some(1));
            }
        }
        items
    }

    /// The report data of a `GetReport` (B08): the variables of the components that match any
    /// of `criteria` (all components when there are none) and one of `selectors` (everything
    /// when there are none). Omitted selector fields act as wildcards.
    pub(crate) fn report_items_for(
        &self,
        criteria: &[ComponentCriterion],
        selectors: &[ComponentVariable],
        live: LiveFn<'_>,
    ) -> Vec<ReportData> {
        let mut targets: Vec<Target> = Vec::new();
        for spec in self.specs().filter(|s| s.scope == Scope::Station) {
            targets.push(Target {
                spec,
                evse: None,
                connector: None,
            });
        }
        for evse in 1..=self.evse_count {
            for (scope, connector) in [(Scope::Evse, None), (Scope::Connector, Some(1))] {
                for spec in self.specs().filter(|s| s.scope == scope) {
                    targets.push(Target {
                        spec,
                        evse: Some(evse),
                        connector,
                    });
                }
            }
        }
        let component_ok = |target: &Target| {
            criteria.is_empty()
                || criteria.iter().any(|criterion| {
                    let name = match criterion {
                        ComponentCriterion::Active => "Active",
                        ComponentCriterion::Available => "Available",
                        ComponentCriterion::Enabled => "Enabled",
                        ComponentCriterion::Problem => "Problem",
                    };
                    // A component without the variable meets `Active`, `Available` and
                    // `Enabled` (B08.FR.07 to FR.09), never `Problem` (B08.FR.10). The
                    // variable without an instance decides; a component that has it only
                    // with instances (2.1 `TariffCostCtrlr.Enabled`) meets the criterion when
                    // one of them is true.
                    let flags: Vec<&VarSpec> = self
                        .specs()
                        .filter(|s| {
                            s.scope == target.spec.scope
                                && s.component == target.spec.component
                                && s.variable == name
                        })
                        .collect();
                    let plain = flags.iter().find(|s| s.instance.is_none());
                    let deciding: Vec<&VarSpec> = match plain {
                        Some(spec) => vec![spec],
                        None => flags,
                    };
                    if deciding.is_empty() {
                        !matches!(criterion, ComponentCriterion::Problem)
                    } else {
                        deciding.into_iter().any(|spec| {
                            let flag = Target {
                                spec,
                                evse: target.evse,
                                connector: target.connector,
                            };
                            self.read(&flag, live)
                                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
                        })
                    }
                })
        };
        let selected = |target: &Target| {
            selectors.is_empty()
                || selectors
                    .iter()
                    .any(|selector| selector_matches(selector, target))
        };
        targets
            .iter()
            .filter(|target| component_ok(target) && selected(target))
            .map(|target| self.report_item(target, true, live))
            .collect()
    }

    fn report_item(&self, target: &Target, characteristics: bool, live: LiveFn<'_>) -> ReportData {
        let spec = self.effective_spec(target.spec);
        let component = Component {
            evse: target.evse.map(|id| EvseRef {
                id: i32::try_from(id).unwrap_or(i32::MAX),
                connector_id: target
                    .connector
                    .map(|c| i32::try_from(c).unwrap_or(i32::MAX)),
                custom_data: None,
            }),
            name: spec.component.to_owned(),
            instance: None,
            custom_data: None,
        };
        let attribute = VariableAttribute {
            kind: Some(AttributeType::Actual),
            value: self.read(target, live),
            mutability: Some(spec.mutability),
            persistent: Some(spec.mutability == Mutability::ReadWrite),
            constant: Some(spec.mutability == Mutability::ReadOnly && spec.live.is_none()),
            custom_data: None,
        };
        ReportData {
            component,
            variable: Variable {
                name: spec.variable.to_owned(),
                instance: spec.instance.map(str::to_owned),
                custom_data: None,
            },
            variable_attribute: vec![attribute],
            variable_characteristics: characteristics.then(|| VariableCharacteristics {
                unit: spec.unit.map(str::to_owned),
                data_type: spec.data_type,
                min_limit: spec.min.map(f64::from),
                max_limit: if matches!(spec.live, Some(LiveVar::EvsePower(_))) {
                    Some(f64::from(self.nominal_power_w))
                } else {
                    spec.max.map(f64::from)
                },
                // Required for OptionList, SequenceList and MemberList (Part 2
                // VariableCharacteristicsType); only those carry a values list.
                values_list: spec.values_list.map(str::to_owned),
                supports_monitoring: spec.supports_monitoring,
                custom_data: None,
            }),
            custom_data: None,
        }
    }

    /// Adopts a heartbeat interval the CSMS gave (a boot response).
    pub(super) fn set_heartbeat_interval(&mut self, secs: u32) {
        if secs > 0
            && let Some(spec) = self.specs().find(|s| s.variable == "HeartbeatInterval")
        {
            self.store(spec, secs.to_string());
        }
    }
}

impl Station2Actor {
    /// The text of a live variable.
    pub(super) fn live_value(&self, live: LiveVar) -> String {
        let availability = |operative: bool| {
            if operative {
                "Available"
            } else {
                "Unavailable"
            }
        };
        match live {
            LiveVar::StationAvailability => availability(self.state.availability_operative).into(),
            LiveVar::EvseAvailability(evse) => availability(self.evse_operative(evse)).into(),
            LiveVar::ConnectorAvailability(evse, connector) => self
                .connector_status_text(evse, connector)
                .unwrap_or("Unavailable")
                .into(),
            LiveVar::DateTime => self
                .clock
                .now_utc()
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            LiveVar::EvsePower(evse) => format!("{:.1}", self.evse_power_w(evse)),
            LiveVar::LockProblem(evse) => self.lock_problem(evse).to_string(),
            LiveVar::CertificateEntries => self.certs.store.roots.count().to_string(),
            LiveVar::LocalListEntries => self.local_list_len().to_string(),
            LiveVar::SmartChargingEntries => self.charging_profile_count().to_string(),
            LiveVar::TariffProblem => self.tariffs.problem.to_string(),
            LiveVar::ActiveNetworkProfile => self.network_active_slot().to_string(),
            LiveVar::ConnectedEv(evse, var) => self.connected_ev_value(evse, var),
            LiveVar::BatteryCartridge(kind, evse) => self.cartridge_value(kind, evse),
        }
    }

    /// Re-applies what a changed variable controls. The password reconnect of A01 is the
    /// `SetVariables` handler's: a local edit does not reconnect.
    pub(super) fn apply_variable_effects(&mut self, spec: &VarSpec) {
        match (spec.component, spec.variable) {
            (OCPP, "HeartbeatInterval") => {
                let secs = self.heartbeat_interval_secs();
                self.state.heartbeat_interval_secs = secs;
                if self.timers.is_armed(&TimerKey2::Heartbeat) {
                    self.timers
                        .set(TimerKey2::Heartbeat, Duration::from_secs(u64::from(secs)));
                }
            }
            (SECURITY, "BasicAuthPassword") | (WEB_PAYMENTS, "SharedSecret") => {
                self.mark_secrets_dirty();
            }
            // Held EVSEs show as reserved only while reservations are enabled.
            (RESERVATION, "Enabled") => self.notify_status_changes(),
            (SMART, "Enabled") => self.arm_dynamic_profiles(),
            (TARIFF, "Enabled" | "Interval")
                if matches!(
                    (spec.variable, spec.instance),
                    ("Enabled", Some("RunningCost")) | ("Interval", Some("Cost"))
                ) =>
            {
                self.rearm_running_cost();
            }
            (BATTERY_SWAP, "MaxSoc") => self.swap_max_soc_changed(),
            (BATTERY_SWAP, "Enabled") => self.swap_mode_changed(),
            _ => {}
        }
        self.flush_now();
    }

    /// Check live state before a local edit or a `SetVariables` request changes the model.
    pub(super) fn variable_change_refusal(
        &self,
        component: &Component,
        variable: &Variable,
        value: &str,
    ) -> Option<(&'static str, String)> {
        if variable.name == MAX_EXTERNAL_ID
            && component.name == SMART
            && matches!(self.dm.find(component, variable), Lookup::Found(_))
            && let Ok(maximum) = value.parse::<i32>()
            && let Some(id) = self.sc_conflicting_id(maximum)
        {
            return Some((
                "InvalidValue",
                format!("the new ID range conflicts with charging profile {id}"),
            ));
        }
        self.swap_enable_refusal(component, variable, value)
            .map(|info| ("Occupied", info))
    }

    /// `Command2::SetVariable`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "signature of the command router"
    )]
    pub(super) fn cmd_set_variable(
        &mut self,
        component: Component,
        variable: Variable,
        value: String,
        reply: Reply2,
    ) {
        if let Some((_, info)) = self.variable_change_refusal(&component, &variable, &value) {
            let _ = reply.send(Err(StationError::InvalidState {
                connector: None,
                reason: format!("{}.{}: {info}", component.name, variable.name),
            }));
            return;
        }
        let result = self.dm.set_value(&component, &variable, None, &value);
        let answer = match result {
            Ok(spec) => {
                self.apply_variable_effects(spec);
                if is_password_variable(spec) {
                    self.invalidate_password_update();
                    // A local edit is not known to the CSMS: no reconnect (that is A01, a
                    // SetVariables from the CSMS).
                    self.log(
                        LogLevel::Info,
                        "BasicAuthPassword changed; it applies at the next connect".to_owned(),
                    );
                }
                self.mark_dirty();
                Ok(Outcome2::Done)
            }
            Err(failure) => Err(StationError::InvalidArgument(format!(
                "{}.{}: {failure}",
                component.name, variable.name
            ))),
        };
        // The requester may have gone away; nothing to do about that.
        let _ = reply.send(answer);
    }

    /// The next `NotifyReport` chunk is due.
    pub(super) fn on_report_chunk(&mut self) {
        let size = self.items_per_message(ItemsPer::GetReport);
        let now = self.clock.now_utc();
        let Some(job) = self.dm.report.as_mut() else {
            return;
        };
        if job.in_flight || job.remaining.is_empty() {
            return;
        }
        job.in_flight = true;
        let request = job.take_chunk(size, now);
        // The report is done once its last chunk is queued: the CSMS may ask for the next
        // report as soon as it answers, before this actor sees that answer.
        let last = job.remaining.is_empty();
        if last {
            self.dm.report = None;
        }
        self.call::<crate::ocpp::v2::messages::NotifyReport>(
            super::types::Origin2::Triggered,
            &request,
            move |actor, result| match result {
                Ok(_) if last => {}
                Err(error) if last => {
                    actor.log(
                        LogLevel::Warn,
                        format!("NotifyReport failed, the report is incomplete: {error}"),
                    );
                }
                Ok(_) => {
                    let more = actor.dm.report.as_mut().is_some_and(|job| {
                        job.in_flight = false;
                        !job.remaining.is_empty()
                    });
                    if more {
                        actor.timers.set(TimerKey2::ReportChunk, Duration::ZERO);
                    } else {
                        actor.dm.report = None;
                    }
                }
                Err(error) => {
                    actor.dm.report = None;
                    actor.log(
                        LogLevel::Warn,
                        format!("NotifyReport failed, the report is abandoned: {error}"),
                    );
                }
            },
        );
    }

    /// Rebuilds `Snapshot2::variables` from the device model.
    pub(super) fn refresh_variable_views(&mut self) {
        self.dm.security_profile = self.state.security_profile;
        let views = self.dm.views(&|live| self.live_value(live));
        if self.state.variables != views {
            self.state.variables = views;
        }
    }

    /// Adopts a heartbeat interval from the CSMS: the variable and the snapshot follow.
    pub(super) fn adopt_heartbeat_interval(&mut self, secs: u32) {
        self.dm.set_heartbeat_interval(secs);
        self.state.heartbeat_interval_secs = self.heartbeat_interval_secs();
    }
}

impl Station2Actor {
    /// `OCPPCommCtrlr.HeartbeatInterval`.
    pub(super) fn heartbeat_interval_secs(&self) -> u32 {
        self.dm.uint(OCPP, "HeartbeatInterval", None)
    }

    /// `OCPPCommCtrlr.MessageTimeout`.
    pub(super) fn message_timeout(&self) -> Duration {
        Duration::from_secs(u64::from(self.dm.uint(
            OCPP,
            "MessageTimeout",
            Some("Default"),
        )))
    }

    /// `TxCtrlr.TxStartPoint`.
    pub(super) fn tx_start_points(&self) -> Vec<StartStopPoint> {
        self.dm.points("TxStartPoint")
    }

    /// `TxCtrlr.TxStopPoint`.
    pub(super) fn tx_stop_points(&self) -> Vec<StartStopPoint> {
        self.dm.points("TxStopPoint")
    }

    /// `OCPPCommCtrlr.MessageAttempts` of `TransactionEvent`.
    pub(super) fn tx_attempts(&self) -> u32 {
        self.dm
            .uint(OCPP, "MessageAttempts", Some("TransactionEvent"))
    }

    /// `OCPPCommCtrlr.MessageAttemptInterval` of `TransactionEvent`.
    pub(super) fn tx_attempt_interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.dm.uint(
            OCPP,
            "MessageAttemptInterval",
            Some("TransactionEvent"),
        )))
    }

    pub(super) fn sign_readings(&self, aligned: bool) -> bool {
        self.dm
            .flag(if aligned { ALIGNED } else { SAMPLED }, "SignReadings")
    }

    pub(super) fn sign_started_readings(&self) -> bool {
        self.sign_readings(false) && self.dm.flag(SAMPLED, "SignStartedReadings")
    }

    pub(super) fn sign_updated_readings(&self, aligned: bool) -> bool {
        self.sign_readings(aligned)
            && self.dm.flag(
                if aligned { ALIGNED } else { SAMPLED },
                "SignUpdatedReadings",
            )
    }

    /// `SampledDataCtrlr.TxUpdatedInterval`, seconds.
    pub(super) fn tx_updated_interval(&self) -> u32 {
        self.dm.uint(SAMPLED, "TxUpdatedInterval", None)
    }

    /// `SampledDataCtrlr.TxStartedMeasurands`.
    pub(super) fn tx_started_measurands(&self) -> Vec<Measurand> {
        self.dm.measurands(SAMPLED, "TxStartedMeasurands")
    }

    /// `SampledDataCtrlr.TxUpdatedMeasurands`.
    pub(super) fn tx_updated_measurands(&self) -> Vec<Measurand> {
        let mut measurands = self.dm.measurands(SAMPLED, "TxUpdatedMeasurands");
        // S04.FR.04: a swap station reports the SoC of the batteries it charges.
        if self.dm.swap_mode() && !measurands.contains(&Measurand::Soc) {
            measurands.push(Measurand::Soc);
        }
        measurands
    }

    /// `SampledDataCtrlr.TxEndedMeasurands`.
    pub(super) fn tx_ended_measurands(&self) -> Vec<Measurand> {
        self.dm.measurands(SAMPLED, "TxEndedMeasurands")
    }

    /// `SampledDataCtrlr.TxEndedInterval`, seconds; 0 means only the values at the start and
    /// the end of a transaction go into the `Ended` event.
    pub(super) fn tx_ended_interval(&self) -> u32 {
        self.dm.uint(SAMPLED, "TxEndedInterval", None)
    }

    /// `AlignedDataCtrlr.TxEndedMeasurands`.
    pub(super) fn aligned_tx_ended_measurands(&self) -> Vec<Measurand> {
        self.dm.measurands(ALIGNED, "TxEndedMeasurands")
    }

    /// `AlignedDataCtrlr.TxEndedInterval`, seconds; 0 is off.
    pub(super) fn aligned_tx_ended_interval(&self) -> u32 {
        self.dm.uint(ALIGNED, "TxEndedInterval", None)
    }

    /// `AlignedDataCtrlr.Measurands`.
    pub(super) fn aligned_measurands(&self) -> Vec<Measurand> {
        self.dm.measurands(ALIGNED, "Measurands")
    }

    /// `AlignedDataCtrlr.Interval`, seconds; 0 is off.
    pub(super) fn aligned_interval(&self) -> u32 {
        self.dm.uint(ALIGNED, "Interval", None)
    }

    /// `AlignedDataCtrlr.SendDuringIdle`.
    pub(super) fn aligned_send_during_idle(&self) -> bool {
        self.dm.flag(ALIGNED, "SendDuringIdle")
    }

    /// `OCPPCommCtrlr.OfflineThreshold`.
    pub(super) fn offline_threshold(&self) -> Duration {
        Duration::from_secs(u64::from(self.dm.uint(OCPP, "OfflineThreshold", None)))
    }

    /// `AuthCtrlr.AuthorizeRemoteStart`.
    pub(super) fn authorize_remote_start(&self) -> bool {
        self.dm.flag(AUTH, "AuthorizeRemoteStart")
    }

    /// `AuthCtrlr.LocalAuthorizeOffline`.
    pub(super) fn local_authorize_offline(&self) -> bool {
        self.dm.flag(AUTH, "LocalAuthorizeOffline")
    }

    /// `AuthCtrlr.LocalPreAuthorize`.
    pub(super) fn local_pre_authorize(&self) -> bool {
        self.dm.flag(AUTH, "LocalPreAuthorize")
    }

    /// `AuthCtrlr.MasterPassGroupId`; `None` when empty (the feature is off).
    pub(super) fn master_pass_group_id(&self) -> Option<String> {
        let id = self.dm.station_text(AUTH, "MasterPassGroupId", None);
        (!id.is_empty()).then_some(id)
    }

    /// `AuthCtrlr.OfflineTxForUnknownIdEnabled`.
    pub(super) fn offline_tx_for_unknown_id(&self) -> bool {
        self.dm.flag(AUTH, "OfflineTxForUnknownIdEnabled")
    }

    /// `TxCtrlr.EVConnectionTimeOut`.
    pub(super) fn ev_connection_timeout(&self) -> Duration {
        Duration::from_secs(u64::from(self.dm.uint(TX, "EVConnectionTimeOut", None)))
    }

    /// `TxCtrlr.TxResumptionTimeout`, seconds. Zero disables resumption.
    pub(super) fn tx_resumption_timeout(&self) -> u32 {
        self.dm.uint(TX, "TxResumptionTimeout", None)
    }

    /// `TxCtrlr.TxAllowEnergyTransferResumption`.
    pub(super) fn tx_allow_energy_transfer_resumption(&self) -> bool {
        self.dm.flag(TX, "TxAllowEnergyTransferResumption")
    }

    /// `TxCtrlr.StopTxOnEVSideDisconnect`.
    pub(super) fn stop_tx_on_ev_side_disconnect(&self) -> bool {
        self.dm.flag(TX, "StopTxOnEVSideDisconnect")
    }

    pub(super) fn unlock_on_ev_side_disconnect(&self) -> bool {
        self.dm.flag(OCPP, "UnlockOnEVSideDisconnect")
    }

    /// `TxCtrlr.StopTxOnInvalidId`.
    pub(super) fn stop_tx_on_invalid_id(&self) -> bool {
        self.dm.flag(TX, "StopTxOnInvalidId")
    }

    /// `TxCtrlr.MaxEnergyOnInvalidId` in Wh; 0 allows none.
    pub(super) fn max_energy_on_invalid_id(&self) -> u32 {
        self.dm.uint(TX, "MaxEnergyOnInvalidId", None)
    }

    /// `SecurityCtrlr.BasicAuthPassword`.
    pub(super) fn basic_auth_password(&self) -> Option<&str> {
        self.dm.password()
    }

    /// `DeviceDataCtrlr.ItemsPerMessage` of one message type; at least 1.
    pub(super) fn items_per_message(&self, which: ItemsPer) -> usize {
        let instance = match which {
            ItemsPer::GetReport => "GetReport",
            ItemsPer::GetVariables => "GetVariables",
            ItemsPer::SetVariables => "SetVariables",
        };
        usize::try_from(self.dm.uint(DEVICE, "ItemsPerMessage", Some(instance)))
            .unwrap_or(usize::MAX)
            .max(1)
    }

    /// `ReservationCtrlr.NonEvseSpecific`.
    pub(super) fn accepts_unspecified_reservations(&self) -> bool {
        self.dm.flag(RESERVATION, "NonEvseSpecific")
    }

    /// `SmartChargingCtrlr.Enabled`.
    pub(super) fn smart_charging_enabled(&self) -> bool {
        self.dm.flag(SMART, "Enabled")
    }

    /// `SmartChargingCtrlr.ProfileStackLevel`: the highest accepted `stackLevel`.
    pub(super) fn smart_stack_limit(&self) -> i32 {
        i32::try_from(self.dm.uint(SMART, "ProfileStackLevel", None)).unwrap_or(i32::MAX)
    }

    /// `SmartChargingCtrlr.PeriodsPerSchedule`.
    pub(super) fn smart_period_limit(&self) -> usize {
        usize::try_from(self.dm.uint(SMART, "PeriodsPerSchedule", None)).unwrap_or(usize::MAX)
    }

    /// `SmartChargingCtrlr.RateUnit`: the rate units a schedule may use (`A`, `W`).
    pub(super) fn smart_rate_units(&self) -> Vec<ChargingRateUnit> {
        self.dm
            .station_text(SMART, "RateUnit", None)
            .split(',')
            .filter_map(|unit| {
                ChargingRateUnit::ALL
                    .iter()
                    .copied()
                    .find(|u| u.as_str() == unit)
            })
            .collect()
    }

    /// `SmartChargingCtrlr.NotifyChargingLimitWithSchedules`.
    pub(super) fn smart_notify_with_schedules(&self) -> bool {
        self.dm.flag(SMART, "NotifyChargingLimitWithSchedules")
    }

    /// `SmartChargingCtrlr.LimitChangeSignificance`, in percent.
    pub(super) fn smart_limit_change_significance(&self) -> f64 {
        self.dm
            .station_text(SMART, "LimitChangeSignificance", None)
            .parse()
            .unwrap_or(0.0)
    }

    /// `SmartChargingCtrlr.ExternalControlSignalsEnabled`.
    pub(super) fn smart_external_signals(&self) -> bool {
        self.dm.flag(SMART, "ExternalControlSignalsEnabled")
    }

    /// An unset maximum leaves both ID ranges open (K01.FR.80 to K01.FR.82).
    pub(super) fn smart_max_external_id(&self) -> Option<i32> {
        self.dm
            .station_text(SMART, MAX_EXTERNAL_ID, None)
            .parse()
            .ok()
    }

    /// `SmartChargingCtrlr.ExternalConstraintsProfileDisallowed` (OCPP 2.1; false on 2.0.1).
    pub(super) fn smart_external_profile_disallowed(&self) -> bool {
        self.dm.flag(SMART, "ExternalConstraintsProfileDisallowed")
    }

    /// `SmartChargingCtrlr.SupportedAdditionalPurposes` (OCPP 2.1; empty on 2.0.1).
    pub(super) fn smart_additional_purposes(&self) -> Vec<String> {
        self.dm.list(SMART, "SupportedAdditionalPurposes")
    }

    /// `OCPPCommCtrlr.WebSocketPingInterval`; `None` is off.
    pub(super) fn ws_ping_interval(&self) -> Option<Duration> {
        match self.dm.uint(OCPP, "WebSocketPingInterval", None) {
            0 => None,
            secs => Some(Duration::from_secs(u64::from(secs))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use serde_json::json;
    use tokio::sync::{broadcast, mpsc, oneshot};

    use super::*;
    use crate::clock::ManualClock;
    use crate::ocpp::v2::messages::{
        GetVariableData, GetVariableResult, GetVariableStatus, SetVariableData, SetVariableResult,
        SetVariableStatus,
    };
    use crate::station2::command::Command2;
    use crate::station2::handlers::device_model::{answer_get, answer_set};

    /// Rows with `Required? = yes` in `dm_components_vars.csv` (OCPP 2.0.1 appendices v1.5)
    /// for the blocks the station implements: `(component, variable, instance)`.
    const REQUIRED: &[(&str, &str, &str)] = &[
        ("AlignedDataCtrlr", "Interval", ""),
        ("AlignedDataCtrlr", "Measurands", ""),
        ("AlignedDataCtrlr", "TxEndedInterval", ""),
        ("AlignedDataCtrlr", "TxEndedMeasurands", ""),
        ("AuthCtrlr", "AuthorizeRemoteStart", ""),
        ("AuthCtrlr", "LocalAuthorizeOffline", ""),
        ("AuthCtrlr", "LocalPreAuthorize", ""),
        ("ChargingStation", "AvailabilityState", ""),
        ("ChargingStation", "Available", ""),
        ("ChargingStation", "SupplyPhases", ""),
        ("ClockCtrlr", "DateTime", ""),
        ("ClockCtrlr", "TimeSource", ""),
        ("Connector", "Available", ""),
        ("Connector", "ConnectorType", ""),
        ("Connector", "SupplyPhases", ""),
        ("DeviceDataCtrlr", "BytesPerMessage", "GetReport"),
        ("DeviceDataCtrlr", "BytesPerMessage", "GetVariables"),
        ("DeviceDataCtrlr", "BytesPerMessage", "SetVariables"),
        ("DeviceDataCtrlr", "ItemsPerMessage", "GetReport"),
        ("DeviceDataCtrlr", "ItemsPerMessage", "GetVariables"),
        ("DeviceDataCtrlr", "ItemsPerMessage", "SetVariables"),
        ("EVSE", "AvailabilityState", ""),
        ("EVSE", "Available", ""),
        ("EVSE", "Power", ""),
        ("EVSE", "SupplyPhases", ""),
        ("OCPPCommCtrlr", "FileTransferProtocols", ""),
        ("OCPPCommCtrlr", "MessageTimeout", "Default"),
        (
            "OCPPCommCtrlr",
            "MessageAttemptInterval",
            "TransactionEvent",
        ),
        ("OCPPCommCtrlr", "MessageAttempts", "TransactionEvent"),
        ("OCPPCommCtrlr", "NetworkConfigurationPriority", ""),
        ("OCPPCommCtrlr", "NetworkProfileConnectionAttempts", ""),
        ("OCPPCommCtrlr", "OfflineThreshold", ""),
        ("OCPPCommCtrlr", "ResetRetries", ""),
        ("OCPPCommCtrlr", "UnlockOnEVSideDisconnect", ""),
        ("SampledDataCtrlr", "TxEndedInterval", ""),
        ("SampledDataCtrlr", "TxEndedMeasurands", ""),
        ("SampledDataCtrlr", "TxStartedMeasurands", ""),
        ("SampledDataCtrlr", "TxUpdatedInterval", ""),
        ("SampledDataCtrlr", "TxUpdatedMeasurands", ""),
        ("SecurityCtrlr", "CertificateEntries", ""),
        ("SecurityCtrlr", "OrganizationName", ""),
        ("SecurityCtrlr", "SecurityProfile", ""),
        ("TxCtrlr", "EVConnectionTimeOut", ""),
        ("TxCtrlr", "StopTxOnEVSideDisconnect", ""),
        ("TxCtrlr", "StopTxOnInvalidId", ""),
        ("TxCtrlr", "TxStartPoint", ""),
        ("TxCtrlr", "TxStopPoint", ""),
    ];

    const SECRET: &str = "sentinel-Password-0123456789-xyz";

    fn config(evses: u32) -> StationConfig {
        StationConfig::default()
            .with_connectors(evses)
            .without_persistence()
    }

    fn model() -> DeviceModel {
        DeviceModel::new(&config(2))
    }

    fn comp(name: &str) -> Component {
        Component {
            evse: None,
            name: name.to_owned(),
            instance: None,
            custom_data: None,
        }
    }

    fn evse_comp(name: &str, id: i32, connector: Option<i32>) -> Component {
        Component {
            evse: Some(EvseRef {
                id,
                connector_id: connector,
                custom_data: None,
            }),
            ..comp(name)
        }
    }

    fn var(name: &str, instance: Option<&str>) -> Variable {
        Variable {
            name: name.to_owned(),
            instance: instance.map(str::to_owned),
            custom_data: None,
        }
    }

    fn live(var: LiveVar) -> String {
        match var {
            LiveVar::EvseAvailability(id) => format!("evse{id}"),
            LiveVar::ConnectorAvailability(e, c) => format!("conn{e}.{c}"),
            LiveVar::EvsePower(id) => format!("power{id}"),
            LiveVar::LockProblem(_) => "false".to_owned(),
            other => format!("{other:?}"),
        }
    }

    fn get(
        dm: &DeviceModel,
        component: Component,
        variable: Variable,
        kind: Option<AttributeType>,
    ) -> GetVariableResult {
        let data = GetVariableData {
            attribute_type: kind,
            component,
            variable,
            custom_data: None,
        };
        answer_get(dm, &data, &live)
    }

    fn set(
        dm: &mut DeviceModel,
        component: Component,
        variable: Variable,
        value: &str,
        kind: Option<AttributeType>,
    ) -> SetVariableResult {
        let data = SetVariableData {
            attribute_type: kind,
            attribute_value: value.to_owned(),
            component,
            variable,
            custom_data: None,
        };
        answer_set(dm, &data).0
    }

    fn set_ok(dm: &mut DeviceModel, c: &str, v: &str, value: &str) {
        let result = set(dm, comp(c), var(v, None), value, None);
        assert_eq!(
            result.attribute_status,
            SetVariableStatus::Accepted,
            "{c}.{v}"
        );
    }

    fn actor() -> Station2Actor {
        let (_commands_tx, commands_rx) = mpsc::channel(1);
        let (events, _) = broadcast::channel(8);
        let clock = Arc::new(ManualClock::new(Utc::now()));
        Station2Actor::new(config(2), clock, commands_rx, events, None).0
    }

    #[test]
    fn table_keys_are_unique() {
        let mut seen = HashSet::new();
        for spec in TABLE {
            assert!(
                seen.insert((
                    spec.scope as u8,
                    spec.component,
                    spec.variable,
                    spec.instance
                )),
                "duplicate row {}.{}",
                spec.component,
                spec.variable
            );
        }
    }

    #[test]
    fn defaults_satisfy_their_own_limits() {
        let mut odd = StationConfig::default().with_connectors(3);
        odd.heartbeat_interval_secs = 1;
        odd.ws_ping_interval_secs = 0;
        odd.call_timeout_ms = 1;
        odd.phases = 3;
        for dm in [model(), DeviceModel::new(&odd)] {
            for spec in TABLE {
                let default = dm.default_value(spec);
                if spec.live.is_some()
                    || spec.mutability == Mutability::WriteOnly
                    || spec.data_type == DataType::DateTime
                {
                    continue;
                }
                let checked = validate(spec, &default);
                if spec.is_list() && default.is_empty() {
                    assert!(
                        spec.empty_ok,
                        "{}.{} default is empty",
                        spec.component, spec.variable
                    );
                    continue;
                }
                assert_eq!(
                    checked.as_deref().ok(),
                    Some(default.as_str()),
                    "{}.{}",
                    spec.component,
                    spec.variable
                );
            }
        }
    }

    #[test]
    fn required_rows_are_present() {
        for (component, variable, instance) in REQUIRED {
            let instance = (!instance.is_empty()).then_some(*instance);
            assert!(
                TABLE.iter().any(|s| s.component == *component
                    && s.variable == *variable
                    && s.instance == instance),
                "missing {component}.{variable} {instance:?}"
            );
        }
    }

    #[test]
    fn every_listed_value_is_known_to_the_model() {
        for spec in TABLE.iter().filter(|s| s.values_list.is_some()) {
            assert!(spec.is_list() || spec.data_type == DataType::OptionList);
        }
        let mut dm = model();
        for name in ["TxStartPoint", "TxStopPoint"] {
            let allowed = TABLE
                .iter()
                .find(|s| s.variable == name)
                .unwrap()
                .values_list;
            let members = allowed.unwrap();
            set_ok(&mut dm, "TxCtrlr", name, members);
            assert_eq!(dm.points(name).len(), members.split(',').count());
        }
        for member in MEASURANDS.split(',') {
            assert!(
                Measurand::ALL.iter().any(|m| m.as_str() == member),
                "{member}"
            );
        }
    }

    #[tokio::test]
    async fn accessors_return_the_defaults() {
        let actor = actor();
        assert_eq!(actor.heartbeat_interval_secs(), 30);
        assert_eq!(actor.message_timeout(), Duration::from_secs(30));
        assert_eq!(actor.tx_start_points(), [StartStopPoint::PowerPathClosed]);
        assert_eq!(
            actor.tx_stop_points(),
            [StartStopPoint::EvConnected, StartStopPoint::Authorized]
        );
        assert_eq!(actor.tx_attempts(), 3);
        assert_eq!(actor.tx_attempt_interval(), Duration::from_secs(60));
        assert_eq!(actor.tx_updated_interval(), 30);
        assert_eq!(
            actor.tx_started_measurands(),
            [Measurand::EnergyActiveImportRegister]
        );
        assert_eq!(
            actor.tx_updated_measurands(),
            [
                Measurand::EnergyActiveImportRegister,
                Measurand::PowerActiveImport
            ]
        );
        assert_eq!(
            actor.tx_ended_measurands(),
            [Measurand::EnergyActiveImportRegister]
        );
        assert_eq!(actor.tx_ended_interval(), 0);
        assert_eq!(actor.aligned_tx_ended_interval(), 0);
        assert_eq!(actor.aligned_tx_ended_measurands(), []);
        assert_eq!(actor.aligned_interval(), 0);
        assert_eq!(actor.offline_threshold(), Duration::from_secs(60));
        assert!(actor.authorize_remote_start());
        assert!(actor.local_authorize_offline());
        assert!(!actor.local_pre_authorize());
        assert!(!actor.offline_tx_for_unknown_id());
        assert_eq!(actor.ev_connection_timeout(), Duration::from_secs(60));
        assert!(actor.stop_tx_on_ev_side_disconnect());
        assert!(actor.stop_tx_on_invalid_id());
        assert_eq!(actor.basic_auth_password(), None);
        for which in [
            ItemsPer::GetReport,
            ItemsPer::GetVariables,
            ItemsPer::SetVariables,
        ] {
            assert_eq!(actor.items_per_message(which), 100);
        }
        assert_eq!(actor.ws_ping_interval(), Some(Duration::from_secs(30)));
    }

    #[test]
    fn get_echoes_the_item_and_defaults_the_attribute_type() {
        let dm = model();
        let result = get(
            &dm,
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", None),
            None,
        );
        assert_eq!(result.attribute_status, GetVariableStatus::Accepted);
        assert_eq!(result.attribute_type, Some(AttributeType::Actual));
        assert_eq!(result.attribute_value.as_deref(), Some("30"));
        assert_eq!(result.component.name, "OCPPCommCtrlr");
        assert_eq!(result.variable.name, "HeartbeatInterval");
    }

    #[test]
    fn get_reports_unknown_items_without_a_value() {
        let dm = model();
        let cases = [
            (
                comp("Nope"),
                var("X", None),
                None,
                GetVariableStatus::UnknownComponent,
            ),
            (
                comp("OCPPCommCtrlr"),
                var("Nope", None),
                None,
                GetVariableStatus::UnknownVariable,
            ),
            (
                comp("OCPPCommCtrlr"),
                var("HeartbeatInterval", None),
                Some(AttributeType::Target),
                GetVariableStatus::NotSupportedAttributeType,
            ),
            (
                comp("OCPPCommCtrlr"),
                var("HeartbeatInterval", None),
                Some(AttributeType::MaxSet),
                GetVariableStatus::NotSupportedAttributeType,
            ),
        ];
        for (component, variable, kind, status) in cases {
            let result = get(&dm, component, variable, kind);
            assert_eq!(result.attribute_status, status);
            assert_eq!(result.attribute_value, None);
        }
    }

    #[test]
    fn get_matches_instances_exactly() {
        let dm = model();
        let attempts = |instance| {
            get(
                &dm,
                comp("OCPPCommCtrlr"),
                var("MessageAttempts", instance),
                None,
            )
            .attribute_status
        };
        assert_eq!(
            attempts(Some("TransactionEvent")),
            GetVariableStatus::Accepted
        );
        assert_eq!(attempts(None), GetVariableStatus::UnknownVariable);
        assert_eq!(attempts(Some("")), GetVariableStatus::UnknownVariable);
        assert_eq!(attempts(Some("Other")), GetVariableStatus::UnknownVariable);
        let plain = get(
            &dm,
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", Some("")),
            None,
        );
        assert_eq!(plain.attribute_status, GetVariableStatus::Accepted);
        let with_instance = Component {
            instance: Some("x".to_owned()),
            ..comp("OCPPCommCtrlr")
        };
        let result = get(&dm, with_instance, var("HeartbeatInterval", None), None);
        assert_eq!(result.attribute_status, GetVariableStatus::UnknownComponent);
    }

    #[test]
    fn get_addresses_evses_and_connectors() {
        let dm = model();
        let status = |component| get(&dm, component, var("AvailabilityState", None), None);
        let evse = status(evse_comp("EVSE", 2, None));
        assert_eq!(evse.attribute_value.as_deref(), Some("evse2"));
        let connector = status(evse_comp("Connector", 1, Some(1)));
        assert_eq!(connector.attribute_value.as_deref(), Some("conn1.1"));
        assert_eq!(
            status(comp("ChargingStation")).attribute_value.as_deref(),
            Some("StationAvailability")
        );
        for component in [
            evse_comp("EVSE", 3, None),
            evse_comp("EVSE", 0, None),
            evse_comp("EVSE", -1, None),
            evse_comp("Connector", 1, Some(2)),
            comp("EVSE"),
            comp("Connector"),
            evse_comp("ChargingStation", 1, None),
        ] {
            assert_eq!(
                status(component).attribute_status,
                GetVariableStatus::UnknownComponent
            );
        }
        let power = get(&dm, evse_comp("EVSE", 1, None), var("Power", None), None);
        assert_eq!(power.attribute_value.as_deref(), Some("power1"));
    }

    #[test]
    fn get_rejects_the_write_only_password() {
        let mut dm = model();
        set_ok(&mut dm, "SecurityCtrlr", "BasicAuthPassword", SECRET);
        let result = get(
            &dm,
            comp("SecurityCtrlr"),
            var("BasicAuthPassword", None),
            None,
        );
        assert_eq!(result.attribute_status, GetVariableStatus::Rejected);
        assert_eq!(result.attribute_value, None);
        assert!(!serde_json::to_string(&result).unwrap().contains(SECRET));
    }

    #[test]
    fn set_accepts_a_valid_value_and_echoes_the_item() {
        let mut dm = model();
        let result = set(
            &mut dm,
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", None),
            "45",
            None,
        );
        assert_eq!(result.attribute_status, SetVariableStatus::Accepted);
        assert_eq!(result.attribute_type, Some(AttributeType::Actual));
        assert_eq!(result.variable.name, "HeartbeatInterval");
        let read = get(
            &dm,
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", None),
            None,
        );
        assert_eq!(read.attribute_value.as_deref(), Some("45"));
    }

    #[test]
    fn set_reports_unknown_items() {
        let mut dm = model();
        let status = |dm: &mut DeviceModel, c: &str, v: &str, kind| {
            set(dm, comp(c), var(v, None), "1", kind).attribute_status
        };
        assert_eq!(
            status(&mut dm, "Nope", "X", None),
            SetVariableStatus::UnknownComponent
        );
        assert_eq!(
            status(&mut dm, "OCPPCommCtrlr", "Nope", None),
            SetVariableStatus::UnknownVariable
        );
        assert_eq!(
            status(
                &mut dm,
                "OCPPCommCtrlr",
                "ResetRetries",
                Some(AttributeType::MinSet)
            ),
            SetVariableStatus::NotSupportedAttributeType
        );
    }

    #[test]
    fn set_rejects_bad_formats_ranges_and_read_only_variables() {
        let mut dm = model();
        let cases = [
            ("OCPPCommCtrlr", "HeartbeatInterval", "abc"),
            ("OCPPCommCtrlr", "HeartbeatInterval", "1.5"),
            ("OCPPCommCtrlr", "HeartbeatInterval", "0"),
            ("OCPPCommCtrlr", "HeartbeatInterval", ""),
            ("OCPPCommCtrlr", "ResetRetries", "-1"),
            ("OCPPCommCtrlr", "ResetRetries", "1001"),
            ("AuthCtrlr", "LocalPreAuthorize", "yes"),
            ("AuthCtrlr", "LocalPreAuthorize", "TRUE"),
            ("TxCtrlr", "TxStopPoint", "DataSigned,Authorized"),
            ("OCPPCommCtrlr", "UnlockOnEVSideDisconnect", "true"),
            ("TxCtrlr", "TxStartPoint", ""),
            ("TxCtrlr", "TxStopPoint", "Authorized,Authorized"),
            ("SampledDataCtrlr", "TxUpdatedMeasurands", "Nonsense"),
            ("DeviceDataCtrlr", "ItemsPerMessage", "5"),
            ("OCPPCommCtrlr", "MessageTimeout", "30"),
            ("SecurityCtrlr", "SecurityProfile", "1"),
            ("EVSE", "AllowReset", "true"),
        ];
        for (component, variable, value) in cases {
            let instance = match variable {
                "ItemsPerMessage" => Some("GetReport"),
                "MessageTimeout" => Some("Default"),
                _ => None,
            };
            let result = set(
                &mut dm,
                comp(component),
                var(variable, instance),
                value,
                None,
            );
            // `EVSE` needs an EVSE number, so it is unknown at the station level.
            let expected = if component == "EVSE" {
                SetVariableStatus::UnknownComponent
            } else {
                SetVariableStatus::Rejected
            };
            assert_eq!(
                result.attribute_status, expected,
                "{component}.{variable}={value:?}"
            );
        }
        let read_only = set(
            &mut dm,
            evse_comp("EVSE", 1, None),
            var("AllowReset", None),
            "true",
            None,
        );
        assert_eq!(read_only.attribute_status, SetVariableStatus::Rejected);
        assert_eq!(
            read_only
                .attribute_status_info
                .map(|i| i.reason_code)
                .as_deref(),
            Some("ReadOnly")
        );
        assert!(dm.persist().values.is_empty());
    }

    #[test]
    fn reconnect_variables_have_units_limits_and_persistent_overrides() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut config = config(1);
            config.protocol = protocol;
            let mut dm = DeviceModel::new(&config);
            let report = report_text(&dm, ReportBase::ConfigurationInventory);
            for (name, unit, default, value, invalid) in [
                ("RetryBackOffWaitMinimum", Some("s"), "1", "3", "0"),
                ("RetryBackOffRandomRange", Some("s"), "0", "7", "-1"),
                ("RetryBackOffRepeatTimes", None, "5", "0", "-1"),
            ] {
                let read =
                    |dm: &DeviceModel| get(dm, comp(OCPP), var(name, None), None).attribute_value;
                assert_eq!(read(&dm).as_deref(), Some(default), "{name}");
                let row = report
                    .iter()
                    .find(|row| row.component.name == OCPP && row.variable.name == name)
                    .unwrap();
                let meta = row.variable_characteristics.as_ref().unwrap();
                assert_eq!(meta.data_type, DataType::Integer);
                assert_eq!(meta.unit.as_deref(), unit);
                assert_eq!(
                    row.variable_attribute[0].mutability,
                    Some(Mutability::ReadWrite)
                );
                set_ok(&mut dm, OCPP, name, value);
                for bad in [invalid, "1.5", "2147483648"] {
                    let result = set(&mut dm, comp(OCPP), var(name, None), bad, None);
                    assert_eq!(result.attribute_status, SetVariableStatus::Rejected);
                }
                let mut restored = DeviceModel::new(&config);
                restored.restore(&dm.persist());
                assert_eq!(read(&restored).as_deref(), Some(value), "{name}");
            }
        }
    }

    #[test]
    fn reconnect_minimum_distinguishes_a_write_from_a_rounded_launch_default() {
        let mut config = config(1);
        config.reconnect.initial_delay_ms = 1_500;
        let mut dm = DeviceModel::new(&config);
        assert_eq!(dm.uint(OCPP, "RetryBackOffWaitMinimum", None), 2);
        assert_eq!(dm.retry_minimum(), Duration::from_millis(1_500));
        set_ok(&mut dm, OCPP, "RetryBackOffWaitMinimum", "2");
        let mut restored = DeviceModel::new(&config);
        restored.restore(&dm.persist());
        assert_eq!(restored.retry_minimum(), Duration::from_secs(2));
    }

    #[test]
    fn message_timeout_is_read_only_and_keeps_its_value() {
        let mut dm = model();
        let before = dm.uint(OCPP, "MessageTimeout", Some("Default"));
        let result = set(
            &mut dm,
            comp("OCPPCommCtrlr"),
            var("MessageTimeout", Some("Default")),
            &(before + 5).to_string(),
            None,
        );
        assert_eq!(result.attribute_status, SetVariableStatus::Rejected);
        assert_eq!(dm.uint(OCPP, "MessageTimeout", Some("Default")), before);
        assert!(dm.persist().values.is_empty());
    }

    #[test]
    fn set_normalizes_member_lists() {
        let mut dm = model();
        set_ok(
            &mut dm,
            "TxCtrlr",
            "TxStartPoint",
            "Authorized, EVConnected",
        );
        assert_eq!(
            dm.points("TxStartPoint"),
            [StartStopPoint::Authorized, StartStopPoint::EvConnected]
        );
        set_ok(&mut dm, "AlignedDataCtrlr", "Measurands", "");
        assert_eq!(dm.measurands(ALIGNED, "Measurands").len(), 0);
    }

    #[test]
    fn basic_auth_password_accepts_the_allowed_symbols_and_length_limits() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut cfg = config(1);
            cfg.protocol = protocol;
            let mut dm = DeviceModel::new(&cfg);
            let suffix = "aZ9*-_=:+|@.";
            for len in [16, 40, 64] {
                let value = format!("{}{suffix}", "p".repeat(len - suffix.len()));
                set_ok(&mut dm, SECURITY, "BasicAuthPassword", &value);
                assert!(dm.password().is_some_and(|stored| stored == value));
            }
        }
    }

    #[test]
    fn basic_auth_password_rejection_keeps_the_previous_value() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut cfg = config(1);
            cfg.protocol = protocol;
            let mut dm = DeviceModel::new(&cfg);
            let current = "Aa0.".repeat(6);
            set_ok(&mut dm, SECURITY, "BasicAuthPassword", &current);
            let mut check = |value: &str, reason: &str| {
                let result = set(
                    &mut dm,
                    comp(SECURITY),
                    var("BasicAuthPassword", None),
                    value,
                    None,
                );
                assert_eq!(result.attribute_status, SetVariableStatus::Rejected);
                let info = result.attribute_status_info.unwrap();
                assert_eq!(info.reason_code, reason);
                let message = info.additional_info.unwrap();
                assert!(!message.contains(&current));
                if value.len() > 1 {
                    assert!(!message.contains(value));
                }
                assert!(dm.password().is_some_and(|stored| stored == current));
            };
            for len in [0, 1, 15, 65] {
                check(&"p".repeat(len), "ValueOutOfRange");
            }
            for ch in [' ', '\n', '/', '%', '!', 'é'] {
                check(&format!("{}{ch}", "p".repeat(15)), "InvalidValue");
            }
        }
    }

    #[test]
    fn persist_keeps_only_changed_non_secret_values() {
        let mut dm = model();
        assert!(dm.persist().values.is_empty());
        set_ok(&mut dm, "OCPPCommCtrlr", "HeartbeatInterval", "45");
        set_ok(&mut dm, "AuthCtrlr", "LocalPreAuthorize", "true");
        set_ok(&mut dm, "SecurityCtrlr", "BasicAuthPassword", SECRET);
        let persisted = dm.persist();
        assert_eq!(persisted.values.len(), 2);
        assert_eq!(persisted.values["OCPPCommCtrlr.HeartbeatInterval"], "45");
        assert!(!serde_json::to_string(&persisted).unwrap().contains(SECRET));
        set_ok(&mut dm, "OCPPCommCtrlr", "HeartbeatInterval", "30");
        assert_eq!(dm.persist().values.len(), 1);
    }

    #[test]
    fn restore_ignores_unknown_keys_and_invalid_values() {
        let mut dm = model();
        let mut persisted = DeviceModelPersist::default();
        for (key, value) in [
            ("OCPPCommCtrlr.HeartbeatInterval", "45"),
            ("OCPPCommCtrlr.MessageAttempts.TransactionEvent", "5"),
            ("OCPPCommCtrlr.ResetRetries", "bad"),
            ("OCPPCommCtrlr.NoSuchVariable", "1"),
            ("OCPPCommCtrlr.MessageTimeout.Default", "99"),
            ("ClockCtrlr.DateTime", "2020-01-01T00:00:00Z"),
            ("SecurityCtrlr.BasicAuthPassword", SECRET),
            ("EVSE.AllowReset", "true"),
            ("SmartChargingCtrlr.RateUnit", "A"),
        ] {
            persisted.values.insert(key.to_owned(), value.to_owned());
        }
        dm.restore(&persisted);
        assert_eq!(dm.uint(OCPP, "HeartbeatInterval", None), 45);
        assert_eq!(
            dm.uint(OCPP, "MessageAttempts", Some("TransactionEvent")),
            5
        );
        assert_eq!(dm.uint(OCPP, "ResetRetries", None), 3);
        assert_eq!(
            dm.uint(OCPP, "MessageTimeout", Some("Default")),
            u32::try_from(StationConfig::default().call_timeout().as_secs()).unwrap()
        );
        assert_eq!(dm.password(), None);
        assert_eq!(dm.persist().values.len(), 2);
    }

    #[test]
    fn writable_evse_variables_keep_one_value_per_evse_across_a_restore() {
        let mut v21 = config(2);
        v21.protocol = Protocol::V21;
        let mut dm = DeviceModel::new(&v21);
        let enabled = |dm: &DeviceModel, evse| dm.evse_text(V2X, "Enabled", None, evse);
        let result = set(
            &mut dm,
            evse_comp(V2X, 1, None),
            var("Enabled", None),
            "true",
            None,
        );
        assert_eq!(result.attribute_status, SetVariableStatus::Accepted);
        let result = set(
            &mut dm,
            evse_comp(V2X, 2, None),
            var("TxUpdatedMeasurands", Some("CentralSetpoint")),
            "Power.Active.Export",
            None,
        );
        assert_eq!(result.attribute_status, SetVariableStatus::Accepted);
        assert_eq!(
            (enabled(&dm, 1).as_str(), enabled(&dm, 2).as_str()),
            ("true", "false")
        );
        let persisted = dm.persist();
        assert_eq!(persisted.values["EVSE1/V2XChargingCtrlr.Enabled"], "true");
        let mut restored = DeviceModel::new(&v21);
        let mut with_unknown = persisted.clone();
        for key in [
            "EVSE9/V2XChargingCtrlr.Enabled",
            "EVSEx/V2XChargingCtrlr.Enabled",
        ] {
            with_unknown
                .values
                .insert(key.to_owned(), "true".to_owned());
        }
        restored.restore(&with_unknown);
        assert_eq!(restored.persist(), persisted);
        assert_eq!(enabled(&restored, 1), "true");
        assert_eq!(
            restored.evse_measurands(V2X, "TxUpdatedMeasurands", Some("CentralSetpoint"), 2),
            [Measurand::PowerActiveExport]
        );
        assert_eq!(
            restored.evse_measurands(V2X, "TxUpdatedMeasurands", Some("CentralSetpoint"), 1),
            []
        );
    }

    fn report_text(dm: &DeviceModel, base: ReportBase) -> Vec<ReportData> {
        dm.report_items(base, &live)
    }

    /// B08.FR.09: a component whose `Enabled` variable exists only with instances (2.1
    /// `TariffCostCtrlr`) meets the `Enabled` criterion when one of them is true; with every
    /// instance false it is left out (TC_B_16_CS).
    #[test]
    fn instanced_enabled_variables_decide_the_enabled_criterion() {
        let mut config = config(2);
        config.protocol = Protocol::V21;
        let mut dm = DeviceModel::new(&config);
        let tariff_reported = |dm: &DeviceModel| {
            dm.report_items_for(&[ComponentCriterion::Enabled], &[], &live)
                .iter()
                .any(|row| row.component.name == TARIFF)
        };
        assert!(
            !tariff_reported(&dm),
            "every TariffCostCtrlr.Enabled is false"
        );
        let result = set(
            &mut dm,
            comp(TARIFF),
            var("Enabled", Some("Cost")),
            "true",
            None,
        );
        assert_eq!(result.attribute_status, SetVariableStatus::Accepted);
        assert!(
            tariff_reported(&dm),
            "TariffCostCtrlr.Enabled[Cost] is true"
        );
    }

    /// Part 2 `VariableCharacteristicsType`: `valuesList` is required for OptionList,
    /// SequenceList and MemberList variables (TC_B_13_CS, TC_B_17_CS).
    #[test]
    fn every_option_list_reports_its_values() {
        let report = report_text(&model(), ReportBase::FullInventory);
        let options: Vec<&ReportData> = report
            .iter()
            .filter(|row| {
                row.variable_characteristics
                    .as_ref()
                    .is_some_and(|c| c.data_type == DataType::OptionList)
            })
            .collect();
        assert!(
            options
                .iter()
                .any(|row| row.variable.name == "AvailabilityState")
        );
        for row in options {
            let characteristics = row.variable_characteristics.as_ref().unwrap();
            assert!(
                characteristics.values_list.is_some(),
                "{}.{} has no valuesList",
                row.component.name,
                row.variable.name
            );
        }
    }

    #[test]
    fn inventory_reports_the_power_limit_per_evse_and_the_21_token_types() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut config = config(2);
            config.protocol = protocol;
            config.nominal_power_w = 11_000;
            let entries = report_text(&DeviceModel::new(&config), ReportBase::FullInventory);
            let powers: Vec<_> = entries
                .iter()
                .filter(|row| row.component.name == "EVSE" && row.variable.name == "Power")
                .collect();
            assert_eq!(powers.len(), 2);
            for row in powers {
                let meta = row.variable_characteristics.as_ref().unwrap();
                assert_eq!(meta.max_limit, Some(11_000.0));
            }
            let tokens = entries.iter().find(|row| {
                row.component.name == AUTH && row.variable.name == "SupportedIdTokenTypes"
            });
            assert_eq!(tokens.is_some(), protocol == Protocol::V21);
            if let Some(tokens) = tokens {
                let list = crate::ocpp::v2::types::IdTokenType::V21_NAMES.join(",");
                let meta = tokens.variable_characteristics.as_ref().unwrap();
                assert_eq!(meta.data_type, DataType::MemberList);
                assert_eq!(meta.values_list, Some(list.clone()));
                assert_eq!(
                    tokens.variable_attribute[0].mutability,
                    Some(Mutability::ReadOnly)
                );
                assert_eq!(tokens.variable_attribute[0].value, Some(list));
            }
        }
    }

    #[test]
    fn supported_limits_is_a_21_only_read_only_member_list() {
        let selector = ComponentVariable {
            component: comp(TX),
            variable: Some(var("SupportedLimits", None)),
            custom_data: None,
        };
        let mut config = config(2);
        config.protocol = Protocol::V21;
        let with_limits = DeviceModel::new(&config);
        let report = with_limits.report_items_for(&[], std::slice::from_ref(&selector), &live);
        let [row] = report.as_slice() else {
            panic!("expected one SupportedLimits row, got {report:?}");
        };
        let [attribute] = row.variable_attribute.as_slice() else {
            panic!("expected one SupportedLimits attribute");
        };
        assert_eq!(attribute.mutability, Some(Mutability::ReadOnly));
        assert_eq!(
            attribute.value.as_deref(),
            Some("maxEnergy,maxTime,maxCost")
        );
        let characteristics = row.variable_characteristics.as_ref().unwrap();
        assert_eq!(characteristics.data_type, DataType::MemberList);
        assert_eq!(
            characteristics.values_list.as_deref(),
            Some("maxEnergy,maxTime,maxCost,maxSoC")
        );
        assert!(report_text(&with_limits, ReportBase::FullInventory).contains(row));

        let legacy = model();
        assert_eq!(
            legacy.report_items_for(&[], &[selector], &live),
            Vec::<ReportData>::new()
        );
        assert!(
            report_text(&legacy, ReportBase::FullInventory)
                .iter()
                .all(|row| row.variable.name != "SupportedLimits")
        );
    }

    #[test]
    fn basic_profile_omits_transaction_resumption() {
        let mut config = config(1);
        config.protocol = Protocol::V21;
        config.hardware.basic_profile = true;
        let mut dm = DeviceModel::new(&config);
        for (variable, value) in [
            ("TxResumptionTimeout", "60"),
            ("TxAllowEnergyTransferResumption", "true"),
        ] {
            let read = get(&dm, comp(TX), var(variable, None), None);
            assert_eq!(read.attribute_status, GetVariableStatus::UnknownVariable);
            let write = set(&mut dm, comp(TX), var(variable, None), value, None);
            assert_eq!(write.attribute_status, SetVariableStatus::UnknownVariable);
            for base in [
                ReportBase::FullInventory,
                ReportBase::ConfigurationInventory,
            ] {
                assert!(
                    report_text(&dm, base)
                        .iter()
                        .all(|item| item.variable.name != variable)
                );
            }
        }
    }

    #[test]
    fn basic_profile_capabilities_are_read_only_in_values_and_reports() {
        for basic in [true, false] {
            let mut config = config(1);
            config.protocol = Protocol::V21;
            config.hardware.basic_profile = basic;
            let mut dm = DeviceModel::new(&config);
            let full = report_text(&dm, ReportBase::FullInventory);
            let writable = report_text(&dm, ReportBase::ConfigurationInventory);
            for (component, variable, expected, other) in [
                (SMART, "RateUnit", if basic { "A" } else { "A,W" }, "W"),
                (
                    RESERVATION,
                    "NonEvseSpecific",
                    if basic { "false" } else { "true" },
                    "true",
                ),
            ] {
                let result = set(&mut dm, comp(component), var(variable, None), other, None);
                assert_eq!(result.attribute_status, SetVariableStatus::Rejected);
                assert_eq!(dm.station_text(component, variable, None), expected);
                let row = full
                    .iter()
                    .find(|row| row.variable.name == variable)
                    .unwrap();
                assert_eq!(
                    row.variable_attribute[0].mutability,
                    Some(Mutability::ReadOnly)
                );
                assert_eq!(row.variable_attribute[0].value.as_deref(), Some(expected));
                assert!(!writable.iter().any(|row| row.variable.name == variable));
            }
            assert_eq!(
                full.iter()
                    .any(|row| row.variable.name == "SupportedAdditionalPurposes"),
                !basic
            );
            assert_eq!(
                full.iter()
                    .any(|row| row.variable.name == "ChargingProfilePersistence"
                        && row.variable.instance.as_deref() == Some("LocalGeneration")),
                !basic
            );
        }
    }

    #[test]
    fn configuration_report_lists_the_settable_variables_with_characteristics() {
        let dm = model();
        let items = report_text(&dm, ReportBase::ConfigurationInventory);
        assert!(items.len() > 1);
        for item in &items {
            let attribute = &item.variable_attribute[0];
            assert_ne!(attribute.mutability, Some(Mutability::ReadOnly));
            assert!(item.variable_characteristics.is_some());
            assert!(item.component.evse.is_none());
        }
        assert!(items.iter().any(|i| i.variable.name == "BasicAuthPassword"));
    }

    #[test]
    fn full_report_covers_every_component_and_attribute() {
        let dm = model();
        let items = report_text(&dm, ReportBase::FullInventory);
        let station = TABLE
            .iter()
            .filter(|s| s.scope == Scope::Station && !s.v21_only)
            .count();
        let evse = TABLE
            .iter()
            .filter(|s| s.scope == Scope::Evse && !s.v21_only)
            .count();
        let connector = dm.specs().filter(|s| s.scope == Scope::Connector).count();
        assert_eq!(items.len(), station + 2 * (evse + connector));
        for item in &items {
            assert_eq!(item.variable_attribute.len(), 1);
            assert_eq!(item.variable_attribute[0].kind, Some(AttributeType::Actual));
            assert!(item.variable_characteristics.is_some());
        }
        let heartbeat = items
            .iter()
            .find(|i| i.variable.name == "HeartbeatInterval")
            .and_then(|i| i.variable_characteristics.as_ref())
            .unwrap();
        assert_eq!(heartbeat.data_type, DataType::Integer);
        assert_eq!(heartbeat.unit.as_deref(), Some("s"));
        assert_eq!(heartbeat.min_limit, Some(1.0));
        let points = items
            .iter()
            .find(|i| i.variable.name == "TxStartPoint")
            .and_then(|i| i.variable_characteristics.as_ref())
            .unwrap();
        assert_eq!(points.values_list.as_deref(), Some(START_POINTS));
        let connector = items
            .iter()
            .find(|i| {
                i.component.name == "Connector"
                    && i.variable.name == "AvailabilityState"
                    && i.component.evse.as_ref().is_some_and(|e| e.id == 2)
            })
            .unwrap();
        assert_eq!(
            connector.component.evse.as_ref().unwrap().connector_id,
            Some(1)
        );
        assert_eq!(
            connector.variable_attribute[0].value.as_deref(),
            Some("conn2.1")
        );
    }

    #[test]
    fn summary_report_holds_the_availability_states() {
        let dm = model();
        let items = report_text(&dm, ReportBase::SummaryInventory);
        assert_eq!(items.len(), 1 + 2 + 2);
        assert!(items.iter().all(|i| i.variable.name == "AvailabilityState"));
        // Optional for a summary in Part 2 (B07.FR.09), checked by TC_B_14_CS.
        assert!(items.iter().all(|i| {
            i.variable_characteristics
                .as_ref()
                .is_some_and(|c| c.data_type == DataType::OptionList && c.values_list.is_some())
        }));
    }

    #[test]
    fn report_never_carries_the_password() {
        let mut dm = model();
        set_ok(&mut dm, "SecurityCtrlr", "BasicAuthPassword", SECRET);
        for base in [
            ReportBase::ConfigurationInventory,
            ReportBase::FullInventory,
            ReportBase::SummaryInventory,
        ] {
            let items = report_text(&dm, base);
            assert!(!serde_json::to_string(&items).unwrap().contains(SECRET));
        }
        let items = report_text(&dm, ReportBase::FullInventory);
        let password = items
            .iter()
            .find(|i| i.variable.name == "BasicAuthPassword")
            .unwrap();
        assert_eq!(password.variable_attribute[0].value, None);
        assert_eq!(
            password.variable_attribute[0].mutability,
            Some(Mutability::WriteOnly)
        );
        let limits = password.variable_characteristics.as_ref().unwrap();
        assert_eq!(limits.min_limit, Some(16.0));
        assert_eq!(limits.max_limit, Some(64.0));
    }

    #[test]
    fn chunks_carry_increasing_sequence_numbers_and_tbc() {
        let dm = model();
        let items = report_text(&dm, ReportBase::FullInventory);
        let total = items.len();
        let mut job = ReportJob {
            request_id: 7,
            remaining: VecDeque::from(items),
            seq_no: 0,
            in_flight: false,
        };
        let at = Utc::now();
        let mut seen = 0;
        let mut seq = 0;
        loop {
            let chunk = job.take_chunk(3, at);
            assert_eq!(chunk.request_id, 7);
            assert_eq!(chunk.seq_no, seq);
            let count = chunk.report_data.as_ref().unwrap().len();
            assert!((1..=3).contains(&count));
            seen += count;
            seq += 1;
            if job.remaining.is_empty() {
                assert_eq!(chunk.tbc, None);
                break;
            }
            assert_eq!(chunk.tbc, Some(true));
        }
        assert_eq!(seen, total);
        assert_eq!(seq, i32::try_from(total.div_ceil(3)).unwrap());
    }

    #[test]
    fn debug_output_hides_the_password() {
        let mut dm = model();
        set_ok(&mut dm, "SecurityCtrlr", "BasicAuthPassword", SECRET);
        assert!(!format!("{dm:?}").contains(SECRET));
    }

    #[tokio::test]
    async fn snapshot_views_hide_the_password_and_skip_the_clock() {
        let mut actor = actor();
        set_ok(&mut actor.dm, "SecurityCtrlr", "BasicAuthPassword", SECRET);
        set_ok(&mut actor.dm, "OCPPCommCtrlr", "HeartbeatInterval", "45");
        actor.state.security_profile = 2;
        actor.refresh_variable_views();
        let views = &actor.state.variables;
        assert!(!views.is_empty() && views.len() <= MAX_VIEWS);
        assert!(!serde_json::to_string(views).unwrap().contains(SECRET));
        let find = |name: &str| views.iter().find(|v| v.variable == name).unwrap();
        let password = find("BasicAuthPassword");
        assert_eq!(password.value, None);
        assert_eq!(password.mutability, Mutability::WriteOnly);
        assert_eq!(find("HeartbeatInterval").value.as_deref(), Some("45"));
        assert_eq!(find("SecurityProfile").value.as_deref(), Some("2"));
        assert!(views.iter().all(|v| v.variable != "DateTime"));
        assert!(
            views
                .iter()
                .all(|v| v.component != "EVSE" && v.component != "Connector")
        );
        let before = views.clone();
        actor.refresh_variable_views();
        assert_eq!(actor.state.variables, before);
    }

    #[tokio::test]
    async fn local_set_variable_applies_and_reports_failures() {
        let mut actor = actor();
        let (tx, rx) = oneshot::channel();
        actor.cmd_set_variable(
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", None),
            "12".to_owned(),
            tx,
        );
        assert!(matches!(rx.await, Ok(Ok(Outcome2::Done))));
        assert_eq!(actor.heartbeat_interval_secs(), 12);
        assert_eq!(actor.state.heartbeat_interval_secs, 12);

        let (tx, rx) = oneshot::channel();
        actor.cmd_set_variable(
            comp("OCPPCommCtrlr"),
            var("HeartbeatInterval", None),
            "0".to_owned(),
            tx,
        );
        assert!(matches!(
            rx.await,
            Ok(Err(StationError::InvalidArgument(_)))
        ));
        assert_eq!(actor.heartbeat_interval_secs(), 12);

        let (tx, rx) = oneshot::channel();
        actor.cmd_set_variable(
            comp("SecurityCtrlr"),
            var("BasicAuthPassword", None),
            SECRET.to_owned(),
            tx,
        );
        assert!(matches!(rx.await, Ok(Ok(Outcome2::Done))));
        assert!(matches!(actor.basic_auth_password(), Some(SECRET)));

        let legacy = "p".repeat(8);
        actor.dm.set_password(Some(legacy.clone()));
        let (tx, rx) = oneshot::channel();
        let short = "x".repeat(15);
        actor.cmd_set_variable(
            comp(SECURITY),
            var("BasicAuthPassword", None),
            short.clone(),
            tx,
        );
        let Err(StationError::InvalidArgument(message)) = rx.await.unwrap() else {
            panic!("a short password must be rejected");
        };
        assert!(!message.contains(&short));
        assert!(!message.contains(&legacy));
        assert!(matches!(actor.basic_auth_password(), Some(stored) if stored == legacy));
    }

    #[test]
    fn recording_line_of_a_local_command_is_redacted() {
        let command = Command2::SetVariable {
            component: comp("SecurityCtrlr"),
            variable: var("BasicAuthPassword", None),
            value: SECRET.to_owned(),
        };
        let mut line = serde_json::to_value(&command).unwrap();
        assert!(
            line.to_string().contains(SECRET),
            "sentinel is in the raw command"
        );
        crate::recording::redact_value(&mut line);
        assert!(!line.to_string().contains(SECRET), "leaked: {line}");
        assert_eq!(line["command"], json!("set_variable"));
        // Other variables stay readable in a recording.
        let other = Command2::SetVariable {
            component: comp("OCPPCommCtrlr"),
            variable: var("HeartbeatInterval", None),
            value: "45".to_owned(),
        };
        let mut line = serde_json::to_value(&other).unwrap();
        crate::recording::redact_value(&mut line);
        assert_eq!(line["attributeValue"], json!("45"));
    }

    #[test]
    fn set_variables_frame_is_redacted_by_the_payload_rules() {
        let mut payload = json!({"setVariableData": [{
            "attributeValue": SECRET,
            "component": {"name": "SecurityCtrlr"},
            "variable": {"name": "BasicAuthPassword"}
        }]});
        crate::ocpp::frame::redact_payload(&mut payload);
        assert!(!payload.to_string().contains(SECRET));
    }
}
