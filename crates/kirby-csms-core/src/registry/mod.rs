//! Per-protocol action registry: the actions a central system can send and the actions a
//! station can send, per OCPP version, with the metadata the terminal UI, the stdin and
//! script commands and the HTTP API share.
//!
//! The types here are version-neutral. Each protocol contributes one static table, found by
//! its WebSocket subprotocol name through [`protocol_actions`]. `ocpp1.6` (see [`ocpp16`]),
//! `ocpp2.0.1` (see [`ocpp201`]) and `ocpp2.1` (see [`ocpp21`]) have one; a protocol without a
//! table has no registered actions.
//!
//! ```
//! use kirby_csms_core::registry;
//!
//! let reset = registry::csms_action("ocpp1.6", "Reset").expect("registered");
//! assert_eq!(reset.title, "Reset");
//! assert!(registry::is_station_action("ocpp1.6", "Heartbeat"));
//! assert!(registry::is_station_action("ocpp2.0.1", "TransactionEvent"));
//! assert!(registry::is_station_action("ocpp2.1", "NotifySettlement"));
//! assert!(registry::protocol_actions("ocpp9.9").is_none());
//! ```

use kirby_ocpp_core::ocpp::v2::registry as v2_registry;
use kirby_ocpp_core::ocpp::{PayloadKind, Protocol, SchemaRegistry};
use serde_json::Value;

pub mod ocpp16;
pub mod ocpp201;
pub mod ocpp21;
mod template;

pub use template::payload_template;

/// The menu group of an action. OCPP 1.6 has two: the base specification (`Core`) and the
/// security whitepaper (`Security`). The OCPP 2.x actions are grouped by the functional
/// blocks of the specification, a few small blocks merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionGroup {
    /// Part of the base specification of OCPP 1.6.
    Core,
    /// Certificates and security: the OCPP 1.6 security whitepaper, blocks A and M of 2.x.
    Security,
    /// Device model, reports, reset and network profiles (2.x block B).
    Provisioning,
    /// The authorization cache and the local list (2.x blocks C and D).
    Authorization,
    /// Remote start and stop, transaction status, triggers, unlock and availability (2.x
    /// blocks E, F and G).
    RemoteControl,
    /// Reservations (2.x block H).
    Reservation,
    /// Tariffs, cost and payment (2.x block I).
    TariffAndCost,
    /// Charging profiles and schedules (2.x block K).
    SmartCharging,
    /// Bidirectional power transfer (2.1 block Q).
    Bidirectional,
    /// DER control (2.1 block R).
    DerControl,
    /// Battery swapping (2.1 block S).
    BatterySwap,
    /// Firmware updates and the local firmware repository (2.x block L).
    Firmware,
    /// Logs, monitoring, customer information and event streams (2.x block N).
    Diagnostics,
    /// Display messages (2.x block O).
    Display,
    /// Vendor-specific data transfer (2.x block P).
    DataTransfer,
}

impl ActionGroup {
    /// A stable lowercase name: `core`, `security`, `provisioning`, `authorization`,
    /// `remote_control`, `reservation`, `tariff_and_cost`, `smart_charging`, `bidirectional`,
    /// `der_control`, `battery_swap`, `firmware`, `diagnostics`, `display` or `data_transfer`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Security => "security",
            Self::Provisioning => "provisioning",
            Self::Authorization => "authorization",
            Self::RemoteControl => "remote_control",
            Self::Reservation => "reservation",
            Self::TariffAndCost => "tariff_and_cost",
            Self::SmartCharging => "smart_charging",
            Self::Bidirectional => "bidirectional",
            Self::DerControl => "der_control",
            Self::BatterySwap => "battery_swap",
            Self::Firmware => "firmware",
            Self::Diagnostics => "diagnostics",
            Self::Display => "display",
            Self::DataTransfer => "data_transfer",
        }
    }

    /// The heading of the group in a menu, in sentence case.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Core => "Core",
            Self::Security => "Security",
            Self::Provisioning => "Provisioning",
            Self::Authorization => "Authorization",
            Self::RemoteControl => "Remote control",
            Self::Reservation => "Reservation",
            Self::TariffAndCost => "Tariffs and cost",
            Self::SmartCharging => "Smart charging",
            Self::Bidirectional => "Bidirectional power",
            Self::DerControl => "DER control",
            Self::BatterySwap => "Battery swap",
            Self::Firmware => "Firmware",
            Self::Diagnostics => "Diagnostics",
            Self::Display => "Display messages",
            Self::DataTransfer => "Data transfer",
        }
    }
}

