//! The steps the runner offers, per protocol: name, fields, types, defaults and hints. The
//! table follows `docs/scenarios.md` (the 1.6 actions and the OCPP 2.x steps). It leaves out the
//! steps that require a scenario (`expect_call`, `expect_reply`, `manual_action`,
//! `repeat`, `set_time`, `check_subprotocol`). The API returns `unsupported_step` for these steps.

/// The protocol of a station, as far as the steps differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    V16,
    V201,
    V21,
}

impl Proto {
    /// The protocol of a station object's `protocol` (`ocpp1.6`, `ocpp2.0.1`, `ocpp2.1`);
    /// anything else reads as 1.6, the grammar of a file without `ocpp_version`.
    pub fn parse(protocol: &str) -> Proto {
        match protocol {
            "ocpp2.0.1" => Proto::V201,
            "ocpp2.1" => Proto::V21,
            _ => Proto::V16,
        }
    }

    /// OCPP 2.x names things by EVSE and by `id_token`.
    pub fn is_v2(self) -> bool {
        self != Proto::V16
    }

    /// `1.6`, `2.0.1`, `2.1`.
    pub fn label(self) -> &'static str {
        match self {
            Proto::V16 => "1.6",
            Proto::V201 => "2.0.1",
            Proto::V21 => "2.1",
        }
    }

    /// The word for a unit of charging: a connector (1.6) or an EVSE (2.x).
    pub fn unit_word(self) -> &'static str {
        if self.is_v2() { "EVSE" } else { "connector" }
    }

    /// The step key that names the unit.
    pub fn unit_key(self) -> &'static str {
        if self.is_v2() { "evse" } else { "connector" }
    }

    pub fn token_types(self) -> &'static [&'static str] {
        match self {
            Proto::V16 => &[],
            Proto::V201 => TOKEN_TYPES,
            Proto::V21 => TOKEN_TYPES_V21,
        }
    }
}

/// How a field is typed and checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Free text.
    Text,
    /// A whole number of at least `min`.
    Integer { min: u64 },
    /// Energy and cost limits may include a fraction.
    Decimal { positive: bool },
    /// A signed duration in whole seconds. A QR code requires a positive limit.
    Seconds { positive: bool },
    /// One of the listed values.
    Choice(&'static [&'static str]),
    /// A JSON value; text that is not JSON and does not start like an object, an array or a
    /// string is taken as plain text.
    Value,
    /// A JSON object.
    Object,
    /// `true` or `false`.
    Bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub required: bool,
    /// What the field starts with (empty: nothing).
    pub default: &'static str,
    pub hint: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub summary: &'static str,
    pub fields: &'static [Field],
}

const fn text(
    name: &'static str,
    label: &'static str,
    required: bool,
    hint: &'static str,
) -> Field {
    Field {
        name,
        label,
        kind: Kind::Text,
        required,
        default: "",
        hint,
    }
}

const fn number(
    name: &'static str,
    label: &'static str,
    min: u64,
    default: &'static str,
    required: bool,
    hint: &'static str,
) -> Field {
    Field {
        name,
        label,
        kind: Kind::Integer { min },
        required,
        default,
        hint,
    }
}

const fn choice(
    name: &'static str,
    label: &'static str,
    values: &'static [&'static str],
    default: &'static str,
    required: bool,
) -> Field {
    Field {
        name,
        label,
        kind: Kind::Choice(values),
        required,
        default,
        hint: "",
    }
}

const fn step(
    name: &'static str,
    title: &'static str,
    group: &'static str,
    summary: &'static str,
    fields: &'static [Field],
) -> Step {
    Step {
        name,
        title,
        group,
        summary,
        fields,
    }
}

// ---- value sets -------------------------------------------------------------------------------

pub const CONNECTOR_STATUSES: &[&str] = &[
    "Available",
    "Preparing",
    "Charging",
    "SuspendedEVSE",
    "SuspendedEV",
    "Finishing",
    "Reserved",
    "Unavailable",
    "Faulted",
];

pub const ERROR_CODES: &[&str] = &[
    "ConnectorLockFailure",
    "EVCommunicationError",
    "GroundFailure",
    "HighTemperature",
    "InternalError",
    "LocalListConflict",
    "NoError",
    "OtherError",
    "OverCurrentFailure",
    "PowerMeterFailure",
    "PowerSwitchFailure",
    "ReaderFailure",
    "ResetFailure",
    "UnderVoltage",
    "OverVoltage",
    "WeakSignal",
];

pub const REASONS_V16: &[&str] = &[
    "EmergencyStop",
    "EVDisconnected",
    "HardReset",
    "Local",
    "Other",
    "PowerLoss",
    "Reboot",
    "Remote",
    "SoftReset",
    "UnlockCommand",
    "DeAuthorized",
];

pub const REASONS_V201: &[&str] = &[
    "DeAuthorized",
    "EmergencyStop",
    "EnergyLimitReached",
    "EVDisconnected",
    "GroundFault",
    "ImmediateReset",
    "Local",
    "LocalOutOfCredit",
    "MasterPass",
    "Other",
    "OvercurrentFault",
    "PowerLoss",
    "PowerQuality",
    "Reboot",
    "Remote",
    "SOCLimitReached",
    "StoppedByEV",
    "TimeLimitReached",
    "Timeout",
];

pub const REASONS_V21: &[&str] = &[
    "DeAuthorized",
    "EmergencyStop",
    "EnergyLimitReached",
    "EVDisconnected",
    "GroundFault",
    "ImmediateReset",
    "Local",
    "LocalOutOfCredit",
    "MasterPass",
    "Other",
    "OvercurrentFault",
    "PowerLoss",
    "PowerQuality",
    "Reboot",
    "Remote",
    "ReqEnergyTransferRejected",
    "SOCLimitReached",
    "StoppedByEV",
    "TimeLimitReached",
    "Timeout",
];

