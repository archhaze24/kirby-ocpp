//! Device model selectors for GetReport.

use std::collections::{BTreeMap, BTreeSet};

use kirby_csms_core::ConnectedSession;
use kirby_ocpp_core::ocpp::v2::messages::{
    DataType, GetVariableData, GetVariableStatus, GetVariablesResponse, Mutability, ReportBase,
    ReportData, VariableAttribute,
};
use kirby_ocpp_core::ocpp::v2::types::{AttributeType, Component, Variable, WireEnum};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Query, Runner};
use crate::script::sanitize_call;

const MAX_VARIABLES: usize = 32_768;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CustomReport {
    Enabled,
    ItemLimits,
    GetReportLimit,
    EvseAvailability,
}

impl CustomReport {
    pub(super) fn request(self, id: i32) -> Value {
        let (component, variable) = match self {
            Self::Enabled => return json!({"requestId":id, "componentCriteria":["Enabled"]}),
            Self::ItemLimits => ("DeviceDataCtrlr", json!({"name":"ItemsPerMessage"})),
            Self::GetReportLimit => (
                "DeviceDataCtrlr",
                json!({"name":"ItemsPerMessage","instance":"GetReport"}),
            ),
            Self::EvseAvailability => ("EVSE", json!({"name":"AvailabilityState"})),
        };
        json!({"requestId":id,"componentVariable":[{
            "component":{"name":component},"variable":variable
        }]})
    }
}

fn actual(row: &ReportData, kind: DataType) -> Result<&VariableAttribute, String> {
    if row.variable_characteristics.as_ref().map(|m| m.data_type) != Some(kind) {
        return Err(format!("expected dataType {}", kind.as_str()));
    }
    let [attr] = row.variable_attribute.as_slice() else {
        return Err("expected only an Actual attribute".to_owned());
    };
    if attr.kind.unwrap_or(AttributeType::Actual) != AttributeType::Actual {
        return Err("expected an Actual attribute".to_owned());
    }
    Ok(attr)
}

fn read_only(row: &ReportData, kind: DataType) -> Result<&str, String> {
    let attr = actual(row, kind)?;
    if attr.mutability != Some(Mutability::ReadOnly) {
        return Err("expected a ReadOnly attribute".to_owned());
    }
    attr.value
        .as_deref()
        .ok_or_else(|| "missing Actual value".to_owned())
}

fn availability(row: &ReportData, count: i32, seen: &mut BTreeSet<i32>) -> Result<(), String> {
    let evse = row.component.evse.as_ref().ok_or("missing EVSE ID")?;
    // An EVSE can have a component instance name. Its ID identifies it across parts.
    if !row.component.name.eq_ignore_ascii_case("EVSE")
        || evse.connector_id.is_some()
        || !row.variable.name.eq_ignore_ascii_case("AvailabilityState")
        || row
            .variable
            .instance
            .as_deref()
            .is_some_and(|s| !s.is_empty())
    {
        return Err("expected only EVSE.AvailabilityState".to_owned());
    }
    if !(1..=count).contains(&evse.id) {
        return Err(format!("EVSE {} outside 1..={count}", evse.id));
    }
    if !seen.insert(evse.id) {
        return Err(format!("duplicate AvailabilityState for EVSE {}", evse.id));
    }
    let value = read_only(row, DataType::OptionList)?;
    let listed = row
        .variable_characteristics
        .as_ref()
        .and_then(|m| m.values_list.as_deref())
        .is_some_and(|list| list.split(',').any(|v| v.trim() == value));
    if !listed
        || !matches!(
            value,
            "Available" | "Occupied" | "Reserved" | "Unavailable" | "Faulted"
        )
    {
        return Err("invalid AvailabilityState or value outside valuesList".to_owned());
    }
    Ok(())
}

fn is_limit(row: &ReportData) -> bool {
    row.component.name.eq_ignore_ascii_case("DeviceDataCtrlr")
        && row.component.evse.is_none()
        && row.component.instance.as_deref().is_none_or(str::is_empty)
        && row.variable.name.eq_ignore_ascii_case("ItemsPerMessage")
}

fn item_limit(row: &ReportData) -> Result<String, String> {
    if !is_limit(row) {
        return Err("expected only DeviceDataCtrlr.ItemsPerMessage".to_owned());
    }
    let instance = row
        .variable
        .instance
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 50)
        .ok_or("missing or invalid ItemsPerMessage instance")?;
    if !read_only(row, DataType::Integer)?
        .parse::<i32>()
        .is_ok_and(|v| v > 0)
    {
        return Err("ItemsPerMessage must be a positive integer".to_owned());
    }
    Ok(instance.to_ascii_lowercase())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag {
    On,
    Off,
    WriteOnly,
}

