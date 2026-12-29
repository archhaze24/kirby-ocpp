//! Check every part of a station's base or custom report.

use std::collections::BTreeSet;

use kirby_csms_core::{ConnectedSession, MAX_CONNECTORS, Protocol};
use kirby_ocpp_core::ocpp::v2::messages::{
    DataType, Mutability, NotifyReportRequest, ReportBase, ReportData,
};
use kirby_ocpp_core::ocpp::v2::types::AttributeType;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use tokio::time::Instant;

use self::core::CoreInventory;
use self::custom::CustomReport;
use super::{Runner, StepInteger, default_wait_station_ms, step_integer};

mod core;
mod custom;
#[cfg(test)]
mod tests;

const MAX_PARTS: i32 = 4096;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub(super) station: String,
    #[serde(deserialize_with = "request_id")]
    request_id: StepInteger<i32>,
    report_base: Option<ReportBase>,
    custom_report: Option<CustomReport>,
    #[serde(default, deserialize_with = "evse_count")]
    evse_count: Option<StepInteger<i32>>,
    #[serde(default)]
    core: bool,
    #[serde(default)]
    network_slot: Option<NetworkSlot>,
    #[serde(default = "default_wait_station_ms")]
    pub(super) timeout_ms: u64,
}

fn evse_count<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StepInteger<i32>>, D::Error> {
    step_integer(
        deserializer,
        "`evse_count` must be a positive integer or a variable reference",
    )
    .map(Some)
}

fn check_count(count: i32) -> Result<i32, String> {
    if !usize::try_from(count).is_ok_and(|n| (1..=MAX_CONNECTORS).contains(&n)) {
        return Err(format!(
            "`evse_count` must be between 1 and {MAX_CONNECTORS}"
        ));
    }
    Ok(count)
}

fn request_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<StepInteger<i32>, D::Error> {
    step_integer(
        deserializer,
        "`request_id` must be a signed 32-bit integer or a variable reference",
    )
}

impl Check {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.station.trim().is_empty() {
            return Err("`station` must not be empty".to_owned());
        }
        if self.report_base.is_some() == self.custom_report.is_some() {
            return Err("choose exactly one of report_base and custom_report".to_owned());
        }
        match (self.custom_report, &self.evse_count) {
            (Some(CustomReport::EvseAvailability), Some(StepInteger::Literal(count))) => {
                check_count(*count)?;
            }
            (Some(CustomReport::EvseAvailability), None) => {
                return Err("evse_availability requires evse_count".to_owned());
            }
            (Some(CustomReport::EvseAvailability), _) | (_, None) => {}
            (_, Some(_)) => return Err("evse_count requires evse_availability".to_owned()),
        }
        if (self.core || self.network_slot.is_some())
            && self.report_base != Some(ReportBase::FullInventory)
        {
            return Err("core and network_slot checks require FullInventory".to_owned());
        }
        if self.core && self.network_slot.is_some() {
            return Err("choose either core or network_slot for the inventory".to_owned());
        }
        if let Some(slot) = &self.network_slot
            && (slot.message_timeout == 0 || slot.identity.is_empty() || slot.url.is_empty())
        {
            return Err(
                "network_slot needs a URL, an identity and a positive message_timeout".to_owned(),
            );
        }
        Ok(())
    }
}

fn resolve(runner: &Runner<'_>, field: &str, number: &StepInteger<i32>) -> Result<i32, String> {
    let name = match number {
        StepInteger::Literal(id) => return Ok(*id),
        StepInteger::Var(name) => name,
    };
    let value = runner
        .vars
        .get(name)
        .ok_or_else(|| format!("unknown variable `{name}` for {field}"))?;
    match value {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_i64().and_then(|v| i32::try_from(v).ok()),
        _ => None,
    }
    .ok_or_else(|| format!("variable `{name}` for {field} must be a signed 32-bit integer"))
}

/// A profile 2 slot written by the test. The password must never appear in a report.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkSlot {
    slot: u32,
    url: String,
    identity: String,
    message_timeout: u32,
}

