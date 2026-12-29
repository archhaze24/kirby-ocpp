//! The device-model side of the network profiles.
//!
//! * `OCPPCommCtrlr.NetworkConfigurationPriority` returns `Accepted` for removals on both
//!   versions and additions on 2.1 when the existing slots stay in order (B09.FR.20, FR.33).
//!   Other valid changes return `RebootRequired` (B10.FR.01).
//!   Every slot of the new list must be configured and valid, else `Rejected` with
//!   `InvalidNetworkConf` (B10.FR.02, B09.FR.33/34); a slot with a lower security profile
//!   than the one in use is `Rejected` with `NoSecurityDowngrade` (A05.FR.10).
//! * The OCPP 2.1 component `NetworkConfiguration`, instance `0`, `1` or `2` (the slot,
//!   B09.FR.08-15): `OcppCsmsUrl`, `OcppInterface`, `OcppTransport`, `OcppVersion`,
//!   `MessageTimeout`, `SecurityProfile`, `Identity` (read-write), `BasicAuthPassword`
//!   (write-only) and `VpnEnabled` and `ApnEnabled` (read-only `false`). A write to a slot
//!   in the priority list is `Rejected` with `PriorityNetworkConf` (FR.22), otherwise
//!   stored (FR.23); a `SecurityProfile` below the one in use is `Rejected` with
//!   `NoSecurityDowngrade` (FR.35). A slot is checked when it enters the priority list.

use super::{NetworkSlot, PRIORITY, SLOTS, identity_problem, parse_priority, url_has_credentials};
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{
    ComponentCriterion, ComponentVariable, DataType, GetVariableData, GetVariableResult,
    GetVariableStatus, Mutability, ReportBase, ReportData, SetVariableData, SetVariableResult,
    SetVariableStatus, VariableAttribute, VariableCharacteristics,
};
use crate::ocpp::v2::types::{AttributeType, Component, StatusInfo, Variable};
use crate::ocpp::v2::{MAX_PASSWORD_CHARS, MIN_PASSWORD_CHARS};
use crate::station2::actor::Station2Actor;
use crate::station2::device_model::check_basic_auth_password;
use crate::station2::handlers::device_model::answer_set;

/// The component of the slots (OCPP 2.1).
pub(crate) const COMPONENT: &str = "NetworkConfiguration";

const INTERFACES: &str = "Wired0,Wired1,Wired2,Wired3,Wireless0,Wireless1,Wireless2,Wireless3,Any";
const VERSIONS: &str = "OCPP12,OCPP15,OCPP16,OCPP20,OCPP201,OCPP21";

/// One variable of `NetworkConfiguration`.
#[derive(Debug, Clone, Copy)]
struct NetVar {
    name: &'static str,
    data_type: DataType,
    mutability: Mutability,
    values: Option<&'static str>,
    min: Option<i32>,
    max: Option<i32>,
}

const fn var(name: &'static str, data_type: DataType) -> NetVar {
    NetVar {
        name,
        data_type,
        mutability: Mutability::ReadWrite,
        values: None,
        min: None,
        max: None,
    }
}

/// The variables of each slot, in report order.
const VARS: [NetVar; 10] = [
    NetVar {
        max: Some(2000),
        ..var("OcppCsmsUrl", DataType::String)
    },
    NetVar {
        values: Some(INTERFACES),
        ..var("OcppInterface", DataType::OptionList)
    },
    NetVar {
        values: Some("JSON"),
        ..var("OcppTransport", DataType::OptionList)
    },
    NetVar {
        values: Some(VERSIONS),
        ..var("OcppVersion", DataType::OptionList)
    },
    NetVar {
        min: Some(1),
        ..var("MessageTimeout", DataType::Integer)
    },
    NetVar {
        min: Some(0),
        max: Some(3),
        ..var("SecurityProfile", DataType::Integer)
    },
    NetVar {
        max: Some(48),
        ..var("Identity", DataType::String)
    },
    NetVar {
        mutability: Mutability::WriteOnly,
        min: Some(MIN_PASSWORD_CHARS),
        max: Some(MAX_PASSWORD_CHARS),
        ..var("BasicAuthPassword", DataType::String)
    },
    NetVar {
        mutability: Mutability::ReadOnly,
        ..var("VpnEnabled", DataType::Boolean)
    },
    NetVar {
        mutability: Mutability::ReadOnly,
        ..var("ApnEnabled", DataType::Boolean)
    },
];