pub const TOKEN_TYPES: &[&str] = &[
    "Central",
    "eMAID",
    "ISO14443",
    "ISO15693",
    "KeyCode",
    "Local",
    "MacAddress",
    "NoAuthorization",
];

/// The token types of OCPP 2.1 (`IdTokenEnumStringType`, as `IdTokenType::V21_NAMES` of the
/// core and the `/v1/steps` catalog of a 2.1 station).
pub const TOKEN_TYPES_V21: &[&str] = &[
    "Central",
    "DirectPayment",
    "eMAID",
    "EVCCID",
    "ISO14443",
    "ISO15693",
    "KeyCode",
    "Local",
    "MacAddress",
    "NEVI",
    "NoAuthorization",
    "VIN",
];

pub const CHARGING_STATES: &[&str] = &[
    "Charging",
    "EVConnected",
    "SuspendedEV",
    "SuspendedEVSE",
    "Idle",
];

/// The token type a form starts with.
pub const DEFAULT_TOKEN_TYPE: &str = "ISO14443";

// ---- fields -----------------------------------------------------------------------------------

const CONNECTOR: Field = number("connector", "Connector", 1, "1", true, "");
const EVSE: Field = number("evse", "EVSE", 1, "1", true, "");
const ID_TAG: Field = text("id_tag", "Token (idTag)", true, "");
const ID_TOKEN: Field = text("id_token", "Token (idToken)", true, "");
const TOKEN_TYPE: Field = choice("type", "Token type", TOKEN_TYPES, DEFAULT_TOKEN_TYPE, true);
const TOKEN_TYPE_V21: Field = choice(
    "type",
    "Token type",
    TOKEN_TYPES_V21,
    DEFAULT_TOKEN_TYPE,
    true,
);
const WH_DELTA: Field = number(
    "wh_delta",
    "Energy to add (Wh)",
    0,
    "1000",
    false,
    "Advances the meter by this much and sends a sample",
);
const SEND_RAW: [Field; 3] = [
    text(
        "call",
        "Call",
        true,
        "The action to send, for example Heartbeat",
    ),
    Field {
        name: "payload",
        label: "Payload",
        kind: Kind::Object,
        required: false,
        default: "{}",
        hint: "A JSON object; empty sends {}",
    },
    Field {
        name: "validate",
        label: "Check the payload against the schema",
        kind: Kind::Bool,
        required: false,
        default: "true",
        hint: "Switch off to send a malformed request on purpose",
    },
];
const SLEEP: [Field; 1] = [number(
    "ms",
    "Wait (ms)",
    0,
    "1000",
    true,
    "At most 86400000",
)];
const WAIT_FOR: [Field; 2] = [
    Field {
        name: "condition",
        label: "Condition",
        kind: Kind::Object,
        required: true,
        default: "{\"kind\": \"connected\"}",
        hint: "For example {\"kind\": \"tx_active\", \"connector\": 1}; kinds are listed in the scenario reference",
    },
    number(
        "timeout_ms",
        "Give up after (ms)",
        1,
        "5000",
        false,
        "Default 5000",
    ),
];
const REPLY: [Field; 5] = [
    text(
        "call",
        "Command to answer",
        true,
        "A command the CSMS sends, for example Reset",
    ),
    Field {
        name: "result",
        label: "Answer (CALLRESULT payload)",
        kind: Kind::Object,
        required: false,
        default: "",
        hint: "Fill in this or the error, not both",
    },
    Field {
        name: "error",
        label: "Error (CALLERROR)",
        kind: Kind::Object,
        required: false,
        default: "",
        hint: "For example {\"code\": \"NotSupported\", \"description\": \"no lock\"}",
    },
    number("times", "Answer this many commands", 1, "1", false, ""),
    number("delay_ms", "Hold each answer back (ms)", 0, "0", false, ""),
];

// ---- steps shared by every protocol -----------------------------------------------------------

const CONNECTION: &str = "Connection";
const UNITS: &str = "Charging";
const MESSAGES: &str = "Messages";
const WAITING: &str = "Waiting";
const SCRIPTED: &str = "Scripted answers";

const SHARED_HEAD: [Step; 5] = [
    step(
        "connect",
        "Connect",
        CONNECTION,
        "Open the WebSocket to the CSMS",
        &[],
    ),
    step(
        "disconnect",
        "Disconnect",
        CONNECTION,
        "Close the WebSocket",
        &[],
    ),
    step(
        "reconnect",
        "Reconnect",
        CONNECTION,
        "Close the WebSocket and open it again",
        &[],
    ),
    step("boot", "Boot", CONNECTION, "Send BootNotification", &[]),
    step("heartbeat", "Heartbeat", CONNECTION, "Send Heartbeat", &[]),
];

const SEND_RAW_STEP: Step = step(
    "send_raw",
    "Send any call",
    MESSAGES,
    "Send any CALL with a payload as written",
    &SEND_RAW,
);
const SLEEP_STEP: Step = step("sleep", "Wait", WAITING, "Wait a fixed time", &SLEEP);
const WAIT_FOR_STEP: Step = step(
    "wait_for",
    "Wait for a condition",
    WAITING,
    "Wait until the station state satisfies a condition",
    &WAIT_FOR,
);
const REPLY_STEP: Step = step(
    "reply",
    "Script an answer",
    SCRIPTED,
    "Answer the next CSMS command with a CALLRESULT or CALLERROR of your own",
    &REPLY,
);

// ---- OCPP 1.6 ---------------------------------------------------------------------------------

