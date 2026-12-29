//! The OCPP 2.0.1 table of the action registry: the 40 actions a central system sends and
//! the 25 actions a charge station sends. The names follow the payload layer
//! (`kirby_ocpp_core::ocpp::v2::registry`). The OCPP 2.1 table ([`super::ocpp21`]) builds on
//! this one.
//!
//! Twenty-two central-system actions have a typed payload and a form specification, and the
//! four certificate actions (`CertificateSigned`, `DeleteCertificate`,
//! `GetInstalledCertificateIds`, `InstallCertificate`) and `SetNetworkProfile` have a form as
//! well. The other 13 have no fields: their payload is sent raw. The menu groups follow the
//! functional blocks of the specification ([`GROUPS`]).

use super::{ActionGroup, ActionSpec, Condition, FieldSpec, FieldType, ProtocolActions};

pub(super) const fn field(
    name: &'static str,
    label: &'static str,
    ty: FieldType,
    required: bool,
) -> FieldSpec {
    FieldSpec {
        name,
        label,
        ty,
        min: None,
        choices: &[],
        default: None,
        required,
        hint: "",
        when: None,
    }
}

pub(super) const fn text(name: &'static str, label: &'static str, required: bool) -> FieldSpec {
    field(name, label, FieldType::Text, required)
}

pub(super) const fn number(name: &'static str, label: &'static str, required: bool) -> FieldSpec {
    FieldSpec {
        min: Some(0),
        ..field(name, label, FieldType::Integer, required)
    }
}

pub(super) const fn json(name: &'static str, label: &'static str, required: bool) -> FieldSpec {
    field(name, label, FieldType::Json, required)
}

pub(super) const fn choice(
    name: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    required: bool,
) -> FieldSpec {
    FieldSpec {
        choices,
        ..field(name, label, FieldType::Choice, required)
    }
}

pub(super) const fn with_default(spec: FieldSpec, default: &'static str) -> FieldSpec {
    FieldSpec {
        default: Some(default),
        ..spec
    }
}

pub(super) const fn with_hint(spec: FieldSpec, hint: &'static str) -> FieldSpec {
    FieldSpec { hint, ..spec }
}

pub(super) const fn action(
    name: &'static str,
    title: &'static str,
    summary: &'static str,
    fields: &'static [FieldSpec],
) -> ActionSpec {
    ActionSpec {
        name,
        group: group_of(name),
        title,
        summary,
        fields,
    }
}

/// The menu group of every central-system action of 2.0.1 and 2.1, by functional block.
const GROUPS: &[(&str, ActionGroup)] = {
    use ActionGroup::{
        Authorization, BatterySwap, Bidirectional, DataTransfer, DerControl, Diagnostics, Display,
        Firmware, Provisioning, RemoteControl, Reservation, Security, SmartCharging, TariffAndCost,
    };
    &[
        ("AFRRSignal", Bidirectional),
        ("AdjustPeriodicEventStream", Diagnostics),
        ("CancelReservation", Reservation),
        ("CertificateSigned", Security),
        ("ChangeAvailability", RemoteControl),
        ("ChangeTransactionTariff", TariffAndCost),
        ("ClearCache", Authorization),
        ("ClearChargingProfile", SmartCharging),
        ("ClearDERControl", DerControl),
        ("ClearDisplayMessage", Display),
        ("ClearTariffs", TariffAndCost),
        ("ClearVariableMonitoring", Diagnostics),
        ("CostUpdated", TariffAndCost),
        ("CustomerInformation", Diagnostics),
        ("DataTransfer", DataTransfer),
        ("DeleteCertificate", Security),
        ("GetBaseReport", Provisioning),
        ("GetChargingProfiles", SmartCharging),
        ("GetCompositeSchedule", SmartCharging),
        ("GetDERControl", DerControl),
        ("GetDisplayMessages", Display),
        ("GetInstalledCertificateIds", Security),
        ("GetLocalListVersion", Authorization),
        ("GetLog", Diagnostics),
        ("GetMonitoringReport", Diagnostics),
        ("GetPeriodicEventStream", Diagnostics),
        ("GetReport", Provisioning),
        ("GetTariffs", TariffAndCost),
        ("GetTransactionStatus", RemoteControl),
        ("GetVariables", Provisioning),
        ("InstallCertificate", Security),
        ("NotifyAllowedEnergyTransfer", Bidirectional),
        ("NotifyWebPaymentStarted", TariffAndCost),
        ("PublishFirmware", Firmware),
        ("RequestBatterySwap", BatterySwap),
        ("RequestStartTransaction", RemoteControl),
        ("RequestStopTransaction", RemoteControl),
        ("ReserveNow", Reservation),
        ("Reset", Provisioning),
        ("SendLocalList", Authorization),
        ("SetChargingProfile", SmartCharging),
        ("SetDERControl", DerControl),
        ("SetDefaultTariff", TariffAndCost),
        ("SetDisplayMessage", Display),
        ("SetMonitoringBase", Diagnostics),
        ("SetMonitoringLevel", Diagnostics),
        ("SetNetworkProfile", Provisioning),
        ("SetVariableMonitoring", Diagnostics),
        ("SetVariables", Provisioning),
        ("TriggerMessage", RemoteControl),
        ("UnlockConnector", RemoteControl),
        ("UnpublishFirmware", Firmware),
        ("UpdateDynamicSchedule", SmartCharging),
        ("UpdateFirmware", Firmware),
        ("UsePriorityCharging", SmartCharging),
    ]
};