/// A refusal of a write: the reason code and the additional information.
type Refusal = (&'static str, String);

fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// The slot a `NetworkConfiguration` component addresses; `None` for anything else.
fn slot_of(component: &Component) -> Option<u8> {
    if component.evse.is_some() {
        return None;
    }
    non_empty(component.instance.as_ref())?
        .parse::<u8>()
        .ok()
        .filter(|slot| *slot < SLOTS)
}

/// A variable of the component by name; a variable instance never matches.
fn find_var(variable: &Variable) -> Option<&'static NetVar> {
    if non_empty(variable.instance.as_ref()).is_some() {
        return None;
    }
    VARS.iter().find(|spec| spec.name == variable.name)
}

/// The text of `spec` for `slot`; `None` for the write-only password.
fn read(spec: &NetVar, slot: &NetworkSlot) -> Option<String> {
    Some(match spec.name {
        "OcppCsmsUrl" => slot.url.clone(),
        "OcppInterface" => slot.ocpp_interface.clone(),
        "OcppTransport" => slot.ocpp_transport.clone(),
        "OcppVersion" => slot.ocpp_version.clone(),
        "MessageTimeout" => slot.message_timeout.to_string(),
        "SecurityProfile" => slot.security_profile.to_string(),
        "Identity" => slot.identity.clone().unwrap_or_default(),
        "VpnEnabled" | "ApnEnabled" => "false".to_owned(),
        _ => return None,
    })
}

/// Checks `text` against the type and limits of `spec`.
fn check(spec: &NetVar, text: &str) -> Result<(), Refusal> {
    match spec.data_type {
        DataType::OptionList => {
            if spec
                .values
                .is_some_and(|list| list.split(',').any(|member| member == text))
            {
                Ok(())
            } else {
                Err((
                    "InvalidValue",
                    "value is not in the list of allowed values".to_owned(),
                ))
            }
        }
        DataType::Integer => {
            let number: i64 = text
                .parse()
                .map_err(|_| ("InvalidValue", "expected an integer".to_owned()))?;
            let min = i64::from(spec.min.unwrap_or(i32::MIN));
            let max = i64::from(spec.max.unwrap_or(i32::MAX));
            if (min..=max).contains(&number) {
                Ok(())
            } else {
                Err((
                    "ValueOutOfRange",
                    format!("expected a value from {min} to {max}"),
                ))
            }
        }
        _ => {
            let max = spec.max.and_then(|max| usize::try_from(max).ok());
            if max.is_some_and(|max| text.chars().count() > max) {
                Err((
                    "ValueOutOfRange",
                    format!("expected at most {} characters", max.unwrap_or_default()),
                ))
            } else {
                Ok(())
            }
        }
    }
}

/// Whether `list` contains all `slots` in order, with gaps allowed.
fn contains_in_order(list: &[u8], slots: &[u8]) -> bool {
    let mut rest = list.iter();
    slots.iter().all(|slot| rest.any(|entry| entry == slot))
}

fn status_info(reason: &str, info: String) -> StatusInfo {
    StatusInfo {
        reason_code: reason.to_owned(),
        additional_info: Some(info),
        custom_data: None,
    }
}