const V16_CONNECTOR: [Field; 1] = [CONNECTOR];
const V16_AUTHORIZE: [Field; 1] = [ID_TAG];
const V16_START: [Field; 2] = [CONNECTOR, ID_TAG];
const V16_STOP: [Field; 3] = [
    CONNECTOR,
    choice("reason", "Reason", REASONS_V16, "Local", false),
    text(
        "id_tag",
        "Token (idTag)",
        false,
        "Leave empty to stop with the starting token",
    ),
];
const V16_METER: [Field; 2] = [CONNECTOR, WH_DELTA];
const V16_STATUS: [Field; 2] = [
    CONNECTOR,
    choice("status", "Status", CONNECTOR_STATUSES, "Available", true),
];
const V16_FAULT: [Field; 3] = [
    CONNECTOR,
    choice("error_code", "Error code", ERROR_CODES, "OtherError", true),
    text("info", "Info", false, ""),
];
const V16_DATA_TRANSFER: [Field; 3] = [
    text("vendor_id", "Vendor id", true, ""),
    text("message_id", "Message id", false, ""),
    text("data", "Data", false, "Text"),
];
const V16_SECURITY_EVENT: [Field; 2] = [
    text(
        "event_type",
        "Event type",
        true,
        "One of the 21 names of the security whitepaper, for example FirmwareUpdated",
    ),
    text("tech_info", "Technical info", false, ""),
];
const V16_RULE: [Field; 1] = [text(
    "rule",
    "Rule",
    true,
    "ACTION=BEHAVIOR[*COUNT], for example Reset=reject*2",
)];
const V16_CLEAR_RULES: [Field; 1] = [text(
    "call",
    "Command",
    false,
    "Leave empty to remove every rule",
)];

const V16_STEPS: [Step; 23] = [
    SHARED_HEAD[0],
    SHARED_HEAD[1],
    SHARED_HEAD[2],
    SHARED_HEAD[3],
    SHARED_HEAD[4],
    step("plug", "Plug in", UNITS, "The EV plugs in", &V16_CONNECTOR),
    step(
        "unplug",
        "Unplug",
        UNITS,
        "The EV plugs out",
        &V16_CONNECTOR,
    ),
    step(
        "authorize",
        "Authorize",
        UNITS,
        "Send Authorize; the token must be accepted",
        &V16_AUTHORIZE,
    ),
    step(
        "start_tx",
        "Start transaction",
        UNITS,
        "Send StartTransaction; the token must be accepted",
        &V16_START,
    ),
    step(
        "stop_tx",
        "Stop transaction",
        UNITS,
        "Send StopTransaction",
        &V16_STOP,
    ),
    step(
        "meter",
        "Meter sample",
        UNITS,
        "Advance the meter and send MeterValues",
        &V16_METER,
    ),
    step(
        "status",
        "Set status",
        UNITS,
        "Set the connector status",
        &V16_STATUS,
    ),
    step(
        "fault",
        "Inject fault",
        UNITS,
        "The connector goes Faulted",
        &V16_FAULT,
    ),
    step(
        "clear_fault",
        "Clear fault",
        UNITS,
        "Clear the fault of the connector",
        &V16_CONNECTOR,
    ),
    SEND_RAW_STEP,
    step(
        "data_transfer",
        "Data transfer",
        MESSAGES,
        "Send DataTransfer",
        &V16_DATA_TRANSFER,
    ),
    step(
        "security_event",
        "Security event",
        MESSAGES,
        "Send SecurityEventNotification",
        &V16_SECURITY_EVENT,
    ),
    step(
        "request_certificate",
        "Request certificate",
        MESSAGES,
        "Make a key pair and a CSR and send SignCertificate",
        &[],
    ),
    SLEEP_STEP,
    WAIT_FOR_STEP,
    step(
        "set_rule",
        "Add a response rule",
        SCRIPTED,
        "Make the station misbehave when the CSMS sends a command",
        &V16_RULE,
    ),
    step(
        "clear_rules",
        "Remove response rules",
        SCRIPTED,
        "Remove the rule of one command, or all rules",
        &V16_CLEAR_RULES,
    ),
    REPLY_STEP,
];

// ---- OCPP 2.x ---------------------------------------------------------------------------------

const V2_EVSE: [Field; 1] = [EVSE];
const V2_SELECT_MASTER_PASS: [Field; 1] = [number(
    "evse",
    "EVSE",
    0,
    "",
    false,
    "0 stops all displayed transactions. Leave blank to cancel.",
)];
const V2_EV_READY: [Field; 2] = [
    EVSE,
    Field {
        name: "ready",
        label: "Ready to charge",
        kind: Kind::Bool,
        required: true,
        default: "false",
        hint: "Unplugging the EV clears this setting",
    },
];
/// The fields of the token steps (`authorize`, `start_tx`, `present_token`) of one version.
struct TokenFields {
    authorize: [Field; 2],
    start: [Field; 3],
    present: [Field; 3],
}

const fn token_fields(token_type: Field) -> TokenFields {
    TokenFields {
        authorize: [ID_TOKEN, token_type],
        start: [EVSE, ID_TOKEN, token_type],
        present: [
            Field {
                required: false,
                hint: "Leave empty to present the token on the station",
                ..EVSE
            },
            ID_TOKEN,
            token_type,
        ],
    }
}

const V201_TOKENS: TokenFields = token_fields(TOKEN_TYPE);
const V21_TOKENS: TokenFields = token_fields(TOKEN_TYPE_V21);
const V201_STOP: [Field; 2] = [
    EVSE,
    choice("reason", "Reason", REASONS_V201, "Local", false),
];
const V21_STOP: [Field; 2] = [
    EVSE,
    choice("reason", "Reason", REASONS_V21, "Local", false),
];
const V2_METER: [Field; 2] = [EVSE, WH_DELTA];
const V2_CHARGING_STATE: [Field; 2] = [
    EVSE,
    choice("state", "Charging state", CHARGING_STATES, "Charging", true),
];
const V2_FAULT: [Field; 2] = [
    EVSE,
    number(
        "connector",
        "Connector",
        1,
        "",
        false,
        "Leave empty for the whole EVSE",
    ),
];
const V2_STATUS_NOTIFICATION: [Field; 2] =
    [EVSE, number("connector", "Connector", 1, "1", true, "")];