/// Whether `a` and `b` are the same text (`str` comparison is not `const`).
pub(super) const fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// The group of the 2.x action `name` in [`GROUPS`]; `Core` for a name it does not list (a
/// test keeps the list complete).
const fn group_of(name: &str) -> ActionGroup {
    let mut index = 0;
    while index < GROUPS.len() {
        if same_name(GROUPS[index].0, name) {
            return GROUPS[index].1;
        }
        index += 1;
    }
    ActionGroup::Core
}

/// An action without form fields: the payload is sent raw.
pub(super) const fn raw(
    name: &'static str,
    title: &'static str,
    summary: &'static str,
) -> ActionSpec {
    action(name, title, summary, &[])
}

const EVSE_ID: FieldSpec = with_hint(
    number("evse.id", "EVSE (optional)", false),
    "1 or higher; omit for the whole station",
);
const EVSE_CONNECTOR: FieldSpec = with_hint(
    number("evse.connectorId", "connector (optional)", false),
    "needs the EVSE",
);
const OPERATIONAL_STATUSES: &[&str] = &["Inoperative", "Operative"];
const RESET_TYPES: &[&str] = &["Immediate", "OnIdle"];
/// OCPP 2.1 added `ImmediateAndResume` to the reset types.
const RESET_TYPES_21: &[&str] = &["Immediate", "OnIdle", "ImmediateAndResume"];

const RESET_EVSE: FieldSpec = with_hint(
    number("evseId", "EVSE (optional)", false),
    "1 or higher; omit for the whole station",
);
const RESET: ActionSpec = action(
    "Reset",
    "Reset",
    "immediate reset or reset when idle, of the station or an EVSE",
    &[
        with_default(choice("type", "type", RESET_TYPES, true), "OnIdle"),
        RESET_EVSE,
    ],
);
/// The 2.1 form of `Reset`: the 2.0.1 one with the extra reset type.
pub(super) const RESET_21: ActionSpec = action(
    "Reset",
    "Reset",
    "immediate reset, reset when idle or reset and resume, of the station or an EVSE",
    &[
        with_default(choice("type", "type", RESET_TYPES_21, true), "OnIdle"),
        RESET_EVSE,
    ],
);
const UPDATE_TYPES: &[&str] = &["Differential", "Full"];

// SetNetworkProfile (B09): the fields both versions share, then the 2.0.1 form.
const OCPP_INTERFACES: &[&str] = &[
    "Wired0",
    "Wired1",
    "Wired2",
    "Wired3",
    "Wireless0",
    "Wireless1",
    "Wireless2",
    "Wireless3",
];
const OCPP_TRANSPORTS: &[&str] = &["JSON", "SOAP"];
const OCPP_VERSIONS: &[&str] = &["OCPP12", "OCPP15", "OCPP16", "OCPP20"];
pub(super) const NETWORK_SLOT: FieldSpec = with_hint(
    with_default(number("configurationSlot", "configurationSlot", true), "1"),
    "0, 1 or 2",
);
pub(super) const NETWORK_URL: FieldSpec = with_hint(
    text("connectionData.ocppCsmsUrl", "ocppCsmsUrl", true),
    "ws:// for profiles 0-1, wss:// for 2-3",
);
pub(super) const NETWORK_SECURITY_PROFILE: FieldSpec = with_hint(
    with_default(
        number("connectionData.securityProfile", "securityProfile", true),
        "0",
    ),
    "0 to 3",
);
pub(super) const NETWORK_TRANSPORT: FieldSpec = with_default(
    choice(
        "connectionData.ocppTransport",
        "ocppTransport",
        OCPP_TRANSPORTS,
        true,
    ),
    "JSON",
);
pub(super) const NETWORK_TIMEOUT: FieldSpec = with_hint(
    with_default(
        number("connectionData.messageTimeout", "messageTimeout", true),
        "30",
    ),
    "seconds",
);
const SET_NETWORK_PROFILE: ActionSpec = action(
    "SetNetworkProfile",
    "Set network profile",
    "SetNetworkProfile: store a CSMS URL and security profile in a configuration slot",
    &[
        NETWORK_SLOT,
        NETWORK_URL,
        NETWORK_SECURITY_PROFILE,
        with_default(
            choice(
                "connectionData.ocppInterface",
                "ocppInterface",
                OCPP_INTERFACES,
                true,
            ),
            "Wired0",
        ),
        NETWORK_TRANSPORT,
        NETWORK_TIMEOUT,
        with_default(
            choice(
                "connectionData.ocppVersion",
                "ocppVersion",
                OCPP_VERSIONS,
                true,
            ),
            "OCPP20",
        ),
    ],
);