impl Station2Actor {
    /// The answer to a `GetVariableData` for `NetworkConfiguration` (2.1), or `None` when
    /// the item is not about it.
    pub(in crate::station2) fn network_get_variable(
        &self,
        data: &GetVariableData,
    ) -> Option<GetVariableResult> {
        if self.protocol() != Protocol::V21 || data.component.name != COMPONENT {
            return None;
        }
        let kind = data.attribute_type.unwrap_or(AttributeType::Actual);
        let result = |status, value, info| GetVariableResult {
            attribute_status_info: info,
            attribute_status: status,
            attribute_type: Some(kind),
            attribute_value: value,
            component: data.component.clone(),
            variable: data.variable.clone(),
            custom_data: None,
        };
        let Some(slot) = slot_of(&data.component) else {
            return Some(result(GetVariableStatus::UnknownComponent, None, None));
        };
        let Some(spec) = find_var(&data.variable) else {
            return Some(result(GetVariableStatus::UnknownVariable, None, None));
        };
        if kind != AttributeType::Actual {
            return Some(result(
                GetVariableStatus::NotSupportedAttributeType,
                None,
                None,
            ));
        }
        Some(match read(spec, &self.network_slot_view(slot)) {
            Some(value) => result(GetVariableStatus::Accepted, Some(value), None),
            None => result(
                GetVariableStatus::Rejected,
                None,
                Some(status_info(
                    "WriteOnly",
                    "the variable is write-only".to_owned(),
                )),
            ),
        })
    }

    /// The answer to a `SetVariableData` about the network profiles, or `None` when the
    /// item is not about them.
    pub(in crate::station2) fn network_set_variable(
        &mut self,
        data: &SetVariableData,
    ) -> Option<SetVariableResult> {
        let result = |status, info: Option<Refusal>| SetVariableResult {
            attribute_type: Some(data.attribute_type.unwrap_or(AttributeType::Actual)),
            attribute_status: status,
            attribute_status_info: info.map(|(reason, text)| status_info(reason, text)),
            component: data.component.clone(),
            variable: data.variable.clone(),
            custom_data: None,
        };
        if data.component.name == super::OCPP_COMM
            && data.variable.name == PRIORITY
            && data.component.evse.is_none()
            && non_empty(data.component.instance.as_ref()).is_none()
            && non_empty(data.variable.instance.as_ref()).is_none()
            && data
                .attribute_type
                .is_none_or(|kind| kind == AttributeType::Actual)
        {
            return Some(self.network_set_priority_variable(data));
        }
        if self.protocol() != Protocol::V21 || data.component.name != COMPONENT {
            return None;
        }
        let Some(slot) = slot_of(&data.component) else {
            return Some(result(SetVariableStatus::UnknownComponent, None));
        };
        let Some(spec) = find_var(&data.variable) else {
            return Some(result(SetVariableStatus::UnknownVariable, None));
        };
        if data
            .attribute_type
            .is_some_and(|kind| kind != AttributeType::Actual)
        {
            return Some(result(SetVariableStatus::NotSupportedAttributeType, None));
        }
        Some(
            match self.network_write(slot, spec, &data.attribute_value) {
                Ok(()) => result(SetVariableStatus::Accepted, None),
                Err(refusal) => result(SetVariableStatus::Rejected, Some(refusal)),
            },
        )
    }