fn enabled(row: &ReportData) -> Result<Option<Flag>, String> {
    if !row.variable.name.eq_ignore_ascii_case("Enabled") {
        return Ok(None);
    }
    let attr = actual(row, DataType::Boolean)?;
    match (attr.mutability, attr.value.as_deref()) {
        (Some(Mutability::WriteOnly), None) => Ok(Some(Flag::WriteOnly)),
        (_, Some("true")) => Ok(Some(Flag::On)),
        (_, Some("false")) => Ok(Some(Flag::Off)),
        _ => Err("expected a boolean Enabled value".to_owned()),
    }
}

// Keep only the identity and the Enabled flags. A row can include large
// vendor extensions and values that must never appear in a later request.
type ComponentKey = (String, String, Option<(i32, Option<i32>)>);
type VariableKey = (String, String);

fn component_key(c: &Component) -> ComponentKey {
    (
        c.name.to_ascii_lowercase(),
        c.instance
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase(),
        c.evse.as_ref().map(|e| (e.id, e.connector_id)),
    )
}

fn variable_key(v: &Variable) -> VariableKey {
    (
        v.name.to_ascii_lowercase(),
        v.instance
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase(),
    )
}

#[derive(Default)]
struct Enabled {
    expected: BTreeMap<ComponentKey, BTreeMap<VariableKey, Option<Flag>>>,
    reads: Vec<(GetVariableData, Flag)>,
    count: usize,
}

impl Enabled {
    fn remember(&mut self, row: &ReportData) -> Result<(), String> {
        self.count += 1;
        if self.count > MAX_VARIABLES {
            return Err(format!("FullInventory exceeds {MAX_VARIABLES} variables"));
        }
        let c = &row.component;
        let v = &row.variable;
        for field in [
            Some(&c.name),
            c.instance.as_ref(),
            Some(&v.name),
            v.instance.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if field.chars().count() > 50 {
                return Err(
                    "component or variable name or instance exceeds 50 characters".to_owned(),
                );
            }
        }
        let entries = self.expected.entry(component_key(c)).or_default();
        if entries.insert(variable_key(v), enabled(row)?).is_some() {
            return Err("duplicate variable in FullInventory".to_owned());
        }
        Ok(())
    }

    fn select(&mut self) {
        // B08.FR.09 includes components that have no Enabled variable.
        self.expected.retain(|_, variables| {
            let mut selected = None;
            for ((_, instance), flag) in variables {
                if let Some(flag) = flag {
                    if instance.is_empty() {
                        return *flag != Flag::Off;
                    }
                    selected = Some(selected.unwrap_or(false) || *flag != Flag::Off);
                }
            }
            selected.unwrap_or(true)
        });
    }

    fn take(&mut self, row: &ReportData) -> Result<(), String> {
        let expected = self
            .expected
            .get_mut(&component_key(&row.component))
            .and_then(|vars| vars.remove(&variable_key(&row.variable)))
            .ok_or("unexpected or repeated variable in the Enabled report")?;
        if expected != enabled(row)? {
            return Err("Enabled differs from FullInventory".to_owned());
        }
        if let Some(flag) = expected {
            let mut component = row.component.clone();
            component.custom_data = None;
            if let Some(evse) = &mut component.evse {
                evse.custom_data = None;
            }
            let mut variable = row.variable.clone();
            variable.custom_data = None;
            let read = GetVariableData {
                component,
                variable,
                attribute_type: None,
                custom_data: None,
            };
            self.reads.push((read, flag));
        }
        Ok(())
    }

    fn complete(&self) -> Result<(), String> {
        for ((component, ..), variables) in &self.expected {
            if let Some(((variable, _), _)) = variables.first_key_value() {
                return Err(format!(
                    "missing {} in Enabled report",
                    sanitize_call(&format!("{component}.{variable}"))
                ));
            }
        }
        Ok(())
    }
}

impl Flag {
    fn expectation(self) -> (GetVariableStatus, Option<&'static str>) {
        match self {
            Self::WriteOnly => (GetVariableStatus::Rejected, None),
            Self::On => (GetVariableStatus::Accepted, Some("true")),
            Self::Off => (GetVariableStatus::Accepted, Some("false")),
        }
    }
}

