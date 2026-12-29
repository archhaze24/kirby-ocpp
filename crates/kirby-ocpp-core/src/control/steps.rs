//! The steps a live station accepts one at a time, per protocol: name, title, group, summary,
//! the keys of each step with their types, defaults and hints, and a minimal valid step. The
//! catalog follows `docs/scenarios.md` (the 1.6 actions and the OCPP 2.x steps) and leaves out
//! the steps that only make sense inside a scenario (`expect_call`, `expect_reply`, `manual_action`, `set_time`, `check_subprotocol`, `repeat`).

use serde_json::{Value, json};

use crate::ocpp::Protocol;
use crate::ocpp::v2::types::IdTokenType;

/// How a key is typed and checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    /// Free text.
    Text,
    /// A whole number of at least `min`.
    Integer {
        /// The smallest value.
        min: u64,
    },
    /// One of the listed values.
    Choice(&'static [&'static str]),
    /// Any JSON value.
    Json,
    /// A JSON object.
    Object,
    /// `true` or `false`.
    Boolean,
}

impl FieldType {
    /// The name in the catalog: `text`, `integer`, `choice`, `json`, `object` or `boolean`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Integer { .. } => "integer",
            Self::Choice(_) => "choice",
            Self::Json => "json",
            Self::Object => "object",
            Self::Boolean => "boolean",
        }
    }
}

/// One key of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepField {
    /// The key in the step object.
    pub name: &'static str,
    /// The form label.
    pub label: &'static str,
    /// The type of the value.
    pub kind: FieldType,
    /// Whether the step is invalid without it.
    pub required: bool,
    /// The initial value as text (empty: none).
    pub default: &'static str,
    /// A short note (empty: none).
    pub hint: &'static str,
}

/// One step of the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepSpec {
    /// The `action` of the step.
    pub name: &'static str,
    /// The menu title.
    pub title: &'static str,
    /// The group in the menu.
    pub group: &'static str,
    /// A one-line description.
    pub summary: &'static str,
    /// The keys besides `action`, in form order.
    pub fields: &'static [StepField],
    /// A minimal valid step as JSON text.
    pub template: &'static str,
}

impl StepSpec {
    /// The minimal valid step.
    #[must_use]
    pub fn template(&self) -> Value {
        serde_json::from_str(self.template).unwrap_or(Value::Null)
    }
}