    /// Writes one variable of `slot` (B09.FR.22, FR.23, FR.35).
    fn network_write(&mut self, slot: u8, spec: &NetVar, text: &str) -> Result<(), Refusal> {
        if self.network_priority().contains(&slot) {
            return Err((
                "PriorityNetworkConf",
                format!("network profile {slot} is in {PRIORITY}; remove it first"),
            ));
        }
        if spec.mutability == Mutability::ReadOnly {
            return Err(("ReadOnly", "the variable is read-only".to_owned()));
        }
        if spec.name == "BasicAuthPassword" {
            check_basic_auth_password(text)?;
            self.network_materialize(slot);
            self.network_store_password(slot, Some(text.to_owned()));
            return Ok(());
        }
        check(spec, text)?;
        if spec.name == "SecurityProfile"
            && text
                .parse::<u8>()
                .is_ok_and(|profile| profile < self.state.security_profile)
        {
            return Err((
                "NoSecurityDowngrade",
                format!(
                    "security profile {text} is below the one in use ({})",
                    self.state.security_profile
                ),
            ));
        }
        if spec.name == "Identity"
            && !text.is_empty()
            && let Some(problem) = identity_problem(text)
        {
            return Err(("InvalidValue", problem.to_owned()));
        }
        // The state file and the snapshot keep the URL: credentials never go in, also not in
        // text that does not parse.
        if spec.name == "OcppCsmsUrl" && url_has_credentials(text) {
            return Err((
                "InvalidValue",
                "credentials go into Identity and BasicAuthPassword".to_owned(),
            ));
        }
        self.network_materialize(slot);
        let mut data = self.network_slot_view(slot);
        match spec.name {
            "OcppCsmsUrl" => text.clone_into(&mut data.url),
            "OcppInterface" => text.clone_into(&mut data.ocpp_interface),
            "OcppTransport" => text.clone_into(&mut data.ocpp_transport),
            "OcppVersion" => text.clone_into(&mut data.ocpp_version),
            "MessageTimeout" => data.message_timeout = text.parse().unwrap_or(1),
            "SecurityProfile" => data.security_profile = text.parse().unwrap_or(0),
            "Identity" => data.identity = (!text.is_empty()).then(|| text.to_owned()),
            _ => {}
        }
        self.network_store(slot, data);
        Ok(())
    }

    /// `SetVariables` of `NetworkConfigurationPriority` (B09.FR.20/33/34, B10.FR.01/02, A05.FR.10).
    fn network_set_priority_variable(&mut self, data: &SetVariableData) -> SetVariableResult {
        let old = self.network_priority();
        let new = parse_priority(&data.attribute_value);
        let refusal = new
            .iter()
            .find_map(|slot| self.network_entry_problem(*slot));
        if let Some((reason, info)) = refusal {
            return SetVariableResult {
                attribute_type: Some(data.attribute_type.unwrap_or(AttributeType::Actual)),
                attribute_status: SetVariableStatus::Rejected,
                attribute_status_info: Some(status_info(reason, info)),
                component: data.component.clone(),
                variable: data.variable.clone(),
                custom_data: None,
            };
        }
        // The list itself (members, duplicates, empty) is checked by the device model.
        let (mut result, applied) = answer_set(&mut self.dm, data);
        if applied.is_some() {
            self.mark_dirty();
            let removal = contains_in_order(&old, &new);
            let addition = self.protocol() == Protocol::V21 && contains_in_order(&new, &old);
            if !removal && !addition {
                result.attribute_status = SetVariableStatus::RebootRequired;
            }
        }
        result
    }

    /// Why `slot` cannot be in the priority list.
    fn network_entry_problem(&self, slot: u8) -> Option<Refusal> {
        if !self.network_configured(slot) {
            return Some((
                "InvalidNetworkConf",
                format!("network profile {slot} is not configured"),
            ));
        }
        let invalid = |problem| {
            (
                "InvalidNetworkConf",
                format!("network profile {slot}: {problem}"),
            )
        };
        if let Some(data) = self.network_written(slot)
            && let Some(problem) = self.network_slot_problem(data).or_else(|| {
                let own = self
                    .network
                    .passwords
                    .get(usize::from(slot))
                    .is_some_and(Option::is_some);
                self.network_password_problem(data.security_profile, own)
            })
        {
            return Some(invalid(problem));
        }
        // The command line slot can also upgrade the current connection.
        let profile = self.network_slot_view(slot).security_profile;
        if let Some(problem) = self.network_certificate_problem(profile) {
            return Some(invalid(problem));
        }
        (profile < self.state.security_profile).then(|| {
            (
                "NoSecurityDowngrade",
                format!(
                    "network profile {slot} has security profile {profile}, below the one in use ({})",
                    self.state.security_profile
                ),
            )
        })
    }

    // ---- reports ----------------------------------------------------------------------