/// When a form field applies: while the field named `field` holds one of `values`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Condition {
    /// The JSON key of the field the condition reads (a choice field of the same action).
    pub field: &'static str,
    /// The values of that field for which the condition holds.
    pub values: &'static [&'static str],
}

impl Condition {
    /// Whether the condition holds while its field has the value `value`.
    pub fn holds(&self, value: &str) -> bool {
        self.values.contains(&value)
    }
}

/// How a form field is edited and checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldType {
    /// Free text.
    Text,
    /// A signed 32-bit integer with the lower bound in [`FieldSpec::min`].
    Integer,
    /// One of the listed choices; an empty list means the choices are known only at run
    /// time (for example the active transactions of a station).
    Choice,
    /// A JSON object.
    Json,
    /// One or more PEM blocks.
    Pem,
    /// An RFC 3339 time.
    Timestamp,
    /// `true` or `false`, sent as a JSON boolean; the default, if any, is `"true"` or
    /// `"false"`.
    Boolean,
}

/// One input of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSpec {
    /// The JSON key in the request payload; a dotted path (`log.remoteLocation`) is a key of
    /// a nested object.
    pub name: &'static str,
    /// The label a form shows.
    pub label: &'static str,
    /// The type of the value.
    pub ty: FieldType,
    /// Inclusive lower bound for integer input. Other field types have no bound.
    pub min: Option<i32>,
    /// The allowed values of a [`FieldType::Choice`] field, in menu order.
    pub choices: &'static [&'static str],
    /// The initial value, when there is a fixed one.
    pub default: Option<&'static str>,
    /// Whether the request is invalid without a value; for a field with a condition, while
    /// the condition holds (the station may need it although the schema allows leaving it
    /// out).
    pub required: bool,
    /// A short note for the person filling the form.
    pub hint: &'static str,
    /// When the field applies; `None` for always. A field whose condition does not hold is
    /// hidden and left out of the payload. One JSON key can have a field per condition (a
    /// required, prefilled one for some values of the other field and an optional one for
    /// the rest); their conditions never hold together.
    pub when: Option<Condition>,
}

impl FieldSpec {
    /// The default as a JSON value of the type the payload takes: a number for an
    /// `Integer`, `true` or `false` for a `Boolean`, the parsed value for a `Json` field and a
    /// string otherwise. `None` without a default.
    pub fn default_value(&self) -> Option<Value> {
        let text = self.default?;
        let parsed = match self.ty {
            FieldType::Integer => text.parse::<i64>().ok().map(Value::from),
            FieldType::Boolean => text.parse::<bool>().ok().map(Value::Bool),
            FieldType::Json => serde_json::from_str(text).ok(),
            _ => None,
        };
        Some(parsed.unwrap_or_else(|| Value::String(text.to_owned())))
    }

    /// Whether the field is required while the other fields hold `value_of` (the value of a
    /// field by JSON key): when `required` and the field applies.
    pub fn required_with<'a>(&self, value_of: impl Fn(&str) -> Option<&'a str>) -> bool {
        self.required && self.applies_with(value_of)
    }

    /// Whether the field applies while the other fields hold `value_of`: always without a
    /// condition.
    pub fn applies_with<'a>(&self, value_of: impl Fn(&str) -> Option<&'a str>) -> bool {
        self.when
            .is_none_or(|when| value_of(when.field).is_some_and(|value| when.holds(value)))
    }
}

/// One action a central system can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionSpec {
    /// The action name as it appears in a CALL.
    pub name: &'static str,
    /// Menu group.
    pub group: ActionGroup,
    /// The title of the palette entry.
    pub title: &'static str,
    /// The one-line description of the palette entry.
    pub summary: &'static str,
    /// The inputs, in form order.
    pub fields: &'static [FieldSpec],
}

impl ActionSpec {
    /// The (first) field whose JSON key is `name`.
    pub fn field(&self, name: &str) -> Option<&'static FieldSpec> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// The actions of one protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolActions {
    /// The WebSocket subprotocol name (`ocpp1.6`).
    pub protocol: &'static str,
    /// Actions the central system sends, in palette order.
    pub csms_actions: &'static [ActionSpec],
    /// Actions a station sends (the ones rules and faults can target), sorted.
    pub station_actions: &'static [&'static str],
}

/// Every protocol that has a table.
const PROTOCOLS: &[&ProtocolActions] = &[&ocpp16::ACTIONS, &ocpp201::ACTIONS, &ocpp21::ACTIONS];

/// The subprotocol names that have a table.
pub fn protocols() -> impl Iterator<Item = &'static str> {
    PROTOCOLS.iter().map(|table| table.protocol)
}

