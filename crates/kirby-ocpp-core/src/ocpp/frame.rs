//! OCPP-J wire frames: `CALL`, `CALLRESULT`, `CALLERROR` and, for OCPP 2.1 only,
//! `CALLRESULTERROR` and `SEND`.
//!
//! ```text
//! [2, "<id>", "<Action>", {payload}]                              CALL
//! [3, "<id>", {payload}]                                          CALLRESULT
//! [4, "<id>", "<ErrorCode>", "<description>", {details}]          CALLERROR
//! [5, "<id>", "<ErrorCode>", "<description>", {details}]          CALLRESULTERROR (2.1)
//! [6, "<id>", "<Action>", {payload}]                              SEND (2.1)
//! ```
//!
//! Parsing is deliberately strict (it mirrors `isValidCall` & co. in the TS
//! client): the message type must be the *integer* 2, 3 or 4 (`2.0` and `"2"` are
//! rejected), the array length must match exactly, and payloads and error details
//! must be JSON objects. Types 5 and 6 are accepted only by [`Frame::parse_for`] with
//! [`Protocol::V21`]; [`Frame::parse`] and every other protocol treat them as unknown
//! message types. Failures are reported as [`FrameError`], which keeps
//! whatever message id could still be read so that the caller can answer a broken
//! CALL with a `FormationViolation` CALLERROR ([`FrameError::reply`]).

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use thiserror::Error;

use super::protocol::Protocol;

/// OCPP-J message id (a string of at most 36 characters per the spec; not enforced on receive).
pub type MessageId = String;

/// `MessageTypeId` of a CALL.
pub const MESSAGE_TYPE_CALL: u8 = 2;
/// `MessageTypeId` of a CALLRESULT.
pub const MESSAGE_TYPE_CALL_RESULT: u8 = 3;
/// `MessageTypeId` of a CALLERROR.
pub const MESSAGE_TYPE_CALL_ERROR: u8 = 4;
/// `MessageTypeId` of a CALLRESULTERROR (OCPP 2.1).
pub const MESSAGE_TYPE_CALL_RESULT_ERROR: u8 = 5;
/// `MessageTypeId` of a SEND (OCPP 2.1).
pub const MESSAGE_TYPE_SEND: u8 = 6;

/// OCPP 1.6 `CALLERROR` error codes.
///
/// `OccurenceConstraintViolation` is spelled exactly as in the 1.6 specification
/// (one `r` in "Occurence"); that is what goes on the wire. Codes that are not in
/// the 1.6 list (for example the correctly spelled `OccurrenceConstraintViolation`
/// that some CSMS send, or 2.0.1 codes) are kept verbatim in [`ErrorCode::Other`]
/// so a received CALLERROR survives a re-serialization byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    NotImplemented,
    NotSupported,
    InternalError,
    ProtocolError,
    SecurityError,
    FormationViolation,
    PropertyConstraintViolation,
    /// Wire string `OccurenceConstraintViolation` (sic).
    OccurenceConstraintViolation,
    TypeConstraintViolation,
    GenericError,
    /// A code that is not part of OCPP 1.6, preserved as received.
    Other(String),
}

impl ErrorCode {
    /// The ten codes defined by OCPP 1.6.
    pub const STANDARD: [Self; 10] = [
        Self::NotImplemented,
        Self::NotSupported,
        Self::InternalError,
        Self::ProtocolError,
        Self::SecurityError,
        Self::FormationViolation,
        Self::PropertyConstraintViolation,
        Self::OccurenceConstraintViolation,
        Self::TypeConstraintViolation,
        Self::GenericError,
    ];

    /// Codes of later OCPP-J versions that rules, faults and scenarios may also send. They
    /// are not part of 1.6 and travel as [`ErrorCode::Other`].
    pub const ACCEPTED_EXTRA: [&'static str; 4] = [
        "FormatViolation",
        "OccurrenceConstraintViolation",
        "MessageTypeNotSupported",
        "RpcFrameworkError",
    ];

    /// The code a user names (case-insensitive): one of the ten 1.6 codes or one of
    /// [`Self::ACCEPTED_EXTRA`].
    #[must_use]
    pub fn from_name(text: &str) -> Option<Self> {
        let text = text.trim();
        Self::STANDARD
            .iter()
            .find(|known| known.as_str().eq_ignore_ascii_case(text))
            .cloned()
            .or_else(|| {
                Self::ACCEPTED_EXTRA
                    .iter()
                    .find(|known| known.eq_ignore_ascii_case(text))
                    .map(|known| Self::Other((*known).to_owned()))
            })
    }

    /// The wire string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::NotImplemented => "NotImplemented",
            Self::NotSupported => "NotSupported",
            Self::InternalError => "InternalError",
            Self::ProtocolError => "ProtocolError",
            Self::SecurityError => "SecurityError",
            Self::FormationViolation => "FormationViolation",
            Self::PropertyConstraintViolation => "PropertyConstraintViolation",
            Self::OccurenceConstraintViolation => "OccurenceConstraintViolation",
            Self::TypeConstraintViolation => "TypeConstraintViolation",
            Self::GenericError => "GenericError",
            Self::Other(code) => code,
        }
    }

    /// Parses a wire string; never fails (unknown codes become [`ErrorCode::Other`]).
    pub fn from_wire(code: &str) -> Self {
        Self::STANDARD
            .iter()
            .find(|known| known.as_str() == code)
            .cloned()
            .unwrap_or_else(|| Self::Other(code.to_owned()))
    }

    /// `true` for the ten codes defined by OCPP 1.6.
    pub fn is_standard(&self) -> bool {
        !matches!(self, Self::Other(_))
    }

    /// The code for a payload with a missing required property: 1.6 spells it
    /// `OccurenceConstraintViolation` (sic), 2.x `OccurrenceConstraintViolation`.
    pub(crate) fn occurrence_constraint_violation(protocol: Protocol) -> Self {
        match protocol {
            Protocol::V16 => Self::OccurenceConstraintViolation,
            _ => Self::Other("OccurrenceConstraintViolation".to_owned()),
        }
    }

    /// The code for a payload that is broken in no more specific way: 1.6 calls it
    /// `FormationViolation`, 2.x `FormatViolation`.
    pub(crate) fn formation_violation(protocol: Protocol) -> Self {
        match protocol {
            Protocol::V16 => Self::FormationViolation,
            _ => Self::Other("FormatViolation".to_owned()),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_wire(&String::deserialize(deserializer)?))
    }
}

/// A decoded OCPP-J frame.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Frame {
    Call {
        id: MessageId,
        action: String,
        payload: Value,
    },
    CallResult {
        id: MessageId,
        payload: Value,
    },
    CallError {
        id: MessageId,
        code: ErrorCode,
        description: String,
        details: Value,
    },
    /// OCPP 2.1: the error answer to a CALLRESULT the receiver could not process. Same
    /// shape as a CALLERROR; the id is the one of the CALLRESULT.
    CallResultError {
        id: MessageId,
        code: ErrorCode,
        description: String,
        details: Value,
    },
    /// OCPP 2.1: an unconfirmed message, never answered. Same shape as a CALL.
    Send {
        id: MessageId,
        action: String,
        payload: Value,
    },
}