impl Runner<'_> {
    async fn read_enabled(
        &mut self,
        session: &ConnectedSession,
        read: &GetVariableData,
        flag: Flag,
        end: Instant,
    ) -> Result<(), String> {
        let (status, value) = flag.expectation();
        let mut expected = json!({
            "component":read.component, "variable":read.variable,
            "attributeStatus":status
        });
        if let Some(value) = value {
            expected["attributeValue"] = json!(value);
        }
        self.evidence.expected = Some(expected);
        self.evidence.actual = None;
        let request = json!({"getVariableData":[read]});
        let (_, response) = self
            .command_reply(session, "GetVariables", request, None, end)
            .await?;
        let reply: GetVariablesResponse =
            serde_json::from_value(response).map_err(|_| "invalid GetVariables response")?;
        let [result] = reply.get_variable_result.as_slice() else {
            return Err("GetVariables must return exactly one result".to_owned());
        };
        if result.attribute_status != status
            || result.attribute_value.as_deref() != value
            || component_key(&result.component) != component_key(&read.component)
            || variable_key(&result.variable) != variable_key(&read.variable)
            || result.attribute_type.unwrap_or(AttributeType::Actual) != AttributeType::Actual
        {
            // An unrecognized result can contain a value for a different variable.
            let shown = match result.attribute_value.as_deref() {
                Some(v @ ("true" | "false")) => v,
                Some(_) => "invalid boolean",
                None => "no value",
            };
            self.evidence.actual = Some(format!(
                "{}.{} {} {shown}",
                sanitize_call(&result.component.name),
                sanitize_call(&result.variable.name),
                result.attribute_status.as_str()
            ));
            return Err(format!(
                "GetVariables disagrees with {}.Enabled",
                sanitize_call(&read.component.name)
            ));
        }
        Ok(())
    }

    pub(super) async fn check_custom(
        &mut self,
        session: &ConnectedSession,
        custom: CustomReport,
        id: i32,
        count: Option<i32>,
        end: Instant,
    ) -> Result<(), String> {
        // Keep the two request IDs distinct for every signed 32-bit input.
        let reference = id ^ 1;
        let full = Query::Base {
            base: ReportBase::FullInventory,
            core: false,
        };
        let query = Query::Custom(custom);
        match custom {
            CustomReport::Enabled => {
                let mut flags = Enabled::default();
                self.read_report(session, reference, full, end, |row| flags.remember(row))
                    .await?;
                flags.select();
                self.read_report(session, id, query, end, |row| flags.take(row))
                    .await?;
                flags.complete()?;
                // One variable per CALL also works with ItemsPerMessage equal to one.
                for (read, flag) in flags.reads {
                    self.read_enabled(session, &read, flag, end).await?;
                }
            }
            CustomReport::ItemLimits | CustomReport::GetReportLimit => {
                let mut limits = BTreeSet::new();
                if custom == CustomReport::ItemLimits {
                    self.read_report(session, reference, full, end, |row| {
                        if is_limit(row) && !limits.insert(item_limit(row)?) {
                            return Err(
                                "duplicate ItemsPerMessage instance in FullInventory".to_owned()
                            );
                        }
                        if limits.len() > MAX_VARIABLES {
                            return Err("too many ItemsPerMessage instances".to_owned());
                        }
                        Ok(())
                    })
                    .await?;
                    for name in ["GetReport", "GetVariables", "SetVariables"] {
                        if !limits.contains(&name.to_ascii_lowercase()) {
                            return Err(format!(
                                "missing ItemsPerMessage[{name}] in FullInventory"
                            ));
                        }
                    }
                } else {
                    limits.insert("getreport".to_owned());
                }
                self.read_report(session, id, query, end, |row| {
                    let instance = item_limit(row)?;
                    if !limits.remove(&instance) {
                        return Err(format!(
                            "unexpected or repeated ItemsPerMessage[{}] in GetReport",
                            sanitize_call(&instance)
                        ));
                    }
                    Ok(())
                })
                .await?;
                if let Some(instance) = limits.first() {
                    return Err(format!(
                        "missing ItemsPerMessage[{}]",
                        sanitize_call(instance)
                    ));
                }
            }
            CustomReport::EvseAvailability => {
                let count = count.ok_or("missing evse_count")?;
                let mut seen = BTreeSet::new();
                self.read_report(session, id, query, end, |row| {
                    availability(row, count, &mut seen)
                })
                .await?;
                for evse in 1..=count {
                    if !seen.contains(&evse) {
                        return Err(format!("missing AvailabilityState for EVSE {evse}"));
                    }
                }
            }
        }
        Ok(())
    }
}