const fn text(
    name: &'static str,
    label: &'static str,
    required: bool,
    hint: &'static str,
) -> StepField {
    StepField {
        name,
        label,
        kind: FieldType::Text,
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
) -> StepField {
    StepField {
        name,
        label,
        kind: FieldType::Integer { min },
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
) -> StepField {
    StepField {
        name,
        label,
        kind: FieldType::Choice(values),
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
    fields: &'static [StepField],
    template: &'static str,
) -> StepSpec {
    StepSpec {
        name,
        title,
        group,
        summary,
        fields,
        template,
    }
}

// ---- value sets -------------------------------------------------------------------------------

const CONNECTOR_STATUSES: &[&str] = &[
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

const ERROR_CODES: &[&str] = &[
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

const REASONS_V16: &[&str] = &[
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

const REASONS_V201: &[&str] = &[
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

const REASONS_V21: &[&str] = &[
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

const TOKEN_TYPES: &[&str] = &[
    "Central",
    "eMAID",
    "ISO14443",
    "ISO15693",
    "KeyCode",
    "Local",
    "MacAddress",
    "NoAuthorization",
];

const CHARGING_STATES: &[&str] = &[
    "Charging",
    "EVConnected",
    "SuspendedEV",
    "SuspendedEVSE",
    "Idle",
];

/// The token type a form starts with.
const DEFAULT_TOKEN_TYPE: &str = "ISO14443";

// ---- fields -----------------------------------------------------------------------------------

const CONNECTOR: StepField = number("connector", "Connector", 1, "1", true, "");
const EVSE: StepField = number("evse", "EVSE", 1, "1", true, "");
const ID_TAG: StepField = text("id_tag", "Token (idTag)", true, "");
const ID_TOKEN: StepField = text("id_token", "Token (idToken)", true, "");
const TOKEN_TYPE: StepField = choice("type", "Token type", TOKEN_TYPES, DEFAULT_TOKEN_TYPE, true);
const WH_DELTA: StepField = number(
    "wh_delta",
    "Energy to add (Wh)",
    0,
    "1000",
    false,
    "Advances the meter by this much and sends a sample",
);
const SEND_RAW: [StepField; 3] = [
    text(
        "call",
        "Call",
        true,
        "The action to send, for example Heartbeat",
    ),
    StepField {
        name: "payload",
        label: "Payload",
        kind: FieldType::Object,
        required: false,
        default: "{}",
        hint: "A JSON object; empty sends {}",
    },
    StepField {
        name: "validate",
        label: "Check the payload against the schema",
        kind: FieldType::Boolean,
        required: false,
        default: "true",
        hint: "Switch off to send a malformed request on purpose",
    },
];
const SLEEP: [StepField; 1] = [number(
    "ms",
    "Wait (ms)",
    0,
    "1000",
    true,
    "At most 86400000",
)];
const WAIT_FOR: [StepField; 2] = [
    StepField {
        name: "condition",
        label: "Condition",
        kind: FieldType::Object,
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
const REPLY: [StepField; 5] = [
    text(
        "call",
        "Command to answer",
        true,
        "A command the CSMS sends, for example Reset",
    ),
    StepField {
        name: "result",
        label: "Answer (CALLRESULT payload)",
        kind: FieldType::Object,
        required: false,
        default: "",
        hint: "Fill in this or the error, not both",
    },
    StepField {
        name: "error",
        label: "Error (CALLERROR)",
        kind: FieldType::Object,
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

const SHARED_HEAD: [StepSpec; 5] = [
    step(
        "connect",
        "Connect",
        CONNECTION,
        "Open the WebSocket to the CSMS",
        &[],
        r#"{"action":"connect"}"#,
    ),
    step(
        "disconnect",
        "Disconnect",
        CONNECTION,
        "Close the WebSocket",
        &[],
        r#"{"action":"disconnect"}"#,
    ),
    step(
        "reconnect",
        "Reconnect",
        CONNECTION,
        "Close the WebSocket and open it again",
        &[],
        r#"{"action":"reconnect"}"#,
    ),
    step(
        "boot",
        "Boot",
        CONNECTION,
        "Send BootNotification",
        &[],
        r#"{"action":"boot"}"#,
    ),
    step(
        "heartbeat",
        "Heartbeat",
        CONNECTION,
        "Send Heartbeat",
        &[],
        r#"{"action":"heartbeat"}"#,
    ),
];

const SEND_RAW_STEP: StepSpec = step(
    "send_raw",
    "Send any call",
    MESSAGES,
    "Send any CALL with a payload as written",
    &SEND_RAW,
    r#"{"action":"send_raw","call":"Heartbeat","payload":{}}"#,
);
const SLEEP_STEP: StepSpec = step(
    "sleep",
    "Wait",
    WAITING,
    "Wait a fixed time",
    &SLEEP,
    r#"{"action":"sleep","ms":1000}"#,
);
const WAIT_FOR_STEP: StepSpec = step(
    "wait_for",
    "Wait for a condition",
    WAITING,
    "Wait until the station state satisfies a condition",
    &WAIT_FOR,
    r#"{"action":"wait_for","condition":{"kind":"connected"}}"#,
);
const REPLY_STEP: StepSpec = step(
    "reply",
    "Script an answer",
    SCRIPTED,
    "Answer the next CSMS command with a CALLRESULT or CALLERROR of your own",
    &REPLY,
    r#"{"action":"reply","call":"Reset","result":{"status":"Accepted"}}"#,
);

// ---- OCPP 1.6 ---------------------------------------------------------------------------------

const V16_CONNECTOR: [StepField; 1] = [CONNECTOR];
const V16_AUTHORIZE: [StepField; 1] = [ID_TAG];
const V16_START: [StepField; 2] = [CONNECTOR, ID_TAG];
const V16_STOP: [StepField; 3] = [
    CONNECTOR,
    choice("reason", "Reason", REASONS_V16, "Local", false),
    text(
        "id_tag",
        "Token (idTag)",
        false,
        "Leave empty to stop with the starting token",
    ),
];
const V16_METER: [StepField; 2] = [CONNECTOR, WH_DELTA];
const V16_STATUS: [StepField; 2] = [
    CONNECTOR,
    choice("status", "Status", CONNECTOR_STATUSES, "Available", true),
];
const V16_FAULT: [StepField; 3] = [
    CONNECTOR,
    choice("error_code", "Error code", ERROR_CODES, "OtherError", true),
    text("info", "Info", false, ""),
];
const V16_DATA_TRANSFER: [StepField; 3] = [
    text("vendor_id", "Vendor id", true, ""),
    text("message_id", "Message id", false, ""),
    text("data", "Data", false, "Text"),
];
const V16_SECURITY_EVENT: [StepField; 2] = [
    text(
        "event_type",
        "Event type",
        true,
        "One of the 21 names of the security whitepaper, for example FirmwareUpdated",
    ),
    text("tech_info", "Technical info", false, ""),
];
const V16_RULE: [StepField; 1] = [text(
    "rule",
    "Rule",
    true,
    "ACTION=BEHAVIOR[*COUNT], for example Reset=reject*2",
)];
const V16_CLEAR_RULES: [StepField; 1] = [text(
    "call",
    "Command",
    false,
    "Leave empty to remove every rule",
)];

const V16_STEPS: [StepSpec; 23] = [
    SHARED_HEAD[0],
    SHARED_HEAD[1],
    SHARED_HEAD[2],
    SHARED_HEAD[3],
    SHARED_HEAD[4],
    step(
        "plug",
        "Plug in",
        UNITS,
        "The EV plugs in",
        &V16_CONNECTOR,
        r#"{"action":"plug","connector":1}"#,
    ),
    step(
        "unplug",
        "Unplug",
        UNITS,
        "The EV plugs out",
        &V16_CONNECTOR,
        r#"{"action":"unplug","connector":1}"#,
    ),
    step(
        "authorize",
        "Authorize",
        UNITS,
        "Send Authorize; the token must be accepted",
        &V16_AUTHORIZE,
        r#"{"action":"authorize","id_tag":"TAG1"}"#,
    ),
    step(
        "start_tx",
        "Start transaction",
        UNITS,
        "Send StartTransaction; the token must be accepted",
        &V16_START,
        r#"{"action":"start_tx","connector":1,"id_tag":"TAG1"}"#,
    ),
    step(
        "stop_tx",
        "Stop transaction",
        UNITS,
        "Send StopTransaction",
        &V16_STOP,
        r#"{"action":"stop_tx","connector":1}"#,
    ),
    step(
        "meter",
        "Meter sample",
        UNITS,
        "Advance the meter and send MeterValues",
        &V16_METER,
        r#"{"action":"meter","connector":1}"#,
    ),
    step(
        "status",
        "Set status",
        UNITS,
        "Set the connector status",
        &V16_STATUS,
        r#"{"action":"status","connector":1,"status":"Available"}"#,
    ),
    step(
        "fault",
        "Inject fault",
        UNITS,
        "The connector goes Faulted",
        &V16_FAULT,
        r#"{"action":"fault","connector":1,"error_code":"OtherError"}"#,
    ),
    step(
        "clear_fault",
        "Clear fault",
        UNITS,
        "Clear the fault of the connector",
        &V16_CONNECTOR,
        r#"{"action":"clear_fault","connector":1}"#,
    ),
    SEND_RAW_STEP,
    step(
        "data_transfer",
        "Data transfer",
        MESSAGES,
        "Send DataTransfer",
        &V16_DATA_TRANSFER,
        r#"{"action":"data_transfer","vendor_id":"Vendor"}"#,
    ),
    step(
        "security_event",
        "Security event",
        MESSAGES,
        "Send SecurityEventNotification",
        &V16_SECURITY_EVENT,
        r#"{"action":"security_event","event_type":"FirmwareUpdated"}"#,
    ),
    step(
        "request_certificate",
        "Request certificate",
        MESSAGES,
        "Make a key pair and a CSR and send SignCertificate",
        &[],
        r#"{"action":"request_certificate"}"#,
    ),
    SLEEP_STEP,
    WAIT_FOR_STEP,
    step(
        "set_rule",
        "Add a response rule",
        SCRIPTED,
        "Make the station misbehave when the CSMS sends a command",
        &V16_RULE,
        r#"{"action":"set_rule","rule":"Reset=reject*2"}"#,
    ),
    step(
        "clear_rules",
        "Remove response rules",
        SCRIPTED,
        "Remove the rule of one command, or all rules",
        &V16_CLEAR_RULES,
        r#"{"action":"clear_rules"}"#,
    ),
    REPLY_STEP,
];

// ---- OCPP 2.x ---------------------------------------------------------------------------------

const V2_EVSE: [StepField; 1] = [EVSE];
const V2_SELECT_MASTER_PASS: [StepField; 1] = [number(
    "evse",
    "EVSE",
    0,
    "",
    false,
    "0 stops all displayed transactions. Leave blank to cancel.",
)];
const V2_EV_READY: [StepField; 2] = [
    EVSE,
    StepField {
        name: "ready",
        label: "Ready to charge",
        kind: FieldType::Boolean,
        required: true,
        default: "false",
        hint: "Unplugging the EV clears this setting",
    },
];
const V2_AUTHORIZE: [StepField; 2] = [ID_TOKEN, TOKEN_TYPE];
const V2_START: [StepField; 3] = [EVSE, ID_TOKEN, TOKEN_TYPE];
const V2_PRESENT: [StepField; 3] = [
    StepField {
        required: false,
        hint: "Leave empty to present the token on the station",
        ..EVSE
    },
    ID_TOKEN,
    TOKEN_TYPE,
];
const V201_STOP: [StepField; 2] = [
    EVSE,
    choice("reason", "Reason", REASONS_V201, "Local", false),
];
const V21_STOP: [StepField; 2] = [
    EVSE,
    choice("reason", "Reason", REASONS_V21, "Local", false),
];
const V2_METER: [StepField; 2] = [EVSE, WH_DELTA];
const V2_CHARGING_STATE: [StepField; 2] = [
    EVSE,
    choice("state", "Charging state", CHARGING_STATES, "Charging", true),
];
const V2_FAULT: [StepField; 2] = [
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
const V2_STATUS_NOTIFICATION: [StepField; 2] =
    [EVSE, number("connector", "Connector", 1, "1", true, "")];
const V2_SET_VARIABLE: [StepField; 3] = [
    StepField {
        name: "component",
        label: "Component",
        kind: FieldType::Json,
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
const V2_SECURITY_EVENT: [StepField; 2] = [
    text(
        "event_type",
        "Event type",
        true,
        "1 to 50 characters; use a name of the OCPP security event list when one fits",
    ),
    text("tech_info", "Technical info", false, ""),
];
const V2_DATA_TRANSFER: [StepField; 3] = [
    text("vendor_id", "Vendor id", true, ""),
    text("message_id", "Message id", false, ""),
    StepField {
        name: "data",
        label: "Data",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "Any JSON value; text that is not JSON is sent as a string",
    },
];

const CERTIFICATE_REQUEST_KINDS: &[&str] =
    &["ChargingStationCertificate", "V2GCertificate", "combined"];
const V2_REQUEST_CERTIFICATE: [StepField; 1] = [choice(
    "certificate_type",
    "Certificate type",
    CERTIFICATE_REQUEST_KINDS,
    "ChargingStationCertificate",
    false,
)];
const V2_EV_CERTIFICATE: [StepField; 4] = [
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
const EXTERNAL_EVSE: StepField = number("evse", "EVSE", 0, "1", true, "0 is the whole station");
const EXTERNAL_LIMIT_TABLE: StepField = StepField {
    name: "limit",
    label: "Limit",
    kind: FieldType::Object,
    required: true,
    default: r#"{"chargingRateUnit":"W","chargingSchedulePeriod":[{"startPeriod":0,"limit":3000}]}"#,
    hint: "A ChargingScheduleType, or a whole charging profile",
};
const LOCAL_GENERATION: StepField = StepField {
    name: "local_generation",
    label: "Local generation",
    kind: FieldType::Boolean,
    required: false,
    default: "false",
    hint: "Added on top of the other limits (OCPP 2.1)",
};
const V201_EXTERNAL_LIMIT: [StepField; 2] = [EXTERNAL_EVSE, EXTERNAL_LIMIT_TABLE];
const V21_EXTERNAL_LIMIT: [StepField; 3] = [EXTERNAL_EVSE, EXTERNAL_LIMIT_TABLE, LOCAL_GENERATION];
const V2_CLEAR_EXTERNAL_LIMIT: [StepField; 1] = [EXTERNAL_EVSE];
const V21_UPDATE_EXTERNAL_LIMIT: [StepField; 6] = [
    EXTERNAL_EVSE,
    StepField {
        name: "profile_id",
        label: "Profile id",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "Leave empty to pick the Dynamic profile of the EVSE",
    },
    StepField {
        name: "limit",
        label: "Limit",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "A number in the unit of the profile; leave empty to renew the profile",
    },
    choice("unit", "Unit of a new profile", &["W", "A"], "", false),
    LOCAL_GENERATION,
    StepField {
        name: "setpoint",
        label: "Setpoint",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "V2X: the setpoint of an ExternalSetpoint profile; negative discharges",
    },
];
const V2_EV_CHARGING_NEEDS: [StepField; 3] = [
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
const V21_TRANSACTION_LIMIT: [StepField; 4] = [
    EVSE,
    StepField {
        name: "max_energy_wh",
        label: "Maximum energy (Wh)",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "Energy delivered since the transaction started",
    },
    number(
        "max_time_s",
        "Maximum time (s)",
        0,
        "",
        false,
        "Seconds since the transaction started",
    ),
    StepField {
        name: "max_cost",
        label: "Maximum cost",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "Amount in the currency of the tariff",
    },
];
const V21_ONLY_STEPS: [StepSpec; 4] = [
    step(
        "power_off",
        "Cut station power",
        CONNECTION,
        "Simulate a power loss. Use Power on to restart the station.",
        &[],
        r#"{"action":"power_off"}"#,
    ),
    step(
        "power_on",
        "Power on",
        CONNECTION,
        "Restart the simulated station and reconnect after a power loss.",
        &[],
        r#"{"action":"power_on"}"#,
    ),
    step(
        "set_transaction_limit",
        "Set transaction limit",
        UNITS,
        "Set at least one driver limit on an active transaction. Omitted limits stay in effect.",
        &V21_TRANSACTION_LIMIT,
        r#"{"action":"set_transaction_limit","evse":1,"max_energy_wh":2000}"#,
    ),
    step(
        "update_external_limit",
        "Update external limit",
        SMART_CHARGING,
        "The external system updates a Dynamic limit, or sets a new one",
        &V21_UPDATE_EXTERNAL_LIMIT,
        r#"{"action":"update_external_limit","evse":1,"limit":3000}"#,
    ),
];

#[allow(clippy::too_many_lines, reason = "a table")]
const fn v2_steps(
    stop_fields: &'static [StepField],
    external_limit_fields: &'static [StepField],
) -> [StepSpec; 36] {
    [
        SHARED_HEAD[0],
        SHARED_HEAD[1],
        SHARED_HEAD[2],
        SHARED_HEAD[3],
        SHARED_HEAD[4],
        step(
            "plug",
            "Plug in",
            UNITS,
            "The EV plugs in",
            &V2_EVSE,
            r#"{"action":"plug","evse":1}"#,
        ),
        step(
            "unplug",
            "Unplug",
            UNITS,
            "Disconnect the EV end of the cable",
            &V2_EVSE,
            r#"{"action":"unplug","evse":1}"#,
        ),
        step(
            "unplug_station",
            "Remove cable",
            UNITS,
            "Remove the unlocked cable from the station socket (--detachable-cable)",
            &V2_EVSE,
            r#"{"action":"unplug_station","evse":1}"#,
        ),
        step(
            "ev_ready",
            "EV readiness",
            UNITS,
            "Set whether the EV accepts energy now or when plugged in",
            &V2_EV_READY,
            r#"{"action":"ev_ready","evse":1,"ready":false}"#,
        ),
        step(
            "plug_loose",
            "Insert loose plug",
            UNITS,
            "Connect the EV with a plug that cannot lock (--detachable-cable)",
            &V2_EVSE,
            r#"{"action":"plug_loose","evse":1}"#,
        ),
        step(
            "park",
            "Park",
            UNITS,
            "An EV drives into the parking bay; starts a transaction with TxStartPoint ParkingBayOccupancy",
            &V2_EVSE,
            r#"{"action":"park","evse":1}"#,
        ),
        step(
            "unpark",
            "Leave bay",
            UNITS,
            "The EV leaves the parking bay; ends a transaction with TxStopPoint ParkingBayOccupancy",
            &V2_EVSE,
            r#"{"action":"unpark","evse":1}"#,
        ),
        step(
            "authorize",
            "Authorize",
            UNITS,
            "Send Authorize; the token must be accepted",
            &V2_AUTHORIZE,
            r#"{"action":"authorize","id_token":"TAG1","type":"ISO14443"}"#,
        ),
        step(
            "start_tx",
            "Start transaction",
            UNITS,
            "Present the token on the EVSE and start a transaction",
            &V2_START,
            r#"{"action":"start_tx","evse":1,"id_token":"TAG1","type":"ISO14443"}"#,
        ),
        step(
            "present_master_pass",
            "Present master pass",
            UNITS,
            "Authorize a master pass to choose which transactions to stop.",
            &V2_AUTHORIZE,
            r#"{"action":"present_master_pass","id_token":"PARENTAUTH","type":"ISO14443"}"#,
        ),
        step(
            "select_master_pass",
            "Choose transactions to stop",
            UNITS,
            "Stop a transaction with the master pass. The selection expires after 60 seconds.",
            &V2_SELECT_MASTER_PASS,
            r#"{"action":"select_master_pass","evse":1}"#,
        ),
        step(
            "present_token",
            "Present token",
            UNITS,
            "Present a token with no expected outcome; it may also stop a transaction",
            &V2_PRESENT,
            r#"{"action":"present_token","evse":1,"id_token":"TAG1","type":"ISO14443"}"#,
        ),
        step(
            "stop_tx",
            "Stop transaction",
            UNITS,
            "Stop the transaction of the EVSE",
            stop_fields,
            r#"{"action":"stop_tx","evse":1}"#,
        ),
        step(
            "meter",
            "Meter sample",
            UNITS,
            "Advance the meter and send a sample",
            &V2_METER,
            r#"{"action":"meter","evse":1}"#,
        ),
        step(
            "charging_state",
            "Set charging state",
            UNITS,
            "Set the charging state of the transaction",
            &V2_CHARGING_STATE,
            r#"{"action":"charging_state","evse":1,"state":"Charging"}"#,
        ),
        step(
            "fault",
            "Inject fault",
            UNITS,
            "Fault an EVSE or one connector",
            &V2_FAULT,
            r#"{"action":"fault","evse":1}"#,
        ),
        step(
            "clear_fault",
            "Clear fault",
            UNITS,
            "Clear the fault of an EVSE or one connector",
            &V2_FAULT,
            r#"{"action":"clear_fault","evse":1}"#,
        ),
        step(
            "status_notification",
            "Send status again",
            UNITS,
            "Send the StatusNotification of a connector again",
            &V2_STATUS_NOTIFICATION,
            r#"{"action":"status_notification","evse":1,"connector":1}"#,
        ),
        step(
            "set_variable",
            "Set device-model variable",
            UNITS,
            "Change a device-model variable locally",
            &V2_SET_VARIABLE,
            r#"{"action":"set_variable","component":"OCPPCommCtrlr","variable":"HeartbeatInterval","value":"30"}"#,
        ),
        step(
            "external_limit",
            "Set external limit",
            SMART_CHARGING,
            "The external system limits an EVSE or the whole station",
            external_limit_fields,
            r#"{"action":"external_limit","evse":1,"limit":{"chargingRateUnit":"W","chargingSchedulePeriod":[{"startPeriod":0,"limit":3000}]}}"#,
        ),
        step(
            "clear_external_limit",
            "Clear external limit",
            SMART_CHARGING,
            "The external system releases its limits on an EVSE or the whole station",
            &V2_CLEAR_EXTERNAL_LIMIT,
            r#"{"action":"clear_external_limit","evse":1}"#,
        ),
        step(
            "ev_charging_needs",
            "EV charging needs",
            SMART_CHARGING,
            "The ISO 15118 EV announces a new departure time or target SoC",
            &V2_EV_CHARGING_NEEDS,
            r#"{"action":"ev_charging_needs","evse":1,"target_soc":80}"#,
        ),
        SEND_RAW_STEP,
        step(
            "data_transfer",
            "Data transfer",
            MESSAGES,
            "Send DataTransfer",
            &V2_DATA_TRANSFER,
            r#"{"action":"data_transfer","vendor_id":"Vendor"}"#,
        ),
        step(
            "security_event",
            "Security event",
            MESSAGES,
            "Send SecurityEventNotification",
            &V2_SECURITY_EVENT,
            r#"{"action":"security_event","event_type":"FirmwareUpdated"}"#,
        ),
        step(
            "request_certificate",
            "Request certificate",
            MESSAGES,
            "Make a key pair and a CSR and send SignCertificate",
            &V2_REQUEST_CERTIFICATE,
            r#"{"action":"request_certificate"}"#,
        ),
        step(
            "certificate_status",
            "Certificate status",
            MESSAGES,
            "Send GetCertificateStatus for the V2G certificate chain",
            &[],
            r#"{"action":"certificate_status"}"#,
        ),
        step(
            "ev_certificate",
            "EV contract certificate",
            MESSAGES,
            "Send Get15118EVCertificate with an EXI request of the EV",
            &V2_EV_CERTIFICATE,
            r#"{"action":"ev_certificate","certificate_action":"Install","exi_request":"AAAA"}"#,
        ),
        SLEEP_STEP,
        WAIT_FOR_STEP,
        REPLY_STEP,
    ]
}

// ---- OCPP 2.1 DER alarms and periodic event streams ------------------------------------------

const V21_DER_ALARM: [StepField; 4] = [
    choice(
        "control_type",
        "DER control type",
        &crate::station2::DER_CONTROL_TYPES,
        "FreqDroop",
        true,
    ),
    choice(
        "grid_event_fault",
        "Grid event fault",
        &crate::station2::GRID_EVENT_FAULTS,
        "OverFrequency",
        true,
    ),
    StepField {
        name: "ended",
        label: "The alarm ended",
        kind: FieldType::Boolean,
        required: false,
        default: "false",
        hint: "Reports the end of the alarm in force for this control type",
    },
    text("extra_info", "Extra info", false, "Up to 200 characters"),
];
const V21_OPEN_EVENT_STREAM: [StepField; 8] = [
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
const V21_CLOSE_EVENT_STREAM: [StepField; 2] = [
    number(
        "id",
        "Stream id",
        0,
        "1",
        true,
        "The station numbers streams from 1",
    ),
    StepField {
        name: "remove_monitor",
        label: "Remove the monitor",
        kind: FieldType::Boolean,
        required: false,
        default: "false",
        hint: "Otherwise the monitor goes on with NotifyEvent",
    },
];
const V21_DER_STREAM_STEPS: [StepSpec; 3] = [
    step(
        "der_alarm",
        "DER alarm",
        MESSAGES,
        "Send NotifyDERAlarm for the active DER control of a type",
        &V21_DER_ALARM,
        r#"{"action":"der_alarm","control_type":"FreqDroop","grid_event_fault":"OverFrequency"}"#,
    ),
    step(
        "open_event_stream",
        "Open event stream",
        MESSAGES,
        "Monitor a variable and stream its values with NotifyPeriodicEventStream",
        &V21_OPEN_EVENT_STREAM,
        r#"{"action":"open_event_stream","component":"EVSE","evse":1,"variable":"Power","sample_s":5,"interval":60}"#,
    ),
    step(
        "close_event_stream",
        "Close event stream",
        MESSAGES,
        "Flush a periodic event stream and send ClosePeriodicEventStream",
        &V21_CLOSE_EVENT_STREAM,
        r#"{"action":"close_event_stream","id":1}"#,
    ),
];

/// `head` followed by `tail`.
const fn joined<const H: usize, const T: usize, const N: usize>(
    head: [StepSpec; H],
    tail: [StepSpec; T],
) -> [StepSpec; N] {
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

// ---- OCPP 2.1 only ----------------------------------------------------------------------------

const PAYMENT: &str = "Payment";
const SETTLEMENTS: &[&str] = &["Settled", "Rejected", "Failed"];
const V21_PAY_BY_CARD: [StepField; 4] = [
    StepField {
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
    StepField {
        name: "details",
        label: "Payment details",
        kind: FieldType::Object,
        required: false,
        default: "",
        hint: "Values by PaymentCtrlr.PaymentDetails name, like {\"CardLast4Digits\": \"1234\"}; missing ones are simulated",
    },
    choice("settlement", "Settlement", SETTLEMENTS, "Settled", false),
];
const V21_VAT_NUMBER: [StepField; 2] = [
    text("vat_number", "VAT number", true, "1 to 20 characters"),
    StepField {
        required: false,
        default: "",
        hint: "Leave empty for any EVSE",
        ..EVSE
    },
];
const V21_WEB_PAYMENT_URL: [StepField; 4] = [
    EVSE,
    number(
        "max_energy_wh",
        "Maximum energy (Wh)",
        1,
        "",
        false,
        "Added as maxenergy",
    ),
    number(
        "max_time_s",
        "Maximum time (s)",
        1,
        "",
        false,
        "Added as maxtime",
    ),
    StepField {
        name: "max_cost",
        label: "Maximum cost",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "A number in the currency of the tariff; added as maxcost",
    },
];
const V21_PAYMENT_STEPS: [StepSpec; 3] = [
    step(
        "pay_by_card",
        "Pay by card",
        PAYMENT,
        "Pay at the payment terminal; the card acts as a DirectPayment token",
        &V21_PAY_BY_CARD,
        r#"{"action":"pay_by_card","evse":1}"#,
    ),
    step(
        "validate_vat_number",
        "Validate VAT number",
        PAYMENT,
        "Send VatNumberValidation; an accepted number goes on the settlement",
        &V21_VAT_NUMBER,
        r#"{"action":"validate_vat_number","vat_number":"NL123456789B01"}"#,
    ),
    step(
        "web_payment_url",
        "Web payment URL",
        PAYMENT,
        "Build the URL of the dynamic QR code of the EVSE",
        &V21_WEB_PAYMENT_URL,
        r#"{"action":"web_payment_url","evse":1}"#,
    ),
];

const BATTERY_SWAP: &str = "Battery swap";
const V21_BATTERY_IN: [StepField; 5] = [
    StepField {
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
const V21_BATTERY_OUT: [StepField; 1] = [StepField {
    hint: "A slot with a battery",
    ..EVSE
}];
const V21_BATTERY_SWAP: [StepField; 4] = [
    text(
        "id_token",
        "Driver token (idToken)",
        false,
        "Authorizes the swap at the station; leave empty to go on with the swap the station waits for",
    ),
    choice("type", "Token type", TOKEN_TYPES, DEFAULT_TOKEN_TYPE, false),
    StepField {
        name: "batteries",
        label: "Returned batteries",
        kind: FieldType::Json,
        required: false,
        default: "",
        hint: "Like [{\"serial\": \"BAT-0100\", \"soc\": 10, \"soh\": 95}]; they go into empty slots",
    },
    StepField {
        name: "take",
        label: "Take the offered batteries",
        kind: FieldType::Boolean,
        required: false,
        default: "true",
        hint: "Otherwise BatteryOutTimeout follows after Timeout[Out]",
    },
];
const V21_BATTERY_STEPS: [StepSpec; 3] = [
    step(
        "battery_in",
        "Battery in",
        BATTERY_SWAP,
        "Put a battery into an empty slot; it charges in a transaction of its own",
        &V21_BATTERY_IN,
        r#"{"action":"battery_in","evse":1,"serial":"BAT-0001","soc":20}"#,
    ),
    step(
        "battery_out",
        "Battery out",
        BATTERY_SWAP,
        "Take the battery out of a slot; its transaction ends",
        &V21_BATTERY_OUT,
        r#"{"action":"battery_out","evse":1}"#,
    ),
    step(
        "battery_swap",
        "Battery swap",
        BATTERY_SWAP,
        "A driver swaps batteries: authorize, put the returned ones in, take charged ones out",
        &V21_BATTERY_SWAP,
        r#"{"action":"battery_swap","id_token":"DRIVER-1","batteries":[{"serial":"BAT-0100","soc":10}]}"#,
    ),
];

/// The 2.x steps that close the menu: `sleep`, `wait_for` and `reply`.
const V2_TAIL: usize = 3;

/// Insert the OCPP 2.1 steps before the waiting and scripted steps.
const fn v21_steps() -> [StepSpec; 49] {
    let base = v2_steps(&V21_STOP, &V21_EXTERNAL_LIMIT);
    let streams: [StepSpec; 6] = joined(V21_DER_STREAM_STEPS, V21_BATTERY_STEPS);
    let rest: [StepSpec; 9] = joined(V21_PAYMENT_STEPS, streams);
    let extras: [StepSpec; 13] = joined(V21_ONLY_STEPS, rest);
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

const V201_STEPS: [StepSpec; 36] = v2_steps(&V201_STOP, &V201_EXTERNAL_LIMIT);
const V21_STEPS: [StepSpec; 49] = v21_steps();

/// The steps of a protocol, in menu order.
#[must_use]
pub fn steps(protocol: Protocol) -> &'static [StepSpec] {
    match protocol {
        Protocol::V16 => &V16_STEPS,
        Protocol::V201 => &V201_STEPS,
        Protocol::V21 => &V21_STEPS,
    }
}

/// One step of a protocol by name.
#[must_use]
pub fn find(protocol: Protocol, name: &str) -> Option<&'static StepSpec> {
    steps(protocol).iter().find(|step| step.name == name)
}

/// The catalog of a protocol as served by `GET /v1/steps`:
/// `{"protocol","steps":[{"name","title","summary","group","fields","template"}]}`.
#[must_use]
pub fn catalog_json(protocol: Protocol) -> Value {
    let steps: Vec<Value> = steps(protocol)
        .iter()
        .map(|step| {
            json!({
                "name": step.name,
                "title": step.title,
                "summary": step.summary,
                "group": step.group,
                "fields": step
                    .fields
                    .iter()
                    .map(|field| field_json(field, protocol))
                    .collect::<Vec<_>>(),
                "template": step.template(),
            })
        })
        .collect();
    json!({"protocol": protocol.token(), "steps": steps})
}

/// The token types a step offers: OCPP 2.1 adds `DirectPayment`, `EVCCID`, `NEVI` and `VIN`
/// to the 2.0.1 list.
fn choices_of(values: &'static [&'static str], protocol: Protocol) -> &'static [&'static str] {
    if protocol == Protocol::V21 && std::ptr::eq(values, TOKEN_TYPES) {
        IdTokenType::V21_NAMES
    } else {
        values
    }
}

/// The initial value as JSON of the key's type: a number, a boolean, a JSON value or text.
fn default_json(field: &StepField) -> Value {
    if field.default.is_empty() {
        return Value::Null;
    }
    let text = || Value::String(field.default.to_owned());
    match field.kind {
        FieldType::Integer { .. } => field
            .default
            .parse::<u64>()
            .map_or_else(|_| text(), Value::from),
        FieldType::Boolean => field
            .default
            .parse::<bool>()
            .map_or_else(|_| text(), Value::from),
        FieldType::Json | FieldType::Object => {
            serde_json::from_str(field.default).unwrap_or_else(|_| text())
        }
        FieldType::Text | FieldType::Choice(_) => text(),
    }
}

fn field_json(field: &StepField, protocol: Protocol) -> Value {
    let choices: &[&str] = match field.kind {
        FieldType::Choice(values) => choices_of(values, protocol),
        _ => &[],
    };
    json!({
        "name": field.name,
        "label": field.label,
        "type": field.kind.name(),
        "choices": choices,
        "default": default_json(field),
        "required": field.required,
        "hint": field.hint,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::control::step_from_json;

    const PROTOCOLS: [Protocol; 3] = [Protocol::V16, Protocol::V201, Protocol::V21];

    #[test]
    fn every_template_is_a_valid_step_of_its_protocol() {
        for protocol in PROTOCOLS {
            for step in steps(protocol) {
                let template = step.template();
                assert_eq!(template["action"], step.name, "{}", step.template);
                let parsed = step_from_json(&template, protocol)
                    .unwrap_or_else(|error| panic!("{protocol:?} {}: {error}", step.name));
                assert_eq!(parsed.action.name(), step.name);
                // Only keys of the step appear in its template.
                for key in template.as_object().unwrap().keys() {
                    assert!(
                        key == "action" || step.fields.iter().any(|field| field.name == key),
                        "{protocol:?} {}: {key}",
                        step.name
                    );
                }
                for field in step.fields.iter().filter(|field| field.required) {
                    assert!(
                        template.get(field.name).is_some(),
                        "{protocol:?} {}: required {} missing",
                        step.name,
                        field.name
                    );
                }
            }
        }
    }

    /// The action names the scenario parser knows for a protocol, read from its message for
    /// an unknown action.
    fn parser_actions(protocol: Protocol) -> BTreeSet<String> {
        let error = step_from_json(&json!({"action": "no_such_step"}), protocol)
            .unwrap_err()
            .to_string();
        let list = error
            .split("expected one of ")
            .nth(1)
            .unwrap_or_else(|| panic!("no action list in: {error}"));
        list.split(", ")
            .filter_map(|item| {
                let name = item.split('`').nth(1)?;
                Some(name.to_owned())
            })
            .collect()
    }

    #[test]
    fn the_catalog_holds_every_parser_action_but_the_scenario_only_ones() {
        for protocol in PROTOCOLS {
            let mut expected = parser_actions(protocol);
            for scenario_only in [
                "expect_call",
                "expect_reply",
                "manual_action",
                "set_time",
                "check_subprotocol",
                "repeat",
            ] {
                expected.remove(scenario_only);
            }
            // Aliases of `start_tx` and `stop_tx`.
            for alias in ["start_session", "stop_session"] {
                expected.remove(alias);
            }
            let catalog: BTreeSet<String> = steps(protocol)
                .iter()
                .map(|step| step.name.to_owned())
                .collect();
            assert_eq!(catalog, expected, "{protocol:?}");
            assert_eq!(catalog.len(), steps(protocol).len(), "names are unique");
        }
    }

    #[test]
    fn fields_are_unique_and_choice_defaults_are_members() {
        for protocol in PROTOCOLS {
            for step in steps(protocol) {
                let mut names = BTreeSet::new();
                for field in step.fields {
                    assert!(names.insert(field.name), "{}.{}", step.name, field.name);
                    if let FieldType::Choice(values) = field.kind {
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
    fn the_json_shape_is_stable() {
        let catalog = catalog_json(Protocol::V201);
        assert_eq!(catalog["protocol"], "ocpp2.0.1");
        let keys = |value: &Value| {
            value
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        let step_keys: BTreeSet<String> =
            ["name", "title", "summary", "group", "fields", "template"]
                .map(str::to_owned)
                .into();
        let field_keys: BTreeSet<String> = [
            "name", "label", "type", "choices", "default", "required", "hint",
        ]
        .map(str::to_owned)
        .into();
        for step in catalog["steps"].as_array().unwrap() {
            assert_eq!(keys(step), step_keys);
            for field in step["fields"].as_array().unwrap() {
                assert_eq!(keys(field), field_keys);
            }
        }
        let start = catalog["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["name"] == "start_tx")
            .unwrap();
        assert_eq!(
            start["fields"][2],
            json!({
                "name": "type", "label": "Token type", "type": "choice",
                "choices": TOKEN_TYPES, "default": "ISO14443", "required": true, "hint": ""
            })
        );
        assert_eq!(start["fields"][1]["default"], Value::Null);
        assert_eq!(start["fields"][1]["choices"], json!([]));
        let reasons = |protocol| {
            find(protocol, "stop_tx").unwrap().fields[1].kind == FieldType::Choice(REASONS_V21)
        };
        assert!(reasons(Protocol::V21) && !reasons(Protocol::V201));
        assert_eq!(
            find(Protocol::V16, "plug").unwrap().fields[0].name,
            "connector"
        );
        assert_eq!(find(Protocol::V21, "plug").unwrap().fields[0].name, "evse");
    }

    /// The `default` of a field as the catalog of `protocol` serves it.
    fn served(protocol: Protocol, step: &str, key: &str) -> Value {
        let catalog = catalog_json(protocol);
        let step = catalog["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == step)
            .unwrap()
            .clone();
        step["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == key)
            .unwrap()
            .clone()
    }

    #[test]
    fn defaults_have_the_type_of_their_key() {
        assert_eq!(served(Protocol::V201, "plug", "evse")["default"], json!(1));
        assert_eq!(
            served(Protocol::V16, "plug", "connector")["default"],
            json!(1)
        );
        assert_eq!(
            served(Protocol::V201, "send_raw", "validate")["default"],
            json!(true)
        );
        assert_eq!(
            served(Protocol::V201, "send_raw", "payload")["default"],
            json!({})
        );
        assert_eq!(
            served(Protocol::V201, "start_tx", "type")["default"],
            json!("ISO14443")
        );
        // Every default parses as its type, in every protocol.
        for protocol in PROTOCOLS {
            for step in steps(protocol) {
                for field in step.fields {
                    let value = default_json(field);
                    let ok = match field.kind {
                        _ if field.default.is_empty() => value.is_null(),
                        FieldType::Integer { .. } => value.is_u64(),
                        FieldType::Boolean => value.is_boolean(),
                        FieldType::Object => value.is_object(),
                        FieldType::Json => !value.is_string() || field.default.starts_with('"'),
                        FieldType::Text | FieldType::Choice(_) => value.is_string(),
                    };
                    assert!(ok, "{protocol:?} {}.{}: {value}", step.name, field.name);
                }
            }
        }
    }

    #[test]
    fn the_2_1_token_types_are_the_2_1_list() {
        let newer = served(Protocol::V21, "authorize", "type");
        assert_eq!(newer["choices"], json!(IdTokenType::V21_NAMES));
        let older = served(Protocol::V201, "authorize", "type");
        assert_eq!(older["choices"], json!(TOKEN_TYPES));
        let swap = served(Protocol::V21, "battery_swap", "type");
        assert_eq!(swap["choices"], json!(IdTokenType::V21_NAMES));
    }
}