impl Frame {
    /// Builds a CALL.
    pub fn call(id: impl Into<MessageId>, action: impl Into<String>, payload: Value) -> Self {
        Self::Call {
            id: id.into(),
            action: action.into(),
            payload,
        }
    }

    /// Builds a CALLRESULT.
    pub fn call_result(id: impl Into<MessageId>, payload: Value) -> Self {
        Self::CallResult {
            id: id.into(),
            payload,
        }
    }

    /// Builds a CALLERROR with empty (`{}`) details.
    pub fn call_error(
        id: impl Into<MessageId>,
        code: ErrorCode,
        description: impl Into<String>,
    ) -> Self {
        Self::CallError {
            id: id.into(),
            code,
            description: description.into(),
            details: Value::Object(Map::new()),
        }
    }

    /// Builds a CALLRESULTERROR (OCPP 2.1) with empty (`{}`) details.
    pub fn call_result_error(
        id: impl Into<MessageId>,
        code: ErrorCode,
        description: impl Into<String>,
    ) -> Self {
        Self::CallResultError {
            id: id.into(),
            code,
            description: description.into(),
            details: Value::Object(Map::new()),
        }
    }

    /// Builds a SEND (OCPP 2.1).
    pub fn send(id: impl Into<MessageId>, action: impl Into<String>, payload: Value) -> Self {
        Self::Send {
            id: id.into(),
            action: action.into(),
            payload,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Call { id, .. }
            | Self::CallResult { id, .. }
            | Self::CallError { id, .. }
            | Self::CallResultError { id, .. }
            | Self::Send { id, .. } => id,
        }
    }

    /// `2` to `6` (`5` and `6` exist in OCPP 2.1 only).
    pub fn message_type(&self) -> u8 {
        match self {
            Self::Call { .. } => MESSAGE_TYPE_CALL,
            Self::CallResult { .. } => MESSAGE_TYPE_CALL_RESULT,
            Self::CallError { .. } => MESSAGE_TYPE_CALL_ERROR,
            Self::CallResultError { .. } => MESSAGE_TYPE_CALL_RESULT_ERROR,
            Self::Send { .. } => MESSAGE_TYPE_SEND,
        }
    }

    /// The action name, for CALLs and SENDs only.
    pub fn action(&self) -> Option<&str> {
        match self {
            Self::Call { action, .. } | Self::Send { action, .. } => Some(action),
            _ => None,
        }
    }

    /// Parses a text frame of OCPP 1.6J or 2.0.1: message types 2, 3 and 4.
    pub fn parse(text: &str) -> Result<Self, FrameError> {
        Self::parse_for(Protocol::V16, text)
    }

    /// Parses a text frame of `protocol`. Only [`Protocol::V21`] accepts the message types
    /// 5 (CALLRESULTERROR) and 6 (SEND); for the other versions they are unknown message
    /// types, exactly as in [`Frame::parse`].
    pub fn parse_for(protocol: Protocol, text: &str) -> Result<Self, FrameError> {
        let value: Value = serde_json::from_str(text).map_err(|e| FrameError {
            kind: FrameErrorKind::InvalidJson(e),
            message_type: None,
            message_id: None,
        })?;
        Self::decode(value, protocol == Protocol::V21)
    }

    /// The JSON array form of this frame.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Call {
                id,
                action,
                payload,
            } => Value::Array(vec![
                Value::from(MESSAGE_TYPE_CALL),
                Value::from(id.as_str()),
                Value::from(action.as_str()),
                payload.clone(),
            ]),
            Self::CallResult { id, payload } => Value::Array(vec![
                Value::from(MESSAGE_TYPE_CALL_RESULT),
                Value::from(id.as_str()),
                payload.clone(),
            ]),
            Self::CallError {
                id,
                code,
                description,
                details,
            } => error_array(MESSAGE_TYPE_CALL_ERROR, id, code, description, details),
            Self::CallResultError {
                id,
                code,
                description,
                details,
            } => error_array(
                MESSAGE_TYPE_CALL_RESULT_ERROR,
                id,
                code,
                description,
                details,
            ),
            Self::Send {
                id,
                action,
                payload,
            } => Value::Array(vec![
                Value::from(MESSAGE_TYPE_SEND),
                Value::from(id.as_str()),
                Value::from(action.as_str()),
                payload.clone(),
            ]),
        }
    }

    /// Compact JSON text of this frame, ready for a WebSocket text message.
    pub fn to_json_string(&self) -> String {
        // A `Value` always serializes.
        self.to_value().to_string()
    }
}

/// The five-element array of a CALLERROR or CALLRESULTERROR.
fn error_array(
    message_type: u8,
    id: &str,
    code: &ErrorCode,
    description: &str,
    details: &Value,
) -> Value {
    Value::Array(vec![
        Value::from(message_type),
        Value::from(id),
        Value::from(code.as_str()),
        Value::from(description),
        details.clone(),
    ])
}

impl TryFrom<Value> for Frame {
    type Error = FrameError;

    /// Decodes a frame of OCPP 1.6J or 2.0.1 (types 2 to 4), like [`Frame::parse`].
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        Self::decode(value, false)
    }
}

impl Frame {
    /// The message type number in the type slot; the integers 5 and 6 only if `extended`.
    fn type_of(slot: &Value, extended: bool) -> Option<u8> {
        match slot.as_u64()? {
            2 => Some(MESSAGE_TYPE_CALL),
            3 => Some(MESSAGE_TYPE_CALL_RESULT),
            4 => Some(MESSAGE_TYPE_CALL_ERROR),
            5 if extended => Some(MESSAGE_TYPE_CALL_RESULT_ERROR),
            6 if extended => Some(MESSAGE_TYPE_SEND),
            _ => None,
        }
    }