pub(super) const fn pem(name: &'static str, label: &'static str) -> FieldSpec {
    with_hint(
        field(name, label, FieldType::Pem, true),
        "paste one or more PEM blocks",
    )
}

/// `InstallCertificateUseEnumType` of 2.0.1.
const INSTALL_CERTIFICATE_TYPES: &[&str] = &[
    "V2GRootCertificate",
    "MORootCertificate",
    "CSMSRootCertificate",
    "ManufacturerRootCertificate",
];
/// `CertificateSigningUseEnumType` of 2.0.1.
const SIGNING_TYPES: &[&str] = &["ChargingStationCertificate", "V2GCertificate"];
const HASH_ALGORITHMS: &[&str] = &["SHA256", "SHA384", "SHA512"];

const CERTIFICATE_SIGNED: ActionSpec = action(
    "CertificateSigned",
    "Certificate signed",
    "CertificateSigned: hand the station its signed certificate chain (PEM)",
    &[
        pem("certificateChain", "certificateChain (PEM, paste)"),
        with_hint(
            choice(
                "certificateType",
                "certificateType (optional)",
                SIGNING_TYPES,
                false,
            ),
            "the type of its SignCertificate",
        ),
    ],
);
const DELETE_CERTIFICATE: ActionSpec = action(
    "DeleteCertificate",
    "Delete certificate",
    "DeleteCertificate by hash data (Get installed certificate ids lists them)",
    &[
        with_default(
            choice(
                "certificateHashData.hashAlgorithm",
                "hashAlgorithm",
                HASH_ALGORITHMS,
                true,
            ),
            "SHA256",
        ),
        text(
            "certificateHashData.issuerNameHash",
            "issuerNameHash (hex)",
            true,
        ),
        text(
            "certificateHashData.issuerKeyHash",
            "issuerKeyHash (hex)",
            true,
        ),
        text(
            "certificateHashData.serialNumber",
            "serialNumber (hex)",
            true,
        ),
    ],
);
const GET_INSTALLED_CERTIFICATE_IDS: ActionSpec = action(
    "GetInstalledCertificateIds",
    "Get installed certificate ids",
    "GetInstalledCertificateIds: the hashes of the installed certificates, by type",
    &[with_hint(
        json("certificateType", "certificate types (optional)", false),
        r#"e.g. ["CSMSRootCertificate"]; omit for all"#,
    )],
);
const INSTALL_CERTIFICATE: ActionSpec = action(
    "InstallCertificate",
    "Install certificate",
    "InstallCertificate: install a root certificate from pasted PEM",
    &[
        with_default(
            choice(
                "certificateType",
                "certificateType",
                INSTALL_CERTIFICATE_TYPES,
                true,
            ),
            "CSMSRootCertificate",
        ),
        with_hint(
            pem("certificate", "certificate (PEM, paste)"),
            "one certificate, at most 5500 characters",
        ),
    ],
);
/// The 2.x `SetChargingProfile` template: a `Relative` default profile of 16 A on the whole
/// station, which needs no `startSchedule` and so is valid whenever it is sent (K01.FR.40/41).
pub(super) const PROFILE_TEMPLATE: &str = r#"{"id":1,"stackLevel":0,"chargingProfilePurpose":"TxDefaultProfile","chargingProfileKind":"Relative","chargingSchedule":[{"id":1,"chargingRateUnit":"A","chargingSchedulePeriod":[{"startPeriod":0,"limit":16}]}]}"#;
/// `IdTokenEnumType` of 2.0.1.
pub(super) const ID_TOKEN_TYPES: &[&str] = &[
    "Central",
    "eMAID",
    "ISO14443",
    "ISO15693",
    "KeyCode",
    "Local",
    "MacAddress",
    "NoAuthorization",
];
const PROFILE_PURPOSES: &[&str] = &[
    "ChargingStationExternalConstraints",
    "ChargingStationMaxProfile",
    "TxDefaultProfile",
    "TxProfile",
];
const RATE_UNITS: &[&str] = &["W", "A"];
const REPORT_BASES: &[&str] = &[
    "ConfigurationInventory",
    "FullInventory",
    "SummaryInventory",
];
const TRIGGERS: &[&str] = &[
    "BootNotification",
    "LogStatusNotification",
    "FirmwareStatusNotification",
    "Heartbeat",
    "MeterValues",
    "SignChargingStationCertificate",
    "SignV2GCertificate",
    "StatusNotification",
    "TransactionEvent",
    "SignCombinedCertificate",
    "PublishFirmwareStatusNotification",
];
/// The triggers other than `StatusNotification`.
const TRIGGERS_BUT_STATUS: &[&str] = &[
    "BootNotification",
    "LogStatusNotification",
    "FirmwareStatusNotification",
    "Heartbeat",
    "MeterValues",
    "SignChargingStationCertificate",
    "SignV2GCertificate",
    "TransactionEvent",
    "SignCombinedCertificate",
    "PublishFirmwareStatusNotification",
];