const V2_SET_VARIABLE: [Field; 3] = [
    Field {
        name: "component",
        label: "Component",
        kind: Kind::Value,
        required: true,
        default: "",
        hint: "A name, or an object like {\"name\": \"EVSE\", \"evse\": 1}",
    },
    text("variable", "Variable", true, ""),
    text(
        "value",
        "Value",
        true,
        "Numbers and booleans are sent as text",
    ),
];
const V2_SECURITY_EVENT: [Field; 2] = [
    text(
        "event_type",
        "Event type",
        true,
        "1 to 50 characters; use a name of the OCPP security event list when one fits",
    ),
    text("tech_info", "Technical info", false, ""),
];
const V2_DATA_TRANSFER: [Field; 3] = [
    text("vendor_id", "Vendor id", true, ""),
    text("message_id", "Message id", false, ""),
    Field {
        name: "data",
        label: "Data",
        kind: Kind::Value,
        required: false,
        default: "",
        hint: "Any JSON value; text that is not JSON is sent as a string",
    },
];

const CERTIFICATE_REQUEST_KINDS: &[&str] =
    &["ChargingStationCertificate", "V2GCertificate", "combined"];
const V2_REQUEST_CERTIFICATE: [Field; 1] = [choice(
    "certificate_type",
    "Certificate type",
    CERTIFICATE_REQUEST_KINDS,
    "ChargingStationCertificate",
    false,
)];
const V2_EV_CERTIFICATE: [Field; 4] = [
    choice(
        "certificate_action",
        "Action",
        &["Install", "Update"],
        "Install",
        true,
    ),
    text(
        "exi_request",
        "EXI request",
        true,
        "The base64 EXI request of the EV",
    ),
    text(
        "schema_version",
        "ISO 15118 schema",
        false,
        "Leave empty for urn:iso:15118:2:2013:MsgDef",
    ),
    number(
        "max_chains",
        "Contract chains at most",
        0,
        "",
        false,
        "OCPP 2.1 only",
    ),
];

const SMART_CHARGING: &str = "Smart charging";
const EXTERNAL_EVSE: Field = number("evse", "EVSE", 0, "1", true, "0 is the whole station");
const EXTERNAL_LIMIT_TABLE: Field = Field {
    name: "limit",
    label: "Limit",
    kind: Kind::Object,
    required: true,
    default: r#"{"chargingRateUnit":"W","chargingSchedulePeriod":[{"startPeriod":0,"limit":3000}]}"#,
    hint: "A ChargingScheduleType, or a whole charging profile",
};
const LOCAL_GENERATION: Field = Field {
    name: "local_generation",
    label: "Local generation",
    kind: Kind::Bool,
    required: false,
    default: "false",
    hint: "Added on top of the other limits (OCPP 2.1)",
};
const V201_EXTERNAL_LIMIT: [Field; 2] = [EXTERNAL_EVSE, EXTERNAL_LIMIT_TABLE];
const V21_EXTERNAL_LIMIT: [Field; 3] = [EXTERNAL_EVSE, EXTERNAL_LIMIT_TABLE, LOCAL_GENERATION];
const V2_CLEAR_EXTERNAL_LIMIT: [Field; 1] = [EXTERNAL_EVSE];
const V21_UPDATE_EXTERNAL_LIMIT: [Field; 6] = [
    EXTERNAL_EVSE,
    Field {
        name: "profile_id",
        label: "Profile id",
        kind: Kind::Value,
        required: false,
        default: "",
        hint: "Leave empty to pick the Dynamic profile of the EVSE",
    },
    Field {
        name: "limit",
        label: "Limit",
        kind: Kind::Value,
        required: false,
        default: "",
        hint: "A number in the unit of the profile; leave empty to renew the profile",
    },
    choice("unit", "Unit of a new profile", &["W", "A"], "", false),
    LOCAL_GENERATION,
    Field {
        name: "setpoint",
        label: "Setpoint",
        kind: Kind::Value,
        required: false,
        default: "",
        hint: "V2X: the setpoint of an ExternalSetpoint profile; negative discharges",
    },
];
const V2_EV_CHARGING_NEEDS: [Field; 3] = [
    number("evse", "EVSE", 1, "1", true, ""),
    number(
        "departure_s",
        "Departure in seconds",
        0,
        "",
        false,
        "From now; leave empty to keep the departure time",
    ),
    number(
        "target_soc",
        "Target SoC",
        1,
        "",
        false,
        "1 to 100 percent; leave empty to keep the target",
    ),
];
/// A driver can enter an already exceeded limit on a running transaction.
/// The QR code accepts only positive limits.
const fn limit_fields(qr: bool) -> [Field; 4] {
    [
        EVSE,
        Field {
            name: "max_energy_wh",
            label: "Maximum energy (Wh)",
            kind: Kind::Decimal { positive: qr },
            required: false,
            default: "",
            hint: if qr {
                "Positive energy in Wh for maxenergy"
            } else {
                "Energy delivered since the transaction started"
            },
        },
        Field {
            name: "max_time_s",
            label: "Maximum time (s)",
            kind: Kind::Seconds { positive: qr },
            required: false,
            default: "",
            hint: if qr {
                "Positive whole seconds for maxtime"
            } else {
                "Whole seconds since the transaction started"
            },
        },
        Field {
            name: "max_cost",
            label: "Maximum cost",
            kind: Kind::Decimal { positive: qr },
            required: false,
            default: "",
            hint: if qr {
                "Positive amount in the tariff currency for maxcost"
            } else {
                "Amount in the tariff currency"
            },
        },
    ]
}
const V21_TRANSACTION_LIMIT: [Field; 4] = limit_fields(false);
const V21_ONLY_STEPS: [Step; 4] = [
    step(
        "power_off",
        "Cut station power",
        CONNECTION,
        "Simulate a power loss. Use Power on to restart the station.",
        &[],
    ),
    step(
        "power_on",
        "Power on",
        CONNECTION,
        "Restart the simulated station and reconnect after a power loss.",
        &[],
    ),
    step(
        "set_transaction_limit",
        "Set transaction limit",
        UNITS,
        "Set at least one driver limit on an active transaction. Omitted limits stay in effect.",
        &V21_TRANSACTION_LIMIT,
    ),
    step(
        "update_external_limit",
        "Update external limit",
        SMART_CHARGING,
        "The external system updates a Dynamic limit, or sets a new one",
        &V21_UPDATE_EXTERNAL_LIMIT,
    ),
];