    /// Decodes a JSON value; `extended` also accepts the OCPP 2.1 types 5 and 6.
    fn decode(value: Value, extended: bool) -> Result<Self, FrameError> {
        let Value::Array(mut items) = value else {
            return Err(FrameError::new(FrameErrorKind::NotAnArray));
        };
        let Some(first) = items.first() else {
            return Err(FrameError::new(FrameErrorKind::EmptyArray));
        };

        let message_type = Self::type_of(first, extended).ok_or_else(|| {
            // The id is still readable for logging. Structured values in the
            // type slot may contain credentials.
            let kind = match first {
                Value::Object(_) => FrameErrorKind::StructuredMessageType("an object"),
                Value::Array(_) => FrameErrorKind::StructuredMessageType("an array"),
                _ => FrameErrorKind::UnknownMessageType(first.clone()),
            };
            FrameError {
                kind,
                message_type: None,
                message_id: items.get(1).and_then(Value::as_str).map(str::to_owned),
            }
        })?;

        let message_id = items.get(1).and_then(Value::as_str).map(str::to_owned);
        let fail = |kind| FrameError {
            kind,
            message_type: Some(message_type),
            message_id: message_id.clone(),
        };

        let expected = match message_type {
            MESSAGE_TYPE_CALL | MESSAGE_TYPE_SEND => 4,
            MESSAGE_TYPE_CALL_RESULT => 3,
            _ => 5,
        };
        if items.len() != expected {
            return Err(fail(FrameErrorKind::WrongLength {
                expected,
                actual: items.len(),
            }));
        }

        // Take fields from the back so no clones are needed.
        let take_string =
            |items: &mut Vec<Value>, index: usize, field: &'static str| match std::mem::take(
                &mut items[index],
            ) {
                Value::String(s) => Ok(s),
                _ => Err(fail(FrameErrorKind::InvalidField {
                    field,
                    expected: "a string",
                })),
            };
        let take_object =
            |items: &mut Vec<Value>, index: usize, field: &'static str| match std::mem::take(
                &mut items[index],
            ) {
                object @ Value::Object(_) => Ok(object),
                _ => Err(fail(FrameErrorKind::InvalidField {
                    field,
                    expected: "a JSON object",
                })),
            };

        let id = take_string(&mut items, 1, "messageId")?;
        Ok(match message_type {
            MESSAGE_TYPE_CALL | MESSAGE_TYPE_SEND => {
                let action = take_string(&mut items, 2, "action")?;
                let payload = take_object(&mut items, 3, "payload")?;
                if message_type == MESSAGE_TYPE_SEND {
                    Self::Send {
                        id,
                        action,
                        payload,
                    }
                } else {
                    Self::Call {
                        id,
                        action,
                        payload,
                    }
                }
            }
            MESSAGE_TYPE_CALL_RESULT => {
                let payload = take_object(&mut items, 2, "payload")?;
                Self::CallResult { id, payload }
            }
            _ => {
                let code = ErrorCode::from_wire(&take_string(&mut items, 2, "errorCode")?);
                let description = take_string(&mut items, 3, "errorDescription")?;
                let details = take_object(&mut items, 4, "errorDetails")?;
                if message_type == MESSAGE_TYPE_CALL_RESULT_ERROR {
                    Self::CallResultError {
                        id,
                        code,
                        description,
                        details,
                    }
                } else {
                    Self::CallError {
                        id,
                        code,
                        description,
                        details,
                    }
                }
            }
        })
    }
}

impl Serialize for Frame {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Frame {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

/// Why a frame could not be decoded.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum FrameErrorKind {
    #[error("not valid JSON: {0}")]
    InvalidJson(serde_json::Error),
    #[error("expected a JSON array")]
    NotAnArray,
    #[error("empty array")]
    EmptyArray,
    #[error("unsupported message type {0}")]
    UnknownMessageType(Value),
    #[error("message type is {0}")]
    StructuredMessageType(&'static str),
    #[error("wrong number of elements: expected {expected}, got {actual}")]
    WrongLength { expected: usize, actual: usize },
    #[error("{field} must be {expected}")]
    InvalidField {
        field: &'static str,
        expected: &'static str,
    },
}

/// A frame that failed to decode, with whatever context could still be read.
#[derive(Debug, Error)]
#[error("invalid OCPP-J frame: {kind}")]
pub struct FrameError {
    pub kind: FrameErrorKind,
    /// `Some(2..=4)` (`2..=6` for OCPP 2.1) if the first element was a valid message type.
    pub message_type: Option<u8>,
    /// The message id, if element 1 was a string.
    pub message_id: Option<MessageId>,
}

impl FrameError {
    fn new(kind: FrameErrorKind) -> Self {
        Self {
            kind,
            message_type: None,
            message_id: None,
        }
    }

    /// The `FormationViolation` CALLERROR to send back, if the broken frame was a
    /// CALL whose id could be read. Broken CALLRESULT/CALLERROR frames and frames
    /// without a readable id get no reply (same as the TS client).
    pub fn reply(&self) -> Option<Frame> {
        self.reply_for(Protocol::V16)
    }

    /// Like [`FrameError::reply`]. OCPP 2.x uses `RpcFrameworkError` for malformed CALL
    /// envelopes and `FormatViolation` for invalid payloads.
    pub fn reply_for(&self, protocol: Protocol) -> Option<Frame> {
        match (self.message_type, &self.message_id) {
            (Some(MESSAGE_TYPE_CALL), Some(id)) => Some(Frame::call_error(
                id.clone(),
                if protocol != Protocol::V16
                    && matches!(
                        self.kind,
                        FrameErrorKind::WrongLength { .. }
                            | FrameErrorKind::InvalidField {
                                field: "action",
                                ..
                            }
                    )
                {
                    ErrorCode::from_wire("RpcFrameworkError")
                } else {
                    ErrorCode::formation_violation(protocol)
                },
                self.kind.to_string(),
            )),
            _ => None,
        }
    }
}

/// Marker that replaces a secret value in recorded frames.
pub const REDACTED: &str = "***";

/// Returns a copy of `frame` with credential values replaced by [`REDACTED`] for logs,
/// history and display.
pub fn redact_secrets(frame: &Frame) -> Frame {
    let mut copy = frame.clone();
    match &mut copy {
        Frame::Call {
            action, payload, ..
        } if matches!(
            action.as_str(),
            "ChangeConfiguration"
                | "SetVariables"
                | "NotifyReport"
                | "NotifyEvent"
                | "SetNetworkProfile"
        ) =>
        {
            redact_payload(payload);
        }
        Frame::CallResult { payload, .. } | Frame::Send { payload, .. } => redact_payload(payload),
        Frame::CallError { details, .. } | Frame::CallResultError { details, .. } => {
            redact_payload(details);
        }
        Frame::Call { .. } => {}
    }
    copy
}

/// OCPP 2.x device-model variables whose values are secrets, as
/// `(component, variable)`. Names match case-insensitively; component and variable
/// instances and the EVSE qualifier do not matter.
const SECRET_VARIABLES: [(&str, &str); 7] = [
    ("SecurityCtrlr", "BasicAuthPassword"),
    ("NetworkConfiguration", "BasicAuthPassword"),
    ("NetworkConfiguration", "VpnPassword"),
    ("NetworkConfiguration", "VpnKey"),
    ("NetworkConfiguration", "ApnPassword"),
    ("NetworkConfiguration", "SimPin"),
    ("WebPaymentsCtrlr", "SharedSecret"),
];

/// Secret fields relative to `SetNetworkProfile.connectionData` (`basicAuthPassword` is 2.1).
const NETWORK_SECRET_PATHS: [&str; 5] = [
    "/apn/apnPassword",
    "/apn/simPin",
    "/vpn/password",
    "/vpn/key",
    "/basicAuthPassword",
];

fn is_pattern(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.keys().any(|key| key.starts_with('$')))
}

/// A matcher can replace an entire object at any level. A JSON pointer then
/// cannot distinguish which branch might carry a password.
fn network_pattern(data: &Value) -> bool {
    is_pattern(data)
        || ["apn", "vpn"]
            .iter()
            .any(|key| data.get(key).is_some_and(is_pattern))
}

/// `true` when `fields` names or could match a secret device-model variable.
pub(crate) fn names_secret_variable(fields: &serde_json::Map<String, Value>) -> bool {
    if ["component", "variable"]
        .into_iter()
        .filter_map(|key| fields.get(key))
        .any(|part| is_pattern(part) || part.get("name").is_some_and(is_pattern))
    {
        return true;
    }
    let name = |key: &str| {
        fields
            .get(key)
            .and_then(|part| part.get("name"))
            .and_then(Value::as_str)
    };
    match (name("component"), name("variable")) {
        (Some(component), Some(variable)) => is_secret_variable(component, variable),
        (None, Some(variable)) => is_secret_variable("", variable),
        _ => false,
    }
}

/// Whether a device-model variable holds a credential. Instances and EVSE qualifiers
/// do not change the sensitivity of the variable.
#[must_use]
pub fn is_secret_variable(component: &str, variable: &str) -> bool {
    let variable = variable.trim();
    let component = component.trim();
    variable.eq_ignore_ascii_case("AuthorizationKey")
        || SECRET_VARIABLES.iter().any(|(c, v)| {
            (component.is_empty() || component.eq_ignore_ascii_case(c))
                && variable.eq_ignore_ascii_case(v)
        })
}

fn write_only_value(fields: &serde_json::Map<String, Value>) -> bool {
    fields.contains_key("value")
        && fields.get("mutability").is_some_and(|kind| {
            is_pattern(kind)
                || kind
                    .as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("WriteOnly"))
        })
}