impl NetworkSlot {
    fn verify(&self, row: &ReportData) -> Result<(), String> {
        if row.component.evse.is_some()
            || !row
                .component
                .name
                .eq_ignore_ascii_case("NetworkConfiguration")
            || row
                .component
                .instance
                .as_deref()
                .and_then(|s| s.parse().ok())
                != Some(self.slot)
            || row
                .variable
                .instance
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        {
            return Ok(());
        }
        let timeout = self.message_timeout.to_string();
        let fields = [
            ("OcppCsmsUrl", self.url.as_str()),
            ("OcppInterface", "Any"),
            ("OcppTransport", "JSON"),
            ("OcppVersion", "OCPP21"),
            ("MessageTimeout", timeout.as_str()),
            ("SecurityProfile", "2"),
            ("Identity", self.identity.as_str()),
            ("ApnEnabled", "false"),
            ("VpnEnabled", "false"),
        ];
        for (name, value) in fields {
            if row.variable.name.eq_ignore_ascii_case(name) {
                let actual = row.variable_attribute.iter().find(|attr| {
                    attr.kind.unwrap_or(AttributeType::Actual) == AttributeType::Actual
                });
                if actual.and_then(|attr| attr.value.as_deref()) != Some(value) {
                    return Err(format!(
                        "slot {}: {name} differs from the saved profile",
                        self.slot
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ReportParts {
    next: i32,
}

impl ReportParts {
    pub(super) fn push(&mut self, payload: Value) -> Result<(bool, Vec<ReportData>), String> {
        let report: NotifyReportRequest =
            serde_json::from_value(payload).map_err(|_| "invalid NotifyReport payload")?;
        if self.next >= MAX_PARTS {
            return Err(format!("inventory exceeds {MAX_PARTS} parts"));
        }
        if report.seq_no != self.next {
            return Err(format!(
                "NotifyReport: expected seqNo {}, got {}",
                self.next, report.seq_no
            ));
        }
        self.next += 1;
        Ok((
            !report.tbc.unwrap_or(false),
            report.report_data.unwrap_or_default(),
        ))
    }
}

#[derive(Default)]
struct Inventory {
    model: CoreInventory,
    station_state: bool,
    evse_state: BTreeSet<u32>,
}

impl Inventory {
    fn observe(
        &mut self,
        check: &Check,
        slot: Option<&NetworkSlot>,
        row: &ReportData,
    ) -> Result<(), String> {
        if check.core {
            self.model.observe(row)?;
        }
        if let Some(slot) = slot {
            self.model.observe_network(row)?;
            slot.verify(row)?;
        }
        if check.report_base == Some(ReportBase::SummaryInventory)
            && row.variable.name.eq_ignore_ascii_case("AvailabilityState")
        {
            let component = &row.component;
            self.station_state |=
                component.name.eq_ignore_ascii_case("ChargingStation") && component.evse.is_none();
            if component.name.eq_ignore_ascii_case("EVSE")
                && let Some(evse) = &component.evse
                && evse.id > 0
                && evse.connector_id.is_none()
            {
                self.evse_state.insert(evse.id.unsigned_abs());
                if self.evse_state.len() > kirby_csms_core::MAX_CONNECTORS {
                    return Err("too many EVSEs in the summary".to_owned());
                }
            }
        }
        Ok(())
    }

    fn finish(self, check: &Check, protocol: Protocol, known: &[(u32, u32)]) -> Result<(), String> {
        if check.report_base == Some(ReportBase::SummaryInventory) {
            if !self.station_state || self.evse_state.is_empty() {
                return Err(
                    "SummaryInventory needs AvailabilityState for the station and an EVSE"
                        .to_owned(),
                );
            }
            for (evse, _) in known {
                if !self.evse_state.contains(evse) {
                    return Err(format!("missing AvailabilityState for EVSE {evse}"));
                }
            }
        }
        if check.core {
            self.model.require_known(known)?;
            self.model.finish(protocol)?;
        } else if let Some(slot) = &check.network_slot {
            self.model.require_network(protocol, Some(slot.slot))?;
        }
        Ok(())
    }
}

fn check_row(row: &ReportData, base: Option<ReportBase>, core: bool) -> Result<(), String> {
    let meta = row
        .variable_characteristics
        .as_ref()
        .ok_or("missing variableCharacteristics")?;
    let list = matches!(
        meta.data_type,
        DataType::OptionList | DataType::MemberList | DataType::SequenceList
    );
    let allowed = if list {
        let allowed = meta
            .values_list
            .as_deref()
            .ok_or("missing valuesList")?
            .split(',')
            .map(str::trim)
            .collect::<BTreeSet<_>>();
        if allowed.contains("") {
            return Err("valuesList has an empty entry".to_owned());
        }
        Some(allowed)
    } else {
        None
    };
    let mut writable = false;
    let mut kinds = Vec::new();
    if row.variable_attribute.is_empty() {
        return Err("missing variableAttribute".to_owned());
    }
    for attr in &row.variable_attribute {
        let kind = attr.kind.unwrap_or(AttributeType::Actual);
        if kinds.contains(&kind) {
            return Err("repeated attribute type".to_owned());
        }
        kinds.push(kind);
        let access = attr.mutability.unwrap_or(Mutability::ReadWrite);
        writable |= access != Mutability::ReadOnly;
        if access == Mutability::WriteOnly {
            if attr.value.is_some() {
                return Err("WriteOnly attribute must omit value".to_owned());
            }
            continue;
        }
        if !core {
            continue;
        }
        let Some(value) = attr.value.as_deref() else {
            if row.component.name.eq_ignore_ascii_case("EVSE")
                && row.variable.name.eq_ignore_ascii_case("Power")
            {
                continue;
            }
            return Err("readable attribute has no value".to_owned());
        };
        if let Some(allowed) = &allowed {
            let mut selected = BTreeSet::new();
            if meta.data_type == DataType::OptionList {
                if !allowed.contains(value) {
                    return Err("option is not in valuesList".to_owned());
                }
            } else if !value.is_empty()
                && value
                    .split(',')
                    .map(str::trim)
                    .any(|s| !allowed.contains(s) || !selected.insert(s))
            {
                return Err("selection repeats a value or is outside valuesList".to_owned());
            }
        }
    }
    if base == Some(ReportBase::ConfigurationInventory) && !writable {
        return Err("ConfigurationInventory contains a read-only variable".to_owned());
    }
    Ok(())
}

impl Runner<'_> {
    /// Count a connector only if it sent a status on this connection.
    fn current_connectors(&self, station: &str) -> Vec<(u32, u32)> {
        let Some(since) = self.handle.station(station).and_then(|s| s.connected_at) else {
            return Vec::new();
        };
        let Some(state) = self.handle.state(station).and_then(|s| s.v2) else {
            return Vec::new();
        };
        let mut known = Vec::new();
        for (evse, units) in state.evses {
            for (id, connector) in units.connectors {
                if connector.received_at >= since {
                    known.push((evse, id));
                }
            }
        }
        known
    }

    pub(super) async fn check_inventory(
        &mut self,
        check: &Check,
        end: Instant,
    ) -> Result<(), String> {
        let station = self.sub_str("station", &check.station)?;
        let session = self
            .handle
            .connected_session(&station)
            .ok_or("station disconnected")?;
        if self.protocol == Protocol::V16 || session.protocol_kind() != Some(self.protocol) {
            return Err("check_inventory needs a matching OCPP 2.x connection".to_owned());
        }
        let id = resolve(self, "request_id", &check.request_id)?;
        if let Some(custom) = check.custom_report {
            let count = check
                .evse_count
                .as_ref()
                .map(|n| check_count(resolve(self, "evse_count", n)?))
                .transpose()?;
            return self.check_custom(&session, custom, id, count, end).await;
        }
        let mut slot = check.network_slot.clone();
        if let Some(slot) = &mut slot {
            if self.protocol != Protocol::V21 {
                return Err("network_slot needs OCPP 2.1".to_owned());
            }
            slot.url = self.sub_str("url", &slot.url)?;
            slot.identity = self.sub_str("identity", &slot.identity)?;
        }
        let mut inventory = Inventory::default();
        let base = check.report_base.ok_or("missing report_base")?;
        let query = Query::Base {
            base,
            core: check.core,
        };
        self.read_report(&session, id, query, end, |row| {
            inventory.observe(check, slot.as_ref(), row)
        })
        .await?;
        let known = if check.core || base == ReportBase::SummaryInventory {
            self.current_connectors(&station)
        } else {
            Vec::new()
        };
        inventory.finish(check, self.protocol, &known)
    }

    async fn read_report(
        &mut self,
        session: &ConnectedSession,
        id: i32,
        query: Query,
        end: Instant,
        mut observe: impl FnMut(&ReportData) -> Result<(), String>,
    ) -> Result<(), String> {
        let (call, mut expected, base, core) = match query {
            Query::Base { base, core } => (
                "GetBaseReport",
                json!({"requestId":id, "reportBase":base}),
                Some(base),
                core,
            ),
            Query::Custom(custom) => ("GetReport", custom.request(id), None, false),
        };
        let mut position = self
            .accepted_command(session, call, expected.clone(), end)
            .await?;
        let mut parts = ReportParts::default();
        let mut count = 0_u64;
        let pattern = json!({"requestId":id});
        loop {
            expected["seqNo"] = json!(parts.next);
            self.evidence.expected = Some(expected.clone());
            self.evidence.actual = None;
            let payload = self
                .later_call(session.station(), position, "NotifyReport", &pattern, end)
                .await?;
            position = self.matched_wire.ok_or("missing NotifyReport position")?;
            let seq = payload
                .get("seqNo")
                .and_then(Value::as_i64)
                .map_or_else(|| "missing".to_owned(), |seq| seq.to_string());
            self.evidence.actual = Some(format!("NotifyReport seqNo {seq}"));
            let (done, rows) = parts.push(payload)?;
            for row in rows {
                count += 1;
                check_row(&row, base, core)
                    .and_then(|()| observe(&row))
                    .map_err(|error| {
                        let name = format!("{}.{}", row.component.name, row.variable.name);
                        format!(
                            "NotifyReport row {count} ({}): {error}",
                            super::sanitize_call(&name)
                        )
                    })?;
            }
            if done {
                self.evidence.actual =
                    Some(format!("NotifyReport seqNo {seq}, {count} rows checked"));
                if count == 0 {
                    return Err("inventory contains no reportData".to_owned());
                }
                return Ok(());
            }
        }
    }
}

enum Query {
    Base { base: ReportBase, core: bool },
    Custom(CustomReport),
}