const fn v2_steps(
    tokens: &'static TokenFields,
    stop_fields: &'static [Field],
    external_limit_fields: &'static [Field],
) -> [Step; 36] {
    [
        SHARED_HEAD[0],
        SHARED_HEAD[1],
        SHARED_HEAD[2],
        SHARED_HEAD[3],
        SHARED_HEAD[4],
        step("plug", "Plug in", UNITS, "The EV plugs in", &V2_EVSE),
        step(
            "unplug",
            "Unplug",
            UNITS,
            "Disconnect the EV end of the cable",
            &V2_EVSE,
        ),
        step(
            "unplug_station",
            "Remove cable",
            UNITS,
            "Remove the unlocked cable from the station socket (--detachable-cable)",
            &V2_EVSE,
        ),
        step(
            "ev_ready",
            "EV readiness",
            UNITS,
            "Set whether the EV accepts energy now or when plugged in",
            &V2_EV_READY,
        ),
        step(
            "plug_loose",
            "Insert loose plug",
            UNITS,
            "Connect the EV with a plug that cannot lock (--detachable-cable)",
            &V2_EVSE,
        ),
        step(
            "park",
            "Park",
            UNITS,
            "An EV drives into the parking bay; starts a transaction with TxStartPoint ParkingBayOccupancy",
            &V2_EVSE,
        ),
        step(
            "unpark",
            "Leave bay",
            UNITS,
            "The EV leaves the parking bay; ends a transaction with TxStopPoint ParkingBayOccupancy",
            &V2_EVSE,
        ),
        step(
            "authorize",
            "Authorize",
            UNITS,
            "Send Authorize; the token must be accepted",
            &tokens.authorize,
        ),
        step(
            "start_tx",
            "Start transaction",
            UNITS,
            "Present the token on the EVSE and start a transaction",
            &tokens.start,
        ),
        step(
            "present_master_pass",
            "Present master pass",
            UNITS,
            "Authorize a master pass to choose which transactions to stop.",
            &tokens.authorize,
        ),
        step(
            "select_master_pass",
            "Choose transactions to stop",
            UNITS,
            "Stop a transaction with the master pass. The selection expires after 60 seconds.",
            &V2_SELECT_MASTER_PASS,
        ),
        step(
            "present_token",
            "Present token",
            UNITS,
            "Present a token with no expected outcome; it may also stop a transaction",
            &tokens.present,
        ),
        step(
            "stop_tx",
            "Stop transaction",
            UNITS,
            "Stop the transaction of the EVSE",
            stop_fields,
        ),
        step(
            "meter",
            "Meter sample",
            UNITS,
            "Advance the meter and send a sample",
            &V2_METER,
        ),
        step(
            "charging_state",
            "Set charging state",
            UNITS,
            "Set the charging state of the transaction",
            &V2_CHARGING_STATE,
        ),
        step(
            "fault",
            "Inject fault",
            UNITS,
            "Fault an EVSE or one connector",
            &V2_FAULT,
        ),
        step(
            "clear_fault",
            "Clear fault",
            UNITS,
            "Clear the fault of an EVSE or one connector",
            &V2_FAULT,
        ),
        step(
            "status_notification",
            "Send status again",
            UNITS,
            "Send the StatusNotification of a connector again",
            &V2_STATUS_NOTIFICATION,
        ),
        step(
            "set_variable",
            "Set device-model variable",
            UNITS,
            "Change a device-model variable locally",
            &V2_SET_VARIABLE,
        ),
        step(
            "external_limit",
            "Set external limit",
            SMART_CHARGING,
            "The external system limits an EVSE or the whole station",
            external_limit_fields,
        ),
        step(
            "clear_external_limit",
            "Clear external limit",
            SMART_CHARGING,
            "The external system releases its limits on an EVSE or the whole station",
            &V2_CLEAR_EXTERNAL_LIMIT,
        ),
        step(
            "ev_charging_needs",
            "EV charging needs",
            SMART_CHARGING,
            "The ISO 15118 EV announces a new departure time or target SoC",
            &V2_EV_CHARGING_NEEDS,
        ),
        SEND_RAW_STEP,
        step(
            "data_transfer",
            "Data transfer",
            MESSAGES,
            "Send DataTransfer",
            &V2_DATA_TRANSFER,
        ),
        step(
            "security_event",
            "Security event",
            MESSAGES,
            "Send SecurityEventNotification",
            &V2_SECURITY_EVENT,
        ),
        step(
            "request_certificate",
            "Request certificate",
            MESSAGES,
            "Make a key pair and a CSR and send SignCertificate",
            &V2_REQUEST_CERTIFICATE,
        ),
        step(
            "certificate_status",
            "Certificate status",
            MESSAGES,
            "Send GetCertificateStatus for the V2G certificate chain",
            &[],
        ),
        step(
            "ev_certificate",
            "EV contract certificate",
            MESSAGES,
            "Send Get15118EVCertificate with an EXI request of the EV",
            &V2_EV_CERTIFICATE,
        ),
        SLEEP_STEP,
        WAIT_FOR_STEP,
        REPLY_STEP,
    ]
}

// ---- OCPP 2.1 DER alarms and periodic event streams ------------------------------------------

pub const DER_CONTROL_TYPES: &[&str] = &[
    "EnterService",
    "FreqDroop",
    "FreqWatt",
    "FixedPFAbsorb",
    "FixedPFInject",
    "FixedVar",
    "Gradients",
    "HFMustTrip",
    "HFMayTrip",
    "HVMustTrip",
    "HVMomCess",
    "HVMayTrip",
    "LimitMaxDischarge",
    "LFMustTrip",
    "LVMustTrip",
    "LVMomCess",
    "LVMayTrip",
    "PowerMonitoringMustTrip",
    "VoltVar",
    "VoltWatt",
    "WattPF",
    "WattVar",
];