    /// The `NetworkConfiguration` rows of a `GetBaseReport` (B09.FR.08).
    pub(in crate::station2) fn network_report_items(&self, base: ReportBase) -> Vec<ReportData> {
        if self.protocol() != Protocol::V21 || base == ReportBase::SummaryInventory {
            return Vec::new();
        }
        let mut items = Vec::new();
        for slot in 0..SLOTS {
            let data = self.network_slot_view(slot);
            for spec in VARS.iter().filter(|spec| {
                base == ReportBase::FullInventory || spec.mutability != Mutability::ReadOnly
            }) {
                items.push(report_item(slot, spec, &data));
            }
        }
        items
    }

    /// The `NetworkConfiguration` rows of a `GetReport` that match `criteria` (none of
    /// `Active`, `Available`, `Enabled` or `Problem` is a variable of the component, so
    /// only `Problem` excludes it) and one of `selectors`.
    pub(in crate::station2) fn network_report_items_for(
        &self,
        criteria: &[ComponentCriterion],
        selectors: &[ComponentVariable],
    ) -> Vec<ReportData> {
        if self.protocol() != Protocol::V21
            || (!criteria.is_empty()
                && criteria
                    .iter()
                    .all(|criterion| *criterion == ComponentCriterion::Problem))
        {
            return Vec::new();
        }
        let selected = |slot: u8, spec: &NetVar| {
            selectors.is_empty()
                || selectors.iter().any(|selector| {
                    let component = &selector.component;
                    component.name == COMPONENT
                        && component.evse.is_none()
                        && non_empty(component.instance.as_ref())
                            .is_none_or(|instance| instance == slot.to_string())
                        && selector.variable.as_ref().is_none_or(|variable| {
                            variable.name == spec.name
                                && non_empty(variable.instance.as_ref()).is_none()
                        })
                })
        };
        let mut items = Vec::new();
        for slot in 0..SLOTS {
            let data = self.network_slot_view(slot);
            for spec in VARS.iter().filter(|spec| selected(slot, spec)) {
                items.push(report_item(slot, spec, &data));
            }
        }
        items
    }
}

fn report_item(slot: u8, spec: &NetVar, data: &NetworkSlot) -> ReportData {
    ReportData {
        component: Component {
            name: COMPONENT.to_owned(),
            instance: Some(slot.to_string()),
            evse: None,
            custom_data: None,
        },
        variable: Variable {
            name: spec.name.to_owned(),
            instance: None,
            custom_data: None,
        },
        variable_attribute: vec![VariableAttribute {
            kind: Some(AttributeType::Actual),
            value: read(spec, data),
            mutability: Some(spec.mutability),
            persistent: Some(true),
            constant: Some(spec.mutability == Mutability::ReadOnly),
            custom_data: None,
        }],
        variable_characteristics: Some(VariableCharacteristics {
            unit: (spec.name == "MessageTimeout").then(|| "s".to_owned()),
            data_type: spec.data_type,
            min_limit: spec.min.map(f64::from),
            max_limit: spec.max.map(f64::from),
            values_list: spec.values.map(str::to_owned),
            supports_monitoring: false,
            custom_data: None,
        }),
        custom_data: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_can_have_gaps_but_must_stay_in_order() {
        assert!(contains_in_order(&[1, 0], &[1]));
        assert!(contains_in_order(&[1, 0], &[0]));
        assert!(contains_in_order(&[0, 1, 2], &[0, 2]));
        assert!(contains_in_order(&[0], &[0]));
        assert!(!contains_in_order(&[0, 1], &[1, 0]));
        assert!(!contains_in_order(&[0], &[1, 0]));
    }

    #[test]
    fn values_are_checked_by_type() {
        let find = |name| VARS.iter().find(|spec| spec.name == name).unwrap();
        assert!(check(find("OcppTransport"), "JSON").is_ok());
        assert!(check(find("OcppTransport"), "SOAP").is_err());
        assert!(check(find("SecurityProfile"), "4").is_err());
        assert!(check(find("MessageTimeout"), "0").is_err());
        assert!(check(find("OcppCsmsUrl"), &"u".repeat(2001)).is_err());
    }
}