/// Replaces the values of a secret device-model variable in one JSON object:
/// `attributeValue` (SetVariables request, GetVariables result) and every
/// `variableAttribute[].value` (NotifyReport), and `actualValue` (NotifyEvent).
fn redact_variable_values(fields: &mut serde_json::Map<String, Value>) {
    if !names_secret_variable(fields) {
        return;
    }
    for key in ["attributeValue", "actualValue"] {
        if let Some(value) = fields.get_mut(key) {
            *value = Value::from(REDACTED);
        }
    }
    if let Some(attributes) = fields.get_mut("variableAttribute") {
        let Value::Array(items) = attributes else {
            *attributes = Value::from(REDACTED);
            return;
        };
        for attribute in items {
            if is_pattern(attribute) || !attribute.is_object() {
                *attribute = Value::from(REDACTED);
            } else if let Some(value) = attribute.get_mut("value") {
                *value = Value::from(REDACTED);
            }
        }
    }
}

/// `true` when a payload holds a secret device-model or network profile value. Schema
/// diagnostics use it to avoid quoting the offending value.
pub(crate) fn carries_device_model_secret(payload: &Value) -> bool {
    match payload {
        Value::Object(fields) => {
            write_only_value(fields)
                || (names_secret_variable(fields)
                    && ["attributeValue", "variableAttribute", "actualValue"]
                        .iter()
                        .any(|key| fields.contains_key(*key)))
                || fields.get("connectionData").is_some_and(|data| {
                    network_pattern(data)
                        || NETWORK_SECRET_PATHS
                            .iter()
                            .any(|path| data.pointer(path).is_some())
                })
                || fields.values().any(carries_device_model_secret)
        }
        Value::Array(items) => items.iter().any(carries_device_model_secret),
        _ => false,
    }
}