pub const GRID_EVENT_FAULTS: &[&str] = &[
    "CurrentImbalance",
    "LocalEmergency",
    "LowInputPower",
    "OverCurrent",
    "OverFrequency",
    "OverVoltage",
    "PhaseRotation",
    "RemoteEmergency",
    "UnderFrequency",
    "UnderVoltage",
    "VoltageImbalance",
];

const V21_DER_ALARM: [Field; 4] = [
    choice(
        "control_type",
        "DER control type",
        DER_CONTROL_TYPES,
        "FreqDroop",
        true,
    ),
    choice(
        "grid_event_fault",
        "Grid event fault",
        GRID_EVENT_FAULTS,
        "OverFrequency",
        true,
    ),
    Field {
        name: "ended",
        label: "The alarm ended",
        kind: Kind::Bool,
        required: false,
        default: "false",
        hint: "Reports the end of the alarm in force for this control type",
    },
    text("extra_info", "Extra info", false, "Up to 200 characters"),
];
const V21_OPEN_EVENT_STREAM: [Field; 8] = [
    text(
        "component",
        "Component",
        true,
        "For example EVSE or ChargingStation",
    ),
    text(
        "variable",
        "Variable",
        true,
        "For example Power or AvailabilityState",
    ),
    number(
        "evse",
        "EVSE",
        1,
        "",
        false,
        "For a component of an EVSE; leave empty for the station",
    ),
    number(
        "connector",
        "Connector",
        1,
        "",
        false,
        "For a component of a connector; needs the EVSE",
    ),
    text("instance", "Variable instance", false, ""),
    number(
        "sample_s",
        "Read every (s)",
        1,
        "5",
        true,
        "The monitor reads the variable this often",
    ),
    number(
        "interval",
        "Flush every (s)",
        0,
        "60",
        false,
        "Give this, values, or both",
    ),
    number(
        "values",
        "Flush at values",
        0,
        "",
        false,
        "At most 1000; also the most values in one message",
    ),
];
const V21_CLOSE_EVENT_STREAM: [Field; 2] = [
    number(
        "id",
        "Stream id",
        0,
        "1",
        true,
        "The station numbers streams from 1",
    ),
    Field {
        name: "remove_monitor",
        label: "Remove the monitor",
        kind: Kind::Bool,
        required: false,
        default: "false",
        hint: "Otherwise the monitor goes on with NotifyEvent",
    },
];
const V21_DER_STREAM_STEPS: [Step; 3] = [
    step(
        "der_alarm",
        "DER alarm",
        MESSAGES,
        "Send NotifyDERAlarm for the active DER control of a type",
        &V21_DER_ALARM,
    ),
    step(
        "open_event_stream",
        "Open event stream",
        MESSAGES,
        "Monitor a variable and stream its values with NotifyPeriodicEventStream",
        &V21_OPEN_EVENT_STREAM,
    ),
    step(
        "close_event_stream",
        "Close event stream",
        MESSAGES,
        "Flush a periodic event stream and send ClosePeriodicEventStream",
        &V21_CLOSE_EVENT_STREAM,
    ),
];

/// `head` followed by `tail`.
const fn joined<const H: usize, const T: usize, const N: usize>(
    head: [Step; H],
    tail: [Step; T],
) -> [Step; N] {
    assert!(H + T == N, "the lengths add up");
    let mut out = [head[0]; N];
    let mut index = 0;
    while index < N {
        out[index] = if index < H {
            head[index]
        } else {
            tail[index - H]
        };
        index += 1;
    }
    out
}

// OCPP 2.1 only.
const PAYMENT: &str = "Payment";
const SETTLEMENTS: &[&str] = &["Settled", "Rejected", "Failed"];
const V21_PAY_BY_CARD: [Field; 4] = [
    Field {
        required: false,
        default: "",
        hint: "Leave empty for the first free EVSE",
        ..EVSE
    },
    text(
        "psp_ref",
        "PSP reference",
        false,
        "The idToken of the card payment; leave empty to generate one",
    ),
    Field {
        name: "details",
        label: "Payment details",
        kind: Kind::Object,
        required: false,
        default: "",
        hint: "Values by PaymentCtrlr.PaymentDetails name, like {\"CardLast4Digits\": \"1234\"}; missing ones are simulated",
    },
    choice("settlement", "Settlement", SETTLEMENTS, "Settled", false),
];
const V21_VAT_NUMBER: [Field; 2] = [
    text("vat_number", "VAT number", true, "1 to 20 characters"),
    Field {
        required: false,
        default: "",
        hint: "Leave empty for any EVSE",
        ..EVSE
    },
];
const V21_WEB_PAYMENT_URL: [Field; 4] = limit_fields(true);
const V21_PAYMENT_STEPS: [Step; 3] = [
    step(
        "pay_by_card",
        "Pay by card",
        PAYMENT,
        "Pay at the payment terminal; the card acts as a DirectPayment token",
        &V21_PAY_BY_CARD,
    ),
    step(
        "validate_vat_number",
        "Validate VAT number",
        PAYMENT,
        "Send VatNumberValidation; an accepted number goes on the settlement",
        &V21_VAT_NUMBER,
    ),
    step(
        "web_payment_url",
        "Web payment URL",
        PAYMENT,
        "Build a QR code URL for this EVSE. Each limit needs its name in WebPaymentsCtrlr.URLParameters.",
        &V21_WEB_PAYMENT_URL,
    ),
];