/// A `TriggerMessage` field that applies while `requestedMessage` is `values`.
const fn trigger_field(spec: FieldSpec, values: &'static [&'static str]) -> FieldSpec {
    FieldSpec {
        when: Some(Condition {
            field: "requestedMessage",
            values,
        }),
        ..spec
    }
}

/// A `TriggerMessage` field for `StatusNotification` only.
const fn for_status(spec: FieldSpec) -> FieldSpec {
    trigger_field(spec, &["StatusNotification"])
}

/// A `TriggerMessage` field for every message but `StatusNotification`.
const fn for_others(spec: FieldSpec) -> FieldSpec {
    trigger_field(spec, TRIGGERS_BUT_STATUS)
}

/// The actions a charge station sends (and so the ones response rules and faults can
/// target), sorted.
pub const STATION_ACTIONS: &[&str] = &[
    "Authorize",
    "BootNotification",
    "ClearedChargingLimit",
    "DataTransfer",
    "FirmwareStatusNotification",
    "Get15118EVCertificate",
    "GetCertificateStatus",
    "Heartbeat",
    "LogStatusNotification",
    "MeterValues",
    "NotifyChargingLimit",
    "NotifyCustomerInformation",
    "NotifyDisplayMessages",
    "NotifyEVChargingNeeds",
    "NotifyEVChargingSchedule",
    "NotifyEvent",
    "NotifyMonitoringReport",
    "NotifyReport",
    "PublishFirmwareStatusNotification",
    "ReportChargingProfiles",
    "ReservationStatusUpdate",
    "SecurityEventNotification",
    "SignCertificate",
    "StatusNotification",
    "TransactionEvent",
];

/// The OCPP 2.0.1 table.
pub const ACTIONS: ProtocolActions = ProtocolActions {
    protocol: "ocpp2.0.1",
    csms_actions: CSMS_ACTIONS,
    station_actions: STATION_ACTIONS,
};