/// The table of `protocol`, if it has one.
pub fn protocol_actions(protocol: &str) -> Option<&'static ProtocolActions> {
    PROTOCOLS
        .iter()
        .find(|table| table.protocol == protocol)
        .copied()
}

/// The central-system action `name` of `protocol`.
pub fn csms_action(protocol: &str, name: &str) -> Option<&'static ActionSpec> {
    protocol_actions(protocol)?
        .csms_actions
        .iter()
        .find(|spec| spec.name == name)
}

/// Whether a station of `protocol` can send `action`.
pub fn is_station_action(protocol: &str, action: &str) -> bool {
    protocol_actions(protocol).is_some_and(|table| table.station_actions.contains(&action))
}

/// How a client supplies the request payload of a central-system action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionInput {
    /// The action has form fields: the payload is built from them.
    Form,
    /// The action has no form fields but its request has members: the payload is edited as
    /// raw JSON (start from [`payload_template`]).
    Raw,
    /// The action takes no input: the payload is `{}`.
    None,
}

/// How the payload of `spec` (an action of `protocol`) is supplied.
///
/// An action without form fields takes no input when its payload layer types it (a form
/// elsewhere builds the request) or when its request schema has no member besides
/// `customData`. A protocol or action the schemas do not know counts as taking raw input.
pub fn takes_input(protocol: &str, spec: &ActionSpec) -> ActionInput {
    if !spec.fields.is_empty() {
        return ActionInput::Form;
    }
    let protocol_id = Protocol::from_token(protocol);
    let typed = protocol_id
        .is_some_and(|id| v2_registry::lookup_for(id, spec.name).is_some_and(|info| info.typed));
    if typed || !has_request_input(protocol_id, spec.name) {
        ActionInput::None
    } else {
        ActionInput::Raw
    }
}

/// Whether the request schema of `action` has a member other than `customData`; `true` when
/// the schema is unknown.
fn has_request_input(protocol: Option<Protocol>, action: &str) -> bool {
    let Some(schemas) = protocol.and_then(|id| SchemaRegistry::for_protocol(id).ok()) else {
        return true;
    };
    let Some(source) = schemas.schema_source(action, PayloadKind::Request) else {
        return true;
    };
    serde_json::from_str::<Value>(source).map_or(true, |schema| {
        schema
            .get("properties")
            .and_then(Value::as_object)
            .is_none_or(|members| members.keys().any(|key| key != "customData"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(protocol: &str, name: &str) -> ActionInput {
        let spec = csms_action(protocol, name).expect("registered action");
        takes_input(protocol, spec)
    }

    #[test]
    fn integer_inputs_have_a_lower_bound() {
        for protocol in ["ocpp1.6", "ocpp2.0.1", "ocpp2.1"] {
            for action in protocol_actions(protocol).unwrap().csms_actions {
                for field in action.fields {
                    let min = match (action.name, field.name, field.ty) {
                        ("AFRRSignal", "signal", _) => Some(i32::MIN),
                        (_, _, FieldType::Integer) => Some(0),
                        _ => None,
                    };
                    assert_eq!(field.min, min, "{protocol} {}.{}", action.name, field.name);
                }
            }
        }
    }

    #[test]
    fn actions_with_fields_are_forms() {
        assert_eq!(input("ocpp1.6", "Reset"), ActionInput::Form);
        assert_eq!(input("ocpp2.1", "UsePriorityCharging"), ActionInput::Form);
    }

    #[test]
    fn raw_and_no_input_actions() {
        assert_eq!(input("ocpp2.1", "SetDERControl"), ActionInput::Form);
        assert_eq!(input("ocpp2.1", "SetMonitoringBase"), ActionInput::Raw);
        assert_eq!(
            input("ocpp2.1", "GetPeriodicEventStream"),
            ActionInput::None
        );
        assert_eq!(input("ocpp1.6", "ClearCache"), ActionInput::None);
    }

    #[test]
    fn unknown_protocol_or_action_is_raw() {
        let spec = ActionSpec {
            name: "NoSuchAction",
            group: ActionGroup::Core,
            title: "",
            summary: "",
            fields: &[],
        };
        assert_eq!(takes_input("ocpp1.6", &spec), ActionInput::Raw);
        assert_eq!(takes_input("ocpp9.9", &spec), ActionInput::Raw);
    }

    #[test]
    fn typed_action_without_fields_takes_no_input() {
        let spec = ActionSpec {
            name: "GetBaseReport",
            group: ActionGroup::Core,
            title: "",
            summary: "",
            fields: &[],
        };
        assert_eq!(takes_input("ocpp2.0.1", &spec), ActionInput::None);
    }
}