const BATTERY_SWAP: &str = "Battery swap";
const V21_BATTERY_IN: [Field; 5] = [
    Field {
        hint: "An empty slot",
        ..EVSE
    },
    text(
        "serial",
        "Serial number",
        true,
        "1 to 50 characters, unique in the station",
    ),
    number("soc", "SoC (%)", 0, "20", true, "0 to 100"),
    number("soh", "SoH (%)", 0, "", false, "0 to 100; 100 when empty"),
    number(
        "capacity_wh",
        "Capacity (Wh)",
        1,
        "",
        false,
        "Empty: --ev-battery-wh, else 2000",
    ),
];
const V21_BATTERY_OUT: [Field; 1] = [Field {
    hint: "A slot with a battery",
    ..EVSE
}];
const V21_BATTERY_SWAP: [Field; 4] = [
    text(
        "id_token",
        "Driver token (idToken)",
        false,
        "Authorizes the swap at the station; leave empty to go on with the swap the station waits for",
    ),
    choice(
        "type",
        "Token type",
        TOKEN_TYPES_V21,
        DEFAULT_TOKEN_TYPE,
        false,
    ),
    Field {
        name: "batteries",
        label: "Returned batteries",
        kind: Kind::Value,
        required: false,
        default: "",
        hint: "Like [{\"serial\": \"BAT-0100\", \"soc\": 10, \"soh\": 95}]; they go into empty slots",
    },
    Field {
        name: "take",
        label: "Take the offered batteries",
        kind: Kind::Bool,
        required: false,
        default: "true",
        hint: "Otherwise BatteryOutTimeout follows after Timeout[Out]",
    },
];
const V21_BATTERY_STEPS: [Step; 3] = [
    step(
        "battery_in",
        "Battery in",
        BATTERY_SWAP,
        "Put a battery into an empty slot; it charges in a transaction of its own",
        &V21_BATTERY_IN,
    ),
    step(
        "battery_out",
        "Battery out",
        BATTERY_SWAP,
        "Take the battery out of a slot; its transaction ends",
        &V21_BATTERY_OUT,
    ),
    step(
        "battery_swap",
        "Battery swap",
        BATTERY_SWAP,
        "A driver swaps batteries: authorize, put the returned ones in, take charged ones out",
        &V21_BATTERY_SWAP,
    ),
];

/// The 2.x steps that close the menu: `sleep`, `wait_for` and `reply`.
const V2_TAIL: usize = 3;

/// Insert the OCPP 2.1 steps before the waiting and scripted steps.
const fn v21_steps() -> [Step; 49] {
    let base = v2_steps(&V21_TOKENS, &V21_STOP, &V21_EXTERNAL_LIMIT);
    let streams: [Step; 6] = joined(V21_DER_STREAM_STEPS, V21_BATTERY_STEPS);
    let rest: [Step; 9] = joined(V21_PAYMENT_STEPS, streams);
    let extras: [Step; 13] = joined(V21_ONLY_STEPS, rest);
    let head = base.len() - V2_TAIL;
    let mut out = [base[0]; 49];
    let mut index = 0;
    while index < head {
        out[index] = base[index];
        index += 1;
    }
    let mut extra = 0;
    while extra < extras.len() {
        out[head + extra] = extras[extra];
        extra += 1;
    }
    while index < base.len() {
        out[index + extras.len()] = base[index];
        index += 1;
    }
    out
}

const V201_STEPS: [Step; 36] = v2_steps(&V201_TOKENS, &V201_STOP, &V201_EXTERNAL_LIMIT);
const V21_STEPS: [Step; 49] = v21_steps();

/// The steps of a protocol, in the order the picker shows them.
pub fn table(proto: Proto) -> &'static [Step] {
    match proto {
        Proto::V16 => &V16_STEPS,
        Proto::V201 => &V201_STEPS,
        Proto::V21 => &V21_STEPS,
    }
}

/// One step of a protocol by name.
pub fn find(proto: Proto, name: &str) -> Option<&'static Step> {
    table(proto).iter().find(|step| step.name == name)
}