pub(super) const CSMS_ACTIONS: &[ActionSpec] = &[
    action(
        "CancelReservation",
        "Cancel reservation",
        "CancelReservation by reservation id",
        &[number("reservationId", "reservationId", true)],
    ),
    CERTIFICATE_SIGNED,
    action(
        "ChangeAvailability",
        "Change availability",
        "ChangeAvailability of the station, an EVSE or a connector",
        &[
            with_default(
                choice(
                    "operationalStatus",
                    "operationalStatus",
                    OPERATIONAL_STATUSES,
                    true,
                ),
                "Operative",
            ),
            EVSE_ID,
            EVSE_CONNECTOR,
        ],
    ),
    action(
        "ClearCache",
        "Clear cache",
        "ClearCache of the authorization cache (no input)",
        &[],
    ),
    action(
        "ClearChargingProfile",
        "Clear charging profile",
        "ClearChargingProfile by id or by criteria (all together without input)",
        &[
            number("chargingProfileId", "chargingProfileId (optional)", false),
            with_hint(
                number(
                    "chargingProfileCriteria.evseId",
                    "criteria: EVSE (optional)",
                    false,
                ),
                "0 for the profiles of the station itself",
            ),
            with_hint(
                choice(
                    "chargingProfileCriteria.chargingProfilePurpose",
                    "criteria: purpose (optional)",
                    PROFILE_PURPOSES,
                    false,
                ),
                "external profiles are never cleared",
            ),
            number(
                "chargingProfileCriteria.stackLevel",
                "criteria: stack level (optional)",
                false,
            ),
        ],
    ),
    raw(
        "ClearDisplayMessage",
        "Clear display message",
        "ClearDisplayMessage (raw payload)",
    ),
    raw(
        "ClearVariableMonitoring",
        "Clear variable monitoring",
        "ClearVariableMonitoring (raw payload)",
    ),
    action(
        "CostUpdated",
        "Cost updated",
        "CostUpdated with the running cost of a transaction",
        &[
            with_default(
                with_hint(json("totalCost", "totalCost", true), "a number, e.g. 12.34"),
                "0",
            ),
            text("transactionId", "transactionId", true),
        ],
    ),
    raw(
        "CustomerInformation",
        "Customer information",
        "CustomerInformation request or clear (raw payload)",
    ),
    action(
        "DataTransfer",
        "Data transfer",
        "DataTransfer with a vendor id, an optional message id and optional data",
        &[
            with_hint(text("vendorId", "vendorId", true), "at most 255 characters"),
            with_hint(
                text("messageId", "messageId (optional)", false),
                "at most 50 characters",
            ),
            with_hint(json("data", "data (optional)", false), "any JSON value"),
        ],
    ),
    DELETE_CERTIFICATE,
    action(
        "GetBaseReport",
        "Get base report",
        "GetBaseReport; the station answers with NotifyReport messages",
        &[
            number("requestId", "requestId", true),
            with_default(
                choice("reportBase", "reportBase", REPORT_BASES, true),
                "FullInventory",
            ),
        ],
    ),
    action(
        "GetChargingProfiles",
        "Get charging profiles",
        "GetChargingProfiles: the station reports the installed profiles that match",
        &[
            with_default(number("requestId", "requestId", true), "1"),
            with_hint(
                number("evseId", "EVSE (optional)", false),
                "0 = the station itself; omit for all",
            ),
            with_hint(
                choice(
                    "chargingProfile.chargingProfilePurpose",
                    "purpose (optional)",
                    PROFILE_PURPOSES,
                    false,
                ),
                "set at least one filter",
            ),
            number(
                "chargingProfile.stackLevel",
                "stack level (optional)",
                false,
            ),
            with_hint(
                json(
                    "chargingProfile.chargingProfileId",
                    "profile ids (optional)",
                    false,
                ),
                "JSON array of ids, e.g. [1,2]",
            ),
            with_hint(
                json(
                    "chargingProfile.chargingLimitSource",
                    "limit sources (optional)",
                    false,
                ),
                "JSON array of EMS, Other, SO, CSO",
            ),
        ],
    ),
    action(
        "GetCompositeSchedule",
        "Get composite schedule",
        "GetCompositeSchedule: the limit that results from all profiles of an EVSE",
        &[
            with_default(number("duration", "duration (s)", true), "3600"),
            with_default(
                with_hint(
                    number("evseId", "EVSE (0 = station)", true),
                    "0 for the station as a whole",
                ),
                "0",
            ),
            choice(
                "chargingRateUnit",
                "chargingRateUnit (optional)",
                RATE_UNITS,
                false,
            ),
        ],
    ),
    raw(
        "GetDisplayMessages",
        "Get display messages",
        "GetDisplayMessages (raw payload)",
    ),
    GET_INSTALLED_CERTIFICATE_IDS,
    action(
        "GetLocalListVersion",
        "Get local list version",
        "GetLocalListVersion: the version of the local authorization list",
        &[],
    ),
    raw("GetLog", "Get log", "GetLog (raw payload)"),
    raw(
        "GetMonitoringReport",
        "Get monitoring report",
        "GetMonitoringReport (raw payload)",
    ),
    action(
        "GetReport",
        "Get report",
        "GetReport: a report limited by component criteria and component variables",
        &[
            with_default(number("requestId", "requestId", true), "1"),
            with_hint(
                json("componentCriteria", "componentCriteria (optional)", false),
                "array of Active, Available, Enabled, Problem",
            ),
            with_hint(
                json("componentVariable", "componentVariable (optional)", false),
                "array of {component, variable}",
            ),
        ],
    ),
    action(
        "GetTransactionStatus",
        "Get transaction status",
        "GetTransactionStatus of one transaction, or of the station when no id is given",
        &[with_hint(
            text("transactionId", "transactionId (optional)", false),
            "at most 36 characters",
        )],
    ),
    action(
        "GetVariables",
        "Get variables",
        "GetVariables for a list of component and variable pairs",
        &[with_default(
            with_hint(
                json("getVariableData", "getVariableData", true),
                "array of {component, variable}",
            ),
            r#"[{"component":{"name":"OCPPCommCtrlr"},"variable":{"name":"HeartbeatInterval"}}]"#,
        )],
    ),
    INSTALL_CERTIFICATE,
    raw(
        "PublishFirmware",
        "Publish firmware",
        "PublishFirmware (raw payload)",
    ),
    action(
        "RequestStartTransaction",
        "Request start transaction",
        "RequestStartTransaction with an id token, optionally on an EVSE",
        &[
            with_hint(
                text("idToken.idToken", "idToken", true),
                "at most 36 characters",
            ),
            with_default(
                choice("idToken.type", "idToken type", ID_TOKEN_TYPES, true),
                "ISO14443",
            ),
            with_default(number("remoteStartId", "remoteStartId", true), "1"),
            with_hint(number("evseId", "EVSE (optional)", false), "1 or higher"),
        ],
    ),
    action(
        "RequestStopTransaction",
        "Request stop transaction",
        "RequestStopTransaction for one of the active transactions",
        &[with_hint(
            choice("transactionId", "transaction", &[], true),
            "the active transactions of the station",
        )],
    ),
    action(
        "ReserveNow",
        "Reserve now",
        "ReserveNow: hold an EVSE, or any EVSE, for an id token until a time",
        &[
            with_default(number("id", "reservation id", true), "1"),
            with_hint(
                text("expiryDateTime", "expiryDateTime", true),
                "RFC 3339 UTC, e.g. 2030-01-01T00:00:00Z",
            ),
            with_hint(
                text("idToken.idToken", "idToken", true),
                "at most 36 characters",
            ),
            with_default(
                choice("idToken.type", "idToken type", ID_TOKEN_TYPES, true),
                "ISO14443",
            ),
            with_hint(number("evseId", "EVSE (optional)", false), "1 or higher"),
        ],
    ),
    RESET,
    action(
        "SendLocalList",
        "Send local list",
        "SendLocalList: full or differential local authorization list",
        &[
            number("versionNumber", "versionNumber", true),
            with_default(
                choice("updateType", "updateType", UPDATE_TYPES, true),
                "Full",
            ),
            with_hint(
                json(
                    "localAuthorizationList",
                    "localAuthorizationList (optional)",
                    false,
                ),
                "array of {idToken, idTokenInfo}",
            ),
        ],
    ),
    action(
        "SetChargingProfile",
        "Set charging profile",
        "SetChargingProfile from JSON, checked against the schema",
        &[
            with_default(number("evseId", "EVSE (0 = station)", true), "0"),
            with_default(
                with_hint(
                    json("chargingProfile", "chargingProfile (JSON)", true),
                    "JSON object; a Relative profile starts with the transaction, an Absolute one needs startSchedule",
                ),
                PROFILE_TEMPLATE,
            ),
        ],
    ),
    raw(
        "SetDisplayMessage",
        "Set display message",
        "SetDisplayMessage (raw payload)",
    ),
    raw(
        "SetMonitoringBase",
        "Set monitoring base",
        "SetMonitoringBase (raw payload)",
    ),
    raw(
        "SetMonitoringLevel",
        "Set monitoring level",
        "SetMonitoringLevel (raw payload)",
    ),
    SET_NETWORK_PROFILE,
    raw(
        "SetVariableMonitoring",
        "Set variable monitoring",
        "SetVariableMonitoring (raw payload)",
    ),
    action(
        "SetVariables",
        "Set variables",
        "SetVariables for a list of component, variable and value triples",
        &[with_default(
            with_hint(
                json("setVariableData", "setVariableData", true),
                "array of {component, variable, attributeValue}",
            ),
            r#"[{"component":{"name":"OCPPCommCtrlr"},"variable":{"name":"HeartbeatInterval"},"attributeValue":"60"}]"#,
        )],
    ),
    action(
        "TriggerMessage",
        "Trigger message",
        "TriggerMessage: ask the station to send one message, optionally for an EVSE",
        &[
            with_default(
                choice("requestedMessage", "requestedMessage", TRIGGERS, true),
                "StatusNotification",
            ),
            // StatusNotification needs both (F06.FR.12): required and prefilled, so the
            // default trigger is one the station accepts.
            for_status(with_default(
                with_hint(
                    number("evse.id", "EVSE", true),
                    "StatusNotification needs the EVSE and connector",
                ),
                "1",
            )),
            for_status(with_default(
                with_hint(number("evse.connectorId", "connector", true), "1 or higher"),
                "1",
            )),
            // Any other message covers the whole station unless an EVSE is given.
            for_others(with_hint(
                number("evse.id", "EVSE (optional)", false),
                "omit for the whole station",
            )),
            for_others(EVSE_CONNECTOR),
        ],
    ),
    action(
        "UnlockConnector",
        "Unlock connector",
        "UnlockConnector of one connector of an EVSE",
        &[
            with_hint(number("evseId", "EVSE", true), "1 or higher"),
            with_hint(number("connectorId", "connector", true), "1 or higher"),
        ],
    ),
    raw(
        "UnpublishFirmware",
        "Unpublish firmware",
        "UnpublishFirmware (raw payload)",
    ),
    raw(
        "UpdateFirmware",
        "Update firmware",
        "UpdateFirmware (raw payload)",
    ),
];