/// Replaces secret values anywhere in a JSON payload with [`REDACTED`]: the `value`
/// beside a case-insensitive `"key": "AuthorizationKey"` or a key pattern (1.6), and
/// secret device-model and network profile values (2.0.1). These are found by shape.
pub fn redact_payload(payload: &mut Value) {
    match payload {
        Value::Object(fields) => {
            redact_variable_values(fields);
            if let Some(data) = fields.get_mut("connectionData") {
                if network_pattern(data) {
                    *data = Value::from(REDACTED);
                }
                for path in NETWORK_SECRET_PATHS {
                    if let Some(value) = data.pointer_mut(path) {
                        *value = Value::from(REDACTED);
                    }
                }
            }
            if (write_only_value(fields)
                || fields.get("key").is_some_and(|key| {
                    key.is_object()
                        || key
                            .as_str()
                            .is_some_and(|key| key.trim().eq_ignore_ascii_case("AuthorizationKey"))
                }))
                && let Some(value) = fields.get_mut("value")
            {
                *value = Value::from(REDACTED);
            }
            for child in fields.values_mut() {
                if child.is_object() || child.is_array() {
                    redact_payload(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_payload),
        _ => {}
    }
}

/// Returns malformed frame text safe for logs, unless secrets are explicitly shown.
/// Valid JSON is redacted recursively even when its OCPP envelope is invalid. Invalid
/// JSON is omitted because truncated or escaped property names cannot be matched safely.
pub fn redact_malformed_text(text: &str, show_secrets: bool) -> String {
    if show_secrets {
        return text.to_owned();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(mut value) => {
            if let Value::Array(items) = &mut value
                && let Some(first @ (Value::Object(_) | Value::Array(_))) = items.first_mut()
            {
                *first = Value::from(REDACTED);
            }
            redact_payload(&mut value);
            value.to_string()
        }
        Err(_) => "<redacted: invalid JSON>".to_owned(),
    }
}

/// Direction of a frame relative to this charge point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Received from the CSMS.
    In,
    /// Sent by this charge point.
    Out,
}

/// A frame as it crossed the wire, for logs, the TUI and JSONL export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameRecord {
    pub ts: DateTime<Utc>,
    pub direction: Direction,
    /// `None` only for text that did not parse as a frame at all.
    pub msg_id: Option<MessageId>,
    /// Action name. For CALLRESULT/CALLERROR/CALLRESULTERROR the connection layer fills in
    /// the action of the CALL they answer when it is known (correlation).
    pub action: Option<String>,
    /// The frame as JSON (`[2, ...]`), or a JSON string with the raw text if it
    /// was not a valid frame.
    pub frame: Value,
}

/// A CALLRESULT or CALLERROR from the CSMS that answers one of our CALLs: the connection
/// names the action only when the answer matched a pending CALL.
pub(crate) fn is_answer_from_csms(record: &FrameRecord) -> bool {
    record.direction == Direction::In
        && record.action.is_some()
        && matches!(record.frame.get(0).and_then(Value::as_u64), Some(3 | 4))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn malformed_text_redacts_escaped_keys_and_respects_show_secrets() {
        let text = r#"[2,17,"ChangeConfiguration",{"key":"Authorization\u004bey","value":"test-secret-sentinel"}]"#;
        let safe: Value = serde_json::from_str(&redact_malformed_text(text, false)).unwrap();
        assert_eq!(safe[3]["value"], REDACTED);
        assert_eq!(redact_malformed_text(text, true), text);
        assert_eq!(
            redact_malformed_text("[2,", false),
            "<redacted: invalid JSON>"
        );
        assert_eq!(redact_malformed_text("[2,", true), "[2,");
        assert_eq!(redact_malformed_text("[2,17,{}]", false), "[2,17,{}]");
    }

    #[test]
    fn the_basic_auth_password_of_a_2_1_network_profile_is_redacted() {
        let secret = "basic-auth-sentinel";
        let frame = Frame::call(
            "network",
            "SetNetworkProfile",
            json!({
                "configurationSlot": 1,
                "connectionData": {
                    "ocppCsmsUrl": "wss://csms.example/ocpp",
                    "basicAuthPassword": secret,
                    "identity": "keep-me"
                }
            }),
        );
        assert!(carries_device_model_secret(&frame.to_value()));
        let text = redact_secrets(&frame).to_json_string();
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains(REDACTED), "{text}");
        assert!(text.contains("keep-me"), "{text}");
        let mut payload = frame.to_value();
        redact_payload(&mut payload);
        assert_eq!(
            payload.pointer("/3/connectionData/basicAuthPassword"),
            Some(&Value::from(REDACTED))
        );
    }

    fn roundtrip(frame: &Frame) {
        let text = frame.to_json_string();
        assert_eq!(&Frame::parse(&text).unwrap(), frame, "text form: {text}");
        let via_serde: Frame =
            serde_json::from_str(&serde_json::to_string(frame).unwrap()).unwrap();
        assert_eq!(&via_serde, frame);
    }

    #[test]
    fn redact_secrets_hides_only_the_authorization_key_value() {
        let secret = Frame::call(
            "1",
            "ChangeConfiguration",
            json!({"key": "AuthorizationKey", "value": "0123456789abcdef"}),
        );
        let redacted = redact_secrets(&secret);
        assert_eq!(
            redacted.to_value(),
            json!([2, "1", "ChangeConfiguration", {"key": "AuthorizationKey", "value": "***"}])
        );
        // The original is untouched.
        assert!(secret.to_json_string().contains("0123456789abcdef"));
        let lower = Frame::call(
            "2",
            "ChangeConfiguration",
            json!({"key": "authorizationkey", "value": "0123456789abcdef"}),
        );
        assert!(
            !redact_secrets(&lower)
                .to_json_string()
                .contains("0123456789")
        );

        let others = [
            Frame::call(
                "3",
                "ChangeConfiguration",
                json!({"key": "HeartbeatInterval", "value": "10"}),
            ),
            Frame::call("4", "Heartbeat", json!({})),
            Frame::call(
                "5",
                "DataTransfer",
                json!({"key": "AuthorizationKey", "value": "x"}),
            ),
            Frame::call_result("6", json!({"key": "HeartbeatInterval", "value": "60"})),
            Frame::call(
                "7",
                "ChangeConfiguration",
                json!({"key": "AuthorizationKey"}),
            ),
            Frame::call("8", "ChangeConfiguration", json!({"key": 5, "value": "x"})),
            Frame::call("9", "ChangeConfiguration", json!({})),
        ];
        for frame in others {
            assert_eq!(redact_secrets(&frame), frame);
        }
    }

    #[test]
    fn redact_secrets_hides_configuration_result_values_without_changing_the_wire() {
        let frame = Frame::call_result(
            "configuration",
            json!({"configurationKey": [
                {"key": "authorizationkey", "readonly": false, "value": "test-private-value"},
                {"key": "HeartbeatInterval", "readonly": false, "value": "60"}
            ]}),
        );
        let recorded = redact_secrets(&frame).to_value();
        assert_eq!(recorded[2]["configurationKey"][0]["value"], REDACTED);
        assert_eq!(recorded[2]["configurationKey"][1]["value"], "60");
        assert!(frame.to_json_string().contains("test-private-value"));
    }

    #[test]
    fn redact_secrets_hides_nested_call_error_details() {
        let frame = Frame::CallError {
            id: "configuration".into(),
            code: ErrorCode::InternalError,
            description: "configuration failed".to_owned(),
            details: json!({"request": {"key": "AUTHORIZATIONKEY", "value": "test-private-value"},
                "retry": false}),
        };
        let recorded = redact_secrets(&frame).to_value();
        assert_eq!(recorded[4]["request"]["value"], REDACTED);
        assert_eq!(recorded[4]["retry"], false);
        assert!(frame.to_json_string().contains("test-private-value"));
    }

    #[test]
    fn call_roundtrip_and_exact_wire_form() {
        let frame = Frame::call("19223201", "Heartbeat", json!({}));
        assert_eq!(frame.to_json_string(), r#"[2,"19223201","Heartbeat",{}]"#);
        roundtrip(&frame);
        assert_eq!(frame.id(), "19223201");
        assert_eq!(frame.action(), Some("Heartbeat"));
        assert_eq!(frame.message_type(), 2);
    }

    #[test]
    fn call_result_roundtrip_and_exact_wire_form() {
        let frame = Frame::call_result("abc", json!({"currentTime": "2026-01-01T00:00:00Z"}));
        assert_eq!(
            frame.to_json_string(),
            r#"[3,"abc",{"currentTime":"2026-01-01T00:00:00Z"}]"#
        );
        roundtrip(&frame);
        assert_eq!(frame.action(), None);
    }

    #[test]
    fn call_error_roundtrip_and_exact_wire_form() {
        let frame = Frame::CallError {
            id: "x".into(),
            code: ErrorCode::OccurenceConstraintViolation,
            description: "missing".into(),
            details: json!({"k": 1}),
        };
        assert_eq!(
            frame.to_json_string(),
            r#"[4,"x","OccurenceConstraintViolation","missing",{"k":1}]"#
        );
        roundtrip(&frame);
    }

    fn roundtrip_v21(frame: &Frame) {
        let text = frame.to_json_string();
        assert_eq!(
            &Frame::parse_for(Protocol::V21, &text).unwrap(),
            frame,
            "text form: {text}"
        );
    }

    #[test]
    fn send_roundtrip_and_exact_wire_form() {
        let frame = Frame::send("s1", "NotifyPeriodicEventStream", json!({"id": 1}));
        assert_eq!(
            frame.to_json_string(),
            r#"[6,"s1","NotifyPeriodicEventStream",{"id":1}]"#
        );
        roundtrip_v21(&frame);
        assert_eq!(frame.id(), "s1");
        assert_eq!(frame.action(), Some("NotifyPeriodicEventStream"));
        assert_eq!(frame.message_type(), 6);
    }

    #[test]
    fn call_result_error_roundtrip_and_exact_wire_form() {
        let frame = Frame::CallResultError {
            id: "x".into(),
            code: ErrorCode::from_wire("FormatViolation"),
            description: "bad".into(),
            details: json!({"k": 1}),
        };
        assert_eq!(
            frame.to_json_string(),
            r#"[5,"x","FormatViolation","bad",{"k":1}]"#
        );
        roundtrip_v21(&frame);
        assert_eq!(frame.message_type(), 5);
        assert_eq!(frame.action(), None);
        assert_eq!(
            Frame::call_result_error("y", ErrorCode::GenericError, "d").to_json_string(),
            r#"[5,"y","GenericError","d",{}]"#
        );
    }

    #[test]
    fn parse_for_v21_validates_the_new_message_types() {
        let v21 = |text: &str| Frame::parse_for(Protocol::V21, text);
        // Types 2 to 4 parse as before.
        assert_eq!(
            v21(r#"[2,"1","Heartbeat",{}]"#).unwrap(),
            Frame::call("1", "Heartbeat", json!({}))
        );
        for text in [r#"[6,"id","A"]"#, r#"[6,"id","A",{},1]"#] {
            let error = v21(text).unwrap_err();
            assert!(
                matches!(error.kind, FrameErrorKind::WrongLength { expected: 4, .. }),
                "{text}"
            );
            assert_eq!(error.message_type, Some(6));
            assert_eq!(error.message_id.as_deref(), Some("id"));
            assert!(
                error.reply_for(Protocol::V21).is_none(),
                "no reply for a SEND"
            );
        }
        for text in [r#"[5,"id","C","d"]"#, r#"[5,"id","C","d",{},1]"#] {
            let error = v21(text).unwrap_err();
            assert!(
                matches!(error.kind, FrameErrorKind::WrongLength { expected: 5, .. }),
                "{text}"
            );
            assert_eq!(error.message_type, Some(5));
            assert!(error.reply_for(Protocol::V21).is_none());
        }
        for text in [
            r#"[6,1,"A",{}]"#,
            r#"[6,"id",5,{}]"#,
            r#"[6,"id","A",[]]"#,
            r#"[6,"id","A",null]"#,
            r#"[5,1,"C","d",{}]"#,
            r#"[5,"id",1,"d",{}]"#,
            r#"[5,"id","C",1,{}]"#,
            r#"[5,"id","C","d",null]"#,
            r#"[5,"id","C","d",[]]"#,
        ] {
            assert!(
                matches!(
                    v21(text).unwrap_err().kind,
                    FrameErrorKind::InvalidField { .. }
                ),
                "{text}"
            );
        }
        // Same strictness for the type number as for 2 to 4, and 7 stays unknown.
        for text in [
            r#"["6","id","A",{}]"#,
            r#"[6.0,"id","A",{}]"#,
            r#"[7,"id"]"#,
        ] {
            assert!(
                matches!(
                    v21(text).unwrap_err().kind,
                    FrameErrorKind::UnknownMessageType(_)
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn types_5_and_6_are_unknown_below_2_1() {
        for text in [r#"[5,"id","C","d",{}]"#, r#"[6,"id","A",{}]"#] {
            for protocol in [Protocol::V16, Protocol::V201] {
                let error = Frame::parse_for(protocol, text).unwrap_err();
                assert!(
                    matches!(error.kind, FrameErrorKind::UnknownMessageType(_)),
                    "{protocol:?} {text}"
                );
                assert_eq!(error.message_type, None);
                assert_eq!(error.message_id.as_deref(), Some("id"));
                assert!(error.reply_for(protocol).is_none());
            }
            let plain = Frame::parse(text).unwrap_err();
            assert!(matches!(plain.kind, FrameErrorKind::UnknownMessageType(_)));
            assert!(serde_json::from_str::<Frame>(text).is_err());
        }
    }

    #[test]
    fn redaction_covers_the_new_frames() {
        let entry = set_variable(
            json!({"name": "SecurityCtrlr"}),
            json!({"name": "BasicAuthPassword"}),
            SENTINEL,
        );
        for frame in [
            Frame::send(
                "1",
                "NotifyPeriodicEventStream",
                json!({"data": [entry.clone()]}),
            ),
            Frame::CallResultError {
                id: "2".into(),
                code: ErrorCode::GenericError,
                description: "bad".into(),
                details: json!({"request": entry}),
            },
        ] {
            let text = redact_secrets(&frame).to_json_string();
            assert!(!text.contains(SENTINEL), "{text}");
            assert!(text.contains(REDACTED), "{text}");
        }
    }

    #[test]
    fn every_standard_error_code_roundtrips_and_is_standard() {
        for code in ErrorCode::STANDARD {
            assert!(code.is_standard());
            assert_eq!(ErrorCode::from_wire(code.as_str()), code);
            roundtrip(&Frame::call_error("1", code, "d"));
        }
        assert_eq!(
            ErrorCode::OccurenceConstraintViolation.as_str(),
            "OccurenceConstraintViolation"
        );
    }

    #[test]
    fn names_accept_the_standard_and_the_extra_codes_case_insensitively() {
        assert_eq!(
            ErrorCode::from_name(" notsupported "),
            Some(ErrorCode::NotSupported)
        );
        assert_eq!(
            ErrorCode::from_name("occurenceconstraintviolation"),
            Some(ErrorCode::OccurenceConstraintViolation)
        );
        for wire in ErrorCode::ACCEPTED_EXTRA {
            let code = ErrorCode::from_name(&wire.to_ascii_uppercase()).unwrap();
            assert_eq!(code.as_str(), wire);
            assert!(!code.is_standard());
            roundtrip(&Frame::call_error("1", code, "d"));
        }
        assert_eq!(ErrorCode::from_name("Oops"), None);
        assert_eq!(ErrorCode::from_name(""), None);
    }

    #[test]
    fn unknown_error_code_is_preserved_verbatim() {
        // Correct English spelling is NOT the 1.6 code.
        let text = r#"[4,"7","OccurrenceConstraintViolation","d",{}]"#;
        let frame = Frame::parse(text).unwrap();
        let Frame::CallError { code, .. } = &frame else {
            panic!("expected CALLERROR");
        };
        assert_eq!(
            *code,
            ErrorCode::Other("OccurrenceConstraintViolation".into())
        );
        assert!(!code.is_standard());
        assert_eq!(frame.to_json_string(), text);
    }

    #[test]
    fn payload_may_contain_nested_values() {
        roundtrip(&Frame::call(
            "n",
            "MeterValues",
            json!({"connectorId": 1, "meterValue": [{"sampledValue": [{"value": "1"}]}]}),
        ));
    }

    fn parse_err(text: &str) -> FrameError {
        Frame::parse(text).expect_err(text)
    }

    #[test]
    fn rejects_non_json_and_non_arrays() {
        assert!(matches!(
            parse_err("not json").kind,
            FrameErrorKind::InvalidJson(_)
        ));
        assert!(matches!(parse_err("{}").kind, FrameErrorKind::NotAnArray));
        assert!(matches!(
            parse_err("\"str\"").kind,
            FrameErrorKind::NotAnArray
        ));
        assert!(matches!(parse_err("null").kind, FrameErrorKind::NotAnArray));
        assert!(matches!(parse_err("[]").kind, FrameErrorKind::EmptyArray));
    }

    #[test]
    fn rejects_bad_message_types() {
        for text in [
            r#"["2","id","Heartbeat",{}]"#,
            r#"[2.0,"id","Heartbeat",{}]"#,
            r#"[5,"id","Heartbeat",{}]"#,
            r#"[-2,"id","Heartbeat",{}]"#,
            r#"[null,"id"]"#,
        ] {
            let err = parse_err(text);
            assert!(
                matches!(err.kind, FrameErrorKind::UnknownMessageType(_)),
                "{text}: {err}"
            );
            assert!(err.reply().is_none(), "{text}: no reply for unknown types");
        }
    }

    #[test]
    fn structured_message_type_errors_hide_contents() {
        for (text, expected) in [
            (
                r#"[{"vpn":{"password":"test-secret-sentinel"}},"id"]"#,
                "an object",
            ),
            (r#"[["test-secret-sentinel"],"id"]"#, "an array"),
        ] {
            let error = parse_err(text).to_string();
            assert!(
                !error.contains("test-secret-sentinel"),
                "message type error exposes a secret"
            );
            assert_eq!(
                error,
                format!("invalid OCPP-J frame: message type is {expected}")
            );
        }
    }

    #[test]
    fn rejects_wrong_lengths() {
        for text in [
            r#"[2,"id","Heartbeat"]"#,
            r#"[2,"id","Heartbeat",{},1]"#,
            r#"[3,"id"]"#,
            r#"[3,"id",{},{}]"#,
            r#"[4,"id","GenericError","d"]"#,
            r#"[4,"id","GenericError","d",{},1]"#,
        ] {
            assert!(
                matches!(parse_err(text).kind, FrameErrorKind::WrongLength { .. }),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_bad_field_types() {
        for text in [
            r#"[2,1,"Heartbeat",{}]"#,
            r#"[2,"id",5,{}]"#,
            r#"[2,"id","Heartbeat",[]]"#,
            r#"[2,"id","Heartbeat",null]"#,
            r#"[2,"id","Heartbeat","x"]"#,
            r#"[3,"id",[]]"#,
            r"[3,7,{}]",
            r#"[4,"id",1,"d",{}]"#,
            r#"[4,"id","GenericError",1,{}]"#,
            r#"[4,"id","GenericError","d",null]"#,
            r#"[4,"id","GenericError","d",[]]"#,
        ] {
            assert!(
                matches!(parse_err(text).kind, FrameErrorKind::InvalidField { .. }),
                "{text}"
            );
        }
    }

    #[test]
    fn broken_call_with_readable_id_gets_formation_violation_reply() {
        let err = parse_err(r#"[2,"id-9","Heartbeat",[]]"#);
        assert_eq!(err.message_id.as_deref(), Some("id-9"));
        assert_eq!(err.message_type, Some(2));
        let Some(Frame::CallError { id, code, .. }) = err.reply() else {
            panic!("expected a CALLERROR reply");
        };
        assert_eq!(id, "id-9");
        assert_eq!(code, ErrorCode::FormationViolation);
    }

    #[test]
    fn the_reply_spelling_follows_the_protocol() {
        let err = parse_err(r#"[2,"id-9","Heartbeat",[]]"#);
        let code = |reply: Option<Frame>| match reply {
            Some(Frame::CallError { code, .. }) => code,
            other => panic!("expected a CALLERROR, got {other:?}"),
        };
        assert_eq!(
            code(err.reply_for(Protocol::V16)),
            ErrorCode::FormationViolation
        );
        assert_eq!(code(err.reply()), ErrorCode::FormationViolation);
        for protocol in [Protocol::V201, Protocol::V21] {
            let code = code(err.reply_for(protocol));
            assert_eq!(code.as_str(), "FormatViolation");
            assert_eq!(code, ErrorCode::from_wire("FormatViolation"));
        }
        for text in [r#"[2,"id"]"#, r#"[2,"id",7,{}]"#] {
            let err = parse_err(text);
            assert_eq!(
                code(err.reply_for(Protocol::V16)),
                ErrorCode::FormationViolation
            );
            for protocol in [Protocol::V201, Protocol::V21] {
                assert_eq!(code(err.reply_for(protocol)).as_str(), "RpcFrameworkError");
            }
        }
        assert!(
            parse_err(r"[2]").reply_for(Protocol::V201).is_none(),
            "no readable id, no reply"
        );
    }

    #[test]
    fn occurrence_spelling_follows_the_protocol() {
        assert_eq!(
            ErrorCode::occurrence_constraint_violation(Protocol::V16).as_str(),
            "OccurenceConstraintViolation"
        );
        assert_eq!(
            ErrorCode::occurrence_constraint_violation(Protocol::V201).as_str(),
            "OccurrenceConstraintViolation"
        );
        assert_eq!(
            ErrorCode::occurrence_constraint_violation(Protocol::V21),
            ErrorCode::from_name("OccurrenceConstraintViolation").unwrap()
        );
    }

    #[test]
    fn broken_call_without_readable_id_or_broken_result_gets_no_reply() {
        assert!(parse_err(r#"[2,5,"Heartbeat",{}]"#).reply().is_none());
        assert!(parse_err(r"[2]").reply().is_none());
        let broken_result = parse_err(r#"[3,"id",[]]"#);
        assert_eq!(broken_result.message_id.as_deref(), Some("id"));
        assert!(broken_result.reply().is_none());
    }

    #[test]
    fn serde_deserialize_reports_frame_errors() {
        let err = serde_json::from_str::<Frame>(r"[9]").unwrap_err();
        assert!(err.to_string().contains("unsupported message type"));
    }

    const SENTINEL: &str = "sentinel-secret-1";

    fn redacted(mut value: Value) -> Value {
        redact_payload(&mut value);
        value
    }

    #[allow(clippy::needless_pass_by_value)]
    fn set_variable(component: Value, variable: Value, value: &str) -> Value {
        json!({"component": component, "variable": variable, "attributeValue": value})
    }

    #[test]
    fn device_model_secrets_are_redacted_in_every_shape() {
        let secret_attr = |kind: &str| json!({"type": kind, "value": SENTINEL});
        let cases = [
            // SetVariables request, GetVariables result.
            set_variable(
                json!({"name": "SecurityCtrlr"}),
                json!({"name": "BasicAuthPassword"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "networkconfiguration", "instance": "1"}),
                json!({"name": "BASICAUTHPASSWORD", "instance": "x"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "SECURITYCTRLR", "evse": {"id": 1, "connectorId": 2}}),
                json!({"name": "basicauthpassword"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "NetworkConfiguration"}),
                json!({"name": "VpnPassword"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "NetworkConfiguration"}),
                json!({"name": "vpnkey"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "NetworkConfiguration"}),
                json!({"name": "ApnPassword"}),
                SENTINEL,
            ),
            set_variable(
                json!({"name": "WebPaymentsCtrlr"}),
                json!({"name": "SharedSecret"}),
                SENTINEL,
            ),
            // NotifyReport entry with every attribute type.
            json!({
                "component": {"name": "SecurityCtrlr"},
                "variable": {"name": "BasicAuthPassword"},
                "variableAttribute": Vec::from(
                    ["Actual", "Target", "MinSet", "MaxSet"].map(secret_attr)
                ),
            }),
        ];
        for case in cases {
            let wrapped = json!({"setVariableData": [case.clone()], "reportData": [case]});
            let text = redacted(wrapped).to_string();
            assert!(!text.contains(SENTINEL), "{text}");
            assert!(text.contains(REDACTED), "{text}");
        }
        let frames = [
            Frame::call(
                "network",
                "SetNetworkProfile",
                json!({
                    "connectionData": {
                        "apn": {"apnPassword": SENTINEL, "simPin": SENTINEL},
                        "vpn": {"password": SENTINEL, "key": SENTINEL}
                    }
                }),
            ),
            Frame::call(
                "event",
                "NotifyEvent",
                json!({
                    "eventData": [{
                        "component": {"name": "SecurityCtrlr"},
                        "variable": {"name": "BasicAuthPassword"},
                        "actualValue": SENTINEL
                    }, {
                        "component": {"name": "SecurityCtrlr"},
                        "variable": {"name": "Identity"},
                        "actualValue": "keep-me"
                    }]
                }),
            ),
        ];
        let mut leaks = Vec::new();
        for frame in frames {
            let text = redact_secrets(&frame).to_json_string();
            if text.contains(SENTINEL) || !text.contains(REDACTED) {
                leaks.push(text.clone());
            }
            if frame.action() == Some("NotifyEvent") {
                assert!(text.contains("keep-me"), "{text}");
            }
            let text = redacted(frame.to_value()).to_string();
            if text.contains(SENTINEL) {
                leaks.push(text);
            }
        }
        assert!(leaks.is_empty(), "unredacted frames or payloads: {leaks:?}");
    }

    #[test]
    fn private_report_attributes_are_hidden_in_frames_and_schema_errors() {
        for data in [
            json!({"component":{"name":"networkConfiguration","instance":"1"},
                  "variable":{"name":"simPin"}, "variableAttribute":[{"value":SENTINEL}]}),
            json!({"component":{"name":"Custom"},"variable":{"name":"authorizationKey"},
                  "variableAttribute":[{"value":SENTINEL}]}),
            json!({"variable":{"name":"AuthorizationKey"},"actualValue":SENTINEL}),
            json!({"component":{"name":"Vendor"},"variable":{"name":"Slot"},
                  "variableAttribute":[{"mutability":"writeONLY","value":SENTINEL},
                  {"mutability":"ReadOnly","type":"Target","value":"keep"}]}),
        ] {
            assert!(carries_device_model_secret(&data));
            let out = redacted(data.clone());
            assert!(!out.to_string().contains(SENTINEL));
            if data.to_string().contains("keep") {
                assert!(out.to_string().contains("keep"));
            }
        }
    }

    #[test]
    fn report_and_network_matchers_keep_the_secret_context() {
        for attributes in [
            json!({"$contains": [{"value": SENTINEL}]}),
            json!([{"$or":[{"value":SENTINEL},{"value":"other"}]}]),
            json!([{"value":{"$in":[SENTINEL]}}]),
        ] {
            let pattern = json!({"reportData":{"$contains":[{
                "component":{"name":"SecurityCtrlr"}, "variable":{"name":"BasicAuthPassword"},
                "variableAttribute":attributes
            }]}});
            assert!(!redacted(pattern).to_string().contains(SENTINEL));
        }
        for data in [
            json!({"$or":[{"vpn":{"password":SENTINEL}},{"apn":{"simPin":SENTINEL}}]}),
            json!({"vpn":{"$or":[{"key":SENTINEL},{"password":SENTINEL}]}}),
            json!({"apn":{"$or":[{"apnPassword":SENTINEL}]}}),
            json!({"$eq":{"basicAuthPassword":SENTINEL}}),
        ] {
            let pattern = json!({"connectionData":data});
            assert!(carries_device_model_secret(&pattern));
            assert!(!redacted(pattern).to_string().contains(SENTINEL));
        }
    }

    #[test]
    fn device_model_redaction_touches_only_secret_entries() {
        let other = |component: &str, variable: &str| {
            set_variable(
                json!({"name": component}),
                json!({"name": variable}),
                "keep-me",
            )
        };
        let batch = json!({"setVariableData": [
            other("SecurityCtrlr", "BasicAuthPasswordHint"),
            set_variable(
                json!({"name": "SecurityCtrlr", "instance": "a"}),
                json!({"name": "BasicAuthPassword"}),
                SENTINEL,
            ),
            other("OtherCtrlr", "BasicAuthPassword"),
            other("SecurityCtrlr", "Identity"),
            {"attributeValue": "no-names"},
        ]});
        let out = redacted(batch.clone());
        let entries = out["setVariableData"].as_array().unwrap();
        assert_eq!(entries[0], batch["setVariableData"][0]);
        assert_eq!(entries[1]["attributeValue"], REDACTED);
        assert_eq!(entries[1]["component"]["instance"], "a");
        assert_eq!(entries[2], batch["setVariableData"][2]);
        assert_eq!(entries[3], batch["setVariableData"][3]);
        assert_eq!(entries[4], batch["setVariableData"][4]);
        assert!(!out.to_string().contains(SENTINEL));
    }

    #[test]
    fn device_model_redaction_covers_the_frame_helpers() {
        let entry = set_variable(
            json!({"name": "NetworkConfiguration"}),
            json!({"name": "BasicAuthPassword"}),
            SENTINEL,
        );
        let report = json!({"reportData": [{
            "component": {"name": "SecurityCtrlr"},
            "variable": {"name": "BasicAuthPassword"},
            "variableAttribute": [{"value": SENTINEL}],
        }]});
        let frames = [
            Frame::call(
                "1",
                "SetVariables",
                json!({"setVariableData": [entry.clone()]}),
            ),
            Frame::call("2", "NotifyReport", report),
            Frame::call_result("3", json!({"getVariableResult": [entry.clone()]})),
            Frame::CallError {
                id: "4".into(),
                code: ErrorCode::FormationViolation,
                description: "bad".into(),
                details: json!({"request": entry}),
            },
        ];
        for frame in frames {
            let text = redact_secrets(&frame).to_json_string();
            assert!(!text.contains(SENTINEL), "{text}");
            assert!(text.contains(REDACTED), "{text}");
        }
        let text = redact_malformed_text(&json!([2, 5, {"x": [entry_text()]}]).to_string(), false);
        assert!(!text.contains(SENTINEL), "{text}");
    }

    fn entry_text() -> Value {
        set_variable(
            json!({"name": "SecurityCtrlr"}),
            json!({"name": "BasicAuthPassword"}),
            SENTINEL,
        )
    }

    #[test]
    fn carries_device_model_secret_needs_a_value() {
        assert!(carries_device_model_secret(&json!({"a": [entry_text()]})));
        let read = json!({"component": {"name": "SecurityCtrlr"}, "variable": {"name": "BasicAuthPassword"}});
        assert!(!carries_device_model_secret(&read));
        assert!(!carries_device_model_secret(&json!({"a": 1})));
    }

    #[test]
    fn schema_diagnostics_never_quote_device_model_secrets() {
        use crate::ocpp::{Protocol, SchemaRegistry};
        let registry = SchemaRegistry::for_protocol(Protocol::V201).unwrap();
        // Value over the 2500-character limit plus an unknown property: both violate the schema.
        let long = format!("{SENTINEL}{}", "x".repeat(3000));
        let payload = json!({"setVariableData": [{
            "attributeValue": long,
            "bogus": SENTINEL,
            "component": {"name": "SecurityCtrlr"},
            "variable": {"name": "BasicAuthPassword"},
        }]});
        let violation = registry
            .validate_request("SetVariables", &payload)
            .unwrap_err();
        assert_ne!(violation.errors.len(), 0);
        let shown = format!("{violation} {violation:?}");
        assert!(!shown.contains(SENTINEL), "{shown}");
        assert!(shown.contains("/setVariableData/0"), "{shown}");
    }

    #[test]
    fn frame_record_serializes_direction_lowercase() {
        let record = FrameRecord {
            ts: DateTime::<Utc>::UNIX_EPOCH,
            direction: Direction::Out,
            msg_id: Some("1".into()),
            action: Some("Heartbeat".into()),
            frame: Frame::call("1", "Heartbeat", json!({})).to_value(),
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["direction"], "out");
        assert_eq!(serde_json::from_value::<FrameRecord>(json).unwrap(), record);
    }
}