/// The groups of a table in order of first appearance.
pub fn groups(proto: Proto) -> Vec<&'static str> {
    let mut groups: Vec<&'static str> = Vec::new();
    for step in table(proto) {
        if !groups.contains(&step.group) {
            groups.push(step.group);
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROTOS: [Proto; 3] = [Proto::V16, Proto::V201, Proto::V21];

    #[test]
    fn protocols_are_read_from_the_station_object() {
        assert_eq!(Proto::parse("ocpp1.6"), Proto::V16);
        assert_eq!(Proto::parse("ocpp2.0.1"), Proto::V201);
        assert_eq!(Proto::parse("ocpp2.1"), Proto::V21);
        assert_eq!(Proto::parse(""), Proto::V16);
        assert!(Proto::V21.is_v2() && !Proto::V16.is_v2());
        assert_eq!(Proto::V201.unit_key(), "evse");
        assert_eq!(Proto::V16.unit_key(), "connector");
    }

    #[test]
    fn steps_that_need_a_scenario_are_not_offered() {
        for proto in PROTOS {
            for gone in [
                "expect_call",
                "expect_reply",
                "manual_action",
                "repeat",
                "set_time",
                "check_subprotocol",
            ] {
                assert!(find(proto, gone).is_none(), "{gone}");
            }
        }
    }

    #[test]
    fn names_are_unique_and_fields_have_unique_names() {
        for proto in PROTOS {
            let mut seen = std::collections::HashSet::new();
            for step in table(proto) {
                assert!(seen.insert(step.name), "{} twice", step.name);
                let mut fields = std::collections::HashSet::new();
                for field in step.fields {
                    assert!(fields.insert(field.name), "{}.{}", step.name, field.name);
                }
            }
        }
    }

    #[test]
    fn grammar_differences_follow_the_scenario_reference() {
        let names = |proto| table(proto).iter().map(|s| s.name).collect::<Vec<_>>();
        let v16 = names(Proto::V16);
        let v2 = names(Proto::V201);
        // 1.6 only.
        for step in ["status", "set_rule", "clear_rules"] {
            assert!(v16.contains(&step), "{step}");
            assert!(!v2.contains(&step), "{step}");
        }
        // Both, with a certificate type in 2.x only.
        assert!(v16.contains(&"request_certificate") && v2.contains(&"request_certificate"));
        assert_eq!(find(Proto::V16, "request_certificate").unwrap().fields, []);
        assert_eq!(
            find(Proto::V21, "request_certificate").unwrap().fields[0].name,
            "certificate_type"
        );
        // 2.x only.
        for step in [
            "present_token",
            "charging_state",
            "status_notification",
            "set_variable",
            "certificate_status",
            "ev_certificate",
        ] {
            assert!(v2.contains(&step), "{step}");
            assert!(!v16.contains(&step), "{step}");
        }
        let unit_key = |proto| find(proto, "plug").unwrap().fields[0].name;
        assert_eq!(unit_key(Proto::V16), "connector");
        assert_eq!(unit_key(Proto::V201), "evse");
        // 2.x token steps name the token `id_token` and carry its type.
        let start = find(Proto::V201, "start_tx").unwrap();
        assert_eq!(
            start.fields.iter().map(|f| f.name).collect::<Vec<_>>(),
            ["evse", "id_token", "type"]
        );
        let start16 = find(Proto::V16, "start_tx").unwrap();
        assert_eq!(
            start16.fields.iter().map(|f| f.name).collect::<Vec<_>>(),
            ["connector", "id_tag"]
        );
    }

    #[test]
    fn der_alarms_and_event_streams_are_2_1_only() {
        for step in ["der_alarm", "open_event_stream", "close_event_stream"] {
            assert!(find(Proto::V21, step).is_some(), "{step}");
            assert!(find(Proto::V201, step).is_none(), "{step}");
            assert!(find(Proto::V16, step).is_none(), "{step}");
        }
    }

    #[test]
    fn the_payment_steps_are_offered_on_2_1_only() {
        for step in ["pay_by_card", "validate_vat_number", "web_payment_url"] {
            assert_eq!(find(Proto::V21, step).map(|s| s.group), Some("Payment"));
            assert!(find(Proto::V201, step).is_none(), "{step}");
        }
    }

    #[test]
    fn the_battery_swap_steps_are_offered_on_2_1_only() {
        for step in ["battery_in", "battery_out", "battery_swap"] {
            assert_eq!(
                find(Proto::V21, step).map(|s| s.group),
                Some("Battery swap")
            );
            assert!(find(Proto::V201, step).is_none(), "{step}");
        }
    }

    #[test]
    fn the_2_1_steps_come_before_the_waiting_steps() {
        // The rest of the order is that of 2.0.1.
        let names = |proto| table(proto).iter().map(|s| s.name).collect::<Vec<_>>();
        let mut v21 = names(Proto::V21);
        let head = names(Proto::V201).len() - V2_TAIL;
        assert_eq!(
            v21[head..head + 13],
            [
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
                "battery_swap"
            ]
        );
        v21.drain(head..head + 13);
        assert_eq!(v21, names(Proto::V201));
    }

    #[test]
    fn only_the_2_1_stop_reasons_include_the_rejected_transfer() {
        let reasons = |proto| match find(proto, "stop_tx").unwrap().fields[1].kind {
            Kind::Choice(values) => values,
            _ => panic!("reason is a choice"),
        };
        assert!(!reasons(Proto::V201).contains(&"ReqEnergyTransferRejected"));
        assert!(reasons(Proto::V21).contains(&"ReqEnergyTransferRejected"));
        assert!(reasons(Proto::V16).contains(&"UnlockCommand"));
    }

    #[test]
    fn choice_defaults_are_members_of_their_set() {
        for proto in PROTOS {
            for step in table(proto) {
                for field in step.fields {
                    if let Kind::Choice(values) = field.kind {
                        assert!(
                            field.default.is_empty() || values.contains(&field.default),
                            "{}.{}",
                            step.name,
                            field.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn external_limit_steps_follow_the_scenario_reference() {
        for proto in [Proto::V201, Proto::V21] {
            let limit = find(proto, "external_limit").expect("external_limit");
            // EVSE 0 is the whole station.
            assert_eq!(limit.fields[0].kind, Kind::Integer { min: 0 });
            assert!(find(proto, "clear_external_limit").is_some());
        }
        assert!(find(Proto::V16, "external_limit").is_none());
        // OCPP 2.1 only.
        assert!(find(Proto::V201, "update_external_limit").is_none());
        assert!(find(Proto::V21, "update_external_limit").is_some());
        let local_generation = |proto| {
            find(proto, "external_limit")
                .unwrap()
                .fields
                .iter()
                .any(|field| field.name == "local_generation")
        };
        assert!(local_generation(Proto::V21) && !local_generation(Proto::V201));
    }

    #[test]
    fn groups_keep_the_order_of_first_appearance() {
        assert_eq!(
            groups(Proto::V16),
            [
                "Connection",
                "Charging",
                "Messages",
                "Waiting",
                "Scripted answers"
            ]
        );
    }

    #[test]
    fn token_steps_offer_the_token_types_of_their_version() {
        let types = |proto: Proto, step: &str| {
            let step = find(proto, step).unwrap_or_else(|| panic!("{step}"));
            let field = step.fields.iter().find(|f| f.name == "type").expect("type");
            match field.kind {
                Kind::Choice(values) => values,
                other => panic!("{other:?}"),
            }
        };
        for step in [
            "authorize",
            "start_tx",
            "present_token",
            "present_master_pass",
        ] {
            assert_eq!(types(Proto::V201, step), TOKEN_TYPES, "{step}");
            assert_eq!(types(Proto::V21, step), TOKEN_TYPES_V21, "{step}");
            for proto in [Proto::V201, Proto::V21] {
                assert_eq!(proto.token_types(), types(proto, step), "{step}");
            }
        }
        assert_eq!(types(Proto::V21, "battery_swap"), TOKEN_TYPES_V21);
        // 2.1 adds to the 2.0.1 list.
        assert!(TOKEN_TYPES.iter().all(|t| TOKEN_TYPES_V21.contains(t)));
        for added in ["DirectPayment", "EVCCID", "NEVI", "VIN"] {
            assert!(TOKEN_TYPES_V21.contains(&added) && !TOKEN_TYPES.contains(&added));
        }
    }
}