#[cfg(test)]
pub(in crate::registry) mod tests {
    use std::collections::BTreeSet;

    use kirby_ocpp_core::ocpp::v2::registry as core;
    use kirby_ocpp_core::ocpp::{PayloadKind, Protocol, SchemaRegistry};
    use serde_json::Value;

    use super::*;
    use crate::registry;

    fn csms_names() -> Vec<&'static str> {
        CSMS_ACTIONS.iter().map(|spec| spec.name).collect()
    }

    fn is_sorted_and_unique(names: &[&str]) -> bool {
        names.windows(2).all(|pair| pair[0] < pair[1])
    }

    #[test]
    fn csms_actions_are_the_ones_a_csms_may_send() {
        let expected: BTreeSet<&str> = core::iter()
            .filter(|entry| entry.direction.csms_may_send())
            .map(|entry| entry.name)
            .collect();
        let names = csms_names();
        assert_eq!(names.len(), 40);
        assert_eq!(names.iter().copied().collect::<BTreeSet<_>>(), expected);
        assert!(is_sorted_and_unique(&names));
        for spec in CSMS_ACTIONS {
            assert_ne!(spec.group, ActionGroup::Core, "{}: no group", spec.name);
        }
        let grouped: Vec<&str> = GROUPS.iter().map(|(name, _)| *name).collect();
        assert!(is_sorted_and_unique(&grouped));
    }

    #[test]
    fn actions_are_grouped_by_functional_block() {
        let group = |name| registry::csms_action("ocpp2.0.1", name).map(|spec| spec.group);
        assert_eq!(group("Reset"), Some(ActionGroup::Provisioning));
        assert_eq!(
            group("SetChargingProfile"),
            Some(ActionGroup::SmartCharging)
        );
        assert_eq!(group("InstallCertificate"), Some(ActionGroup::Security));
        assert_eq!(
            group("RequestStartTransaction"),
            Some(ActionGroup::RemoteControl)
        );
        assert_eq!(group("ReserveNow"), Some(ActionGroup::Reservation));
        assert_eq!(ActionGroup::TariffAndCost.as_str(), "tariff_and_cost");
        assert_eq!(ActionGroup::TariffAndCost.title(), "Tariffs and cost");
    }

    /// The 2.x `SetChargingProfile` template is a `Relative` profile: no start time to go
    /// stale, valid on every 2.x station.
    #[test]
    fn the_profile_template_is_relative_and_valid() {
        let spec = registry::csms_action("ocpp2.0.1", "SetChargingProfile").expect("registered");
        let profile: Value = spec
            .field("chargingProfile")
            .and_then(FieldSpec::default_value)
            .expect("a template");
        assert_eq!(profile["chargingProfileKind"], "Relative");
        assert!(
            profile["chargingSchedule"][0]
                .get("startSchedule")
                .is_none()
        );
        for protocol in [Protocol::V201, Protocol::V21] {
            let request = serde_json::json!({"evseId": 0, "chargingProfile": profile});
            SchemaRegistry::for_protocol(protocol)
                .expect("schemas")
                .validate_request("SetChargingProfile", &request)
                .unwrap_or_else(|e| panic!("{protocol:?}: {e}"));
        }
    }

    #[test]
    fn defaults_take_the_json_type_of_their_field() {
        let spec = registry::csms_action("ocpp2.0.1", "GetCompositeSchedule").expect("registered");
        assert_eq!(
            spec.field("duration").and_then(FieldSpec::default_value),
            Some(Value::from(3600))
        );
        let spec = registry::csms_action("ocpp2.0.1", "Reset").expect("registered");
        assert_eq!(
            spec.field("type").and_then(FieldSpec::default_value),
            Some(Value::from("OnIdle"))
        );
        assert_eq!(
            spec.field("evseId").and_then(FieldSpec::default_value),
            None
        );
        // Every default of every table parses as its type.
        for protocol in registry::protocols() {
            let table = registry::protocol_actions(protocol).expect("table");
            for spec in table.csms_actions {
                for field in spec.fields {
                    let Some(value) = field.default_value() else {
                        continue;
                    };
                    let context = format!("{protocol} {}.{}", spec.name, field.name);
                    match field.ty {
                        FieldType::Integer => assert!(value.is_i64(), "{context}"),
                        FieldType::Boolean => assert!(value.is_boolean(), "{context}"),
                        FieldType::Json => assert!(
                            field
                                .default
                                .is_some_and(|text| serde_json::from_str::<Value>(text).is_ok()),
                            "{context}: not JSON"
                        ),
                        _ => assert!(value.is_string(), "{context}"),
                    }
                }
            }
        }
    }

    #[test]
    fn station_actions_are_the_ones_a_station_may_send() {
        let expected: BTreeSet<&str> = core::iter()
            .filter(|entry| entry.direction.station_may_send())
            .map(|entry| entry.name)
            .collect();
        assert_eq!(STATION_ACTIONS.len(), 25);
        assert_eq!(
            STATION_ACTIONS.iter().copied().collect::<BTreeSet<_>>(),
            expected
        );
        assert!(is_sorted_and_unique(STATION_ACTIONS));
    }

    /// The actions that have a form although the payload layer has no type for them.
    const UNTYPED_FORMS: [&str; 5] = [
        "CertificateSigned",
        "DeleteCertificate",
        "GetInstalledCertificateIds",
        "InstallCertificate",
        "SetNetworkProfile",
    ];

    #[test]
    fn typed_actions_have_fields_and_raw_ones_have_none() {
        for spec in CSMS_ACTIONS {
            let typed = core::is_typed(spec.name);
            if UNTYPED_FORMS.contains(&spec.name) {
                assert!(!spec.fields.is_empty(), "{}: form", spec.name);
                assert!(!spec.summary.contains("raw payload"), "{}", spec.name);
            } else if !typed {
                assert!(
                    spec.fields.is_empty(),
                    "{}: raw action with fields",
                    spec.name
                );
                assert!(
                    spec.summary.contains("raw payload"),
                    "{}: summary names the raw payload",
                    spec.name
                );
            }
        }
        let typed = CSMS_ACTIONS
            .iter()
            .filter(|spec| core::is_typed(spec.name))
            .count();
        assert_eq!(typed, 22);
    }

    fn request_schema(protocol: Protocol, action: &str) -> Value {
        let registry = SchemaRegistry::for_protocol(protocol).expect("schemas");
        let source = registry
            .schema_source(action, PayloadKind::Request)
            .expect("request schema");
        serde_json::from_str(source).expect("schema is JSON")
    }

    /// The schema node of the property `name` of `object`, with a `$ref` resolved.
    fn property<'a>(root: &'a Value, object: &'a Value, name: &str) -> Option<&'a Value> {
        let node = object.get("properties")?.get(name)?;
        Some(resolve(root, node))
    }

    fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
        match node.get("$ref").and_then(Value::as_str) {
            Some(reference) => reference
                .strip_prefix("#/definitions/")
                .and_then(|key| root.get("definitions")?.get(key))
                .expect("local definition"),
            None => node,
        }
    }

    fn is_required(object: &Value, name: &str) -> bool {
        object
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|item| item == name))
    }

    #[test]
    fn typed_actions_match_the_request_schema() {
        let forms: Vec<ActionSpec> = CSMS_ACTIONS
            .iter()
            .copied()
            .filter(|spec| core::is_typed(spec.name) || UNTYPED_FORMS.contains(&spec.name))
            .collect();
        assert_eq!(forms.len(), 27);
        assert_forms_match_schemas(Protocol::V201, &forms);
    }

    /// Every form field of `specs` exists in the request schema of `protocol` with the same
    /// type, choices and required flag, and the form covers the required keys.
    pub(in crate::registry) fn assert_forms_match_schemas(
        protocol: Protocol,
        specs: &[ActionSpec],
    ) {
        for spec in specs {
            let root = request_schema(protocol, spec.name);
            let mut covered = BTreeSet::new();
            for field in spec.fields {
                let (top, nested) = match field.name.split_once('.') {
                    Some((top, nested)) => (top, Some(nested)),
                    None => (field.name, None),
                };
                let context = format!("{}.{}", spec.name, field.name);
                let parent = property(&root, &root, top)
                    .unwrap_or_else(|| panic!("{context}: not in the schema"));
                covered.insert(top);
                let (node, required) = match nested {
                    None => (parent, is_required(&root, top)),
                    Some(key) => {
                        let node = property(&root, parent, key)
                            .unwrap_or_else(|| panic!("{context}: not in the schema"));
                        let required = is_required(&root, top) && is_required(parent, key);
                        (node, required)
                    }
                };
                if field.when.is_some() {
                    // A conditional field may be required while it applies (the station
                    // needs it), never optional when the schema requires it.
                    assert!(field.required || !required, "{context}: required flag");
                } else {
                    assert_eq!(field.required, required, "{context}: required flag");
                }
                let schema_choices: Option<Vec<&str>> = node
                    .get("enum")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().filter_map(Value::as_str).collect());
                match field.ty {
                    // The 2.1 table reuses these forms. 2.1 added values to some enums (the
                    // reset type) and made others open strings (the id token type): every
                    // choice stays valid, but the list is no longer complete.
                    FieldType::Choice
                        if !field.choices.is_empty() && protocol != Protocol::V201 =>
                    {
                        if let Some(allowed) = &schema_choices {
                            assert!(
                                field.choices.iter().all(|choice| allowed.contains(choice)),
                                "{context}: choices {:?} not in {allowed:?}",
                                field.choices
                            );
                        }
                    }
                    FieldType::Choice if !field.choices.is_empty() => {
                        assert_eq!(
                            schema_choices.as_deref(),
                            Some(field.choices),
                            "{context}: choices"
                        );
                    }
                    FieldType::Choice => {}
                    _ => assert_eq!(schema_choices, None, "{context}: enum not a choice"),
                }
                if let Some(default) = field.default.filter(|_| !field.choices.is_empty()) {
                    assert!(field.choices.contains(&default), "{context}: default");
                }
                let kind = node.get("type").and_then(Value::as_str);
                match field.ty {
                    FieldType::Integer => assert_eq!(kind, Some("integer"), "{context}: type"),
                    FieldType::Boolean => assert_eq!(kind, Some("boolean"), "{context}: type"),
                    FieldType::Text | FieldType::Choice => {
                        assert_eq!(kind, Some("string"), "{context}: type");
                    }
                    _ => {}
                }
            }
            let required_top: BTreeSet<&str> = root
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            assert!(
                required_top.is_subset(&covered),
                "{}: schema requires {:?}, form covers {:?}",
                spec.name,
                required_top,
                covered
            );
        }
    }

    #[test]
    fn protocols_list_every_table_in_order() {
        assert_eq!(
            registry::protocols().collect::<Vec<_>>(),
            ["ocpp1.6", "ocpp2.0.1", "ocpp2.1"]
        );
        assert_eq!(
            registry::protocol_actions("ocpp2.0.1").map(|table| table.csms_actions.len()),
            Some(40)
        );
        assert!(registry::csms_action("ocpp2.0.1", "RequestStartTransaction").is_some());
        assert!(registry::csms_action("ocpp2.0.1", "RemoteStartTransaction").is_none());
    }

    #[test]
    fn station_action_lookup_is_per_protocol() {
        assert!(registry::is_station_action("ocpp2.0.1", "TransactionEvent"));
        assert!(!registry::is_station_action(
            "ocpp2.0.1",
            "StartTransaction"
        ));
        assert!(!registry::is_station_action("ocpp1.6", "TransactionEvent"));
    }
}
