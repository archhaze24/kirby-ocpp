//! Required Core and Security variables in a FullInventory report.

use std::collections::{BTreeMap, BTreeSet};

use kirby_csms_core::{MAX_CONNECTORS, Protocol};
use kirby_ocpp_core::ocpp::v2::messages::DataType::{
    Boolean, DateTime, Decimal, Integer, MemberList, OptionList, SequenceList, String as Text,
};
use kirby_ocpp_core::ocpp::v2::messages::{DataType, Mutability, ReportData, VariableAttribute};
use kirby_ocpp_core::ocpp::v2::types::{AttributeType, WireEnum};

// Part 5, chapter 5 identifies the Core controllers. Part 2 defines their
// variables, except for the WebSocket settings in Part 4, chapter 8.
type Field = (
    &'static str,
    &'static str,
    &'static str,
    DataType,
    Option<Mutability>,
);
const RO: Option<Mutability> = Some(Mutability::ReadOnly);
const RW: Option<Mutability> = Some(Mutability::ReadWrite);
const WO: Option<Mutability> = Some(Mutability::WriteOnly);
const READABLE: Option<Mutability> = None;
const COMM: &str = "OCPPCommCtrlr";
const DEVICE: &str = "DeviceDataCtrlr";
const LOCAL: &str = "LocalAuthListCtrlr";
const NETWORK: &str = "NetworkConfiguration";
const SAMPLED: &str = "SampledDataCtrlr";
const EVENT: &str = "TransactionEvent";

const STATION: &[Field] = &[
    (COMM, "ActiveNetworkProfile", "", Integer, RO),
    (COMM, "MessageTimeout", "Default", Integer, RO),
    (COMM, "FileTransferProtocols", "", MemberList, RO),
    (COMM, "NetworkConfigurationPriority", "", SequenceList, RW),
    (COMM, "NetworkProfileConnectionAttempts", "", Integer, RW),
    (COMM, "OfflineThreshold", "", Integer, RW),
    (COMM, "MessageAttempts", EVENT, Integer, RW),
    (COMM, "MessageAttemptInterval", EVENT, Integer, RW),
    (COMM, "UnlockOnEVSideDisconnect", "", Boolean, READABLE),
    (COMM, "ResetRetries", "", Integer, RW),
    (COMM, "RetryBackOffRepeatTimes", "", Integer, RW),
    (COMM, "RetryBackOffRandomRange", "", Integer, RW),
    (COMM, "RetryBackOffWaitMinimum", "", Integer, RW),
    (COMM, "WebSocketPingInterval", "", Integer, RW),
    (DEVICE, "ItemsPerMessage", "GetReport", Integer, RO),
    (DEVICE, "ItemsPerMessage", "GetVariables", Integer, RO),
    (DEVICE, "ItemsPerMessage", "SetVariables", Integer, RO),
    (DEVICE, "BytesPerMessage", "GetReport", Integer, RO),
    (DEVICE, "BytesPerMessage", "GetVariables", Integer, RO),
    (DEVICE, "BytesPerMessage", "SetVariables", Integer, RO),
    ("ClockCtrlr", "DateTime", "", DateTime, RO),
    ("ClockCtrlr", "TimeSource", "", SequenceList, RW),
    ("SecurityCtrlr", "OrganizationName", "", Text, RW),
    ("SecurityCtrlr", "CertificateEntries", "", Integer, RO),
    ("SecurityCtrlr", "SecurityProfile", "", Integer, RO),
    ("AuthCtrlr", "AuthorizeRemoteStart", "", Boolean, READABLE),
    ("AuthCtrlr", "LocalAuthorizeOffline", "", Boolean, RW),
    ("AuthCtrlr", "LocalPreAuthorize", "", Boolean, RW),
    ("AuthCtrlr", "SupportedIdTokenTypes", "", MemberList, RO),
    ("TxCtrlr", "EVConnectionTimeOut", "", Integer, RW),
    ("TxCtrlr", "StopTxOnEVSideDisconnect", "", Boolean, READABLE),
    ("TxCtrlr", "StopTxOnInvalidId", "", Boolean, RW),
    ("TxCtrlr", "TxStartPoint", "", MemberList, READABLE),
    ("TxCtrlr", "TxStopPoint", "", MemberList, READABLE),
    (SAMPLED, "TxStartedMeasurands", "", MemberList, RW),
    (SAMPLED, "TxUpdatedMeasurands", "", MemberList, RW),
    (SAMPLED, "TxEndedMeasurands", "", MemberList, RW),
    (SAMPLED, "TxUpdatedInterval", "", Integer, RW),
    (SAMPLED, "TxEndedInterval", "", Integer, RW),
    ("AlignedDataCtrlr", "Measurands", "", MemberList, RW),
    ("AlignedDataCtrlr", "Interval", "", Integer, RW),
    ("AlignedDataCtrlr", "TxEndedMeasurands", "", MemberList, RW),
    ("AlignedDataCtrlr", "TxEndedInterval", "", Integer, RW),
    (LOCAL, "Entries", "", Integer, RO),
    (LOCAL, "ItemsPerMessage", "", Integer, RO),
    (LOCAL, "BytesPerMessage", "", Integer, RO),
    // Part 2 permits omitting Available when other variables identify a component.
    ("ChargingStation", "AvailabilityState", "", OptionList, RO),
    ("ChargingStation", "SupplyPhases", "", Integer, RO),
];

const EVSE: &[Field] = &[
    ("EVSE", "AvailabilityState", "", OptionList, RO),
    ("EVSE", "SupplyPhases", "", Integer, RO),
    ("EVSE", "Power", "", Decimal, RO),
];

const CONNECTOR: &[Field] = &[
    ("Connector", "AvailabilityState", "", OptionList, RO),
    ("Connector", "SupplyPhases", "", Integer, RO),
    ("Connector", "ConnectorType", "", Text, RO),
];

const SLOT: &[Field] = &[
    (NETWORK, "OcppCsmsUrl", "", Text, READABLE),
    (NETWORK, "OcppInterface", "", OptionList, READABLE),
    (NETWORK, "OcppTransport", "", OptionList, READABLE),
    (NETWORK, "OcppVersion", "", OptionList, READABLE),
    (NETWORK, "MessageTimeout", "", Integer, READABLE),
    (NETWORK, "SecurityProfile", "", Integer, READABLE),
    (NETWORK, "Identity", "", Text, READABLE),
    (NETWORK, "VpnEnabled", "", Boolean, READABLE),
    (NETWORK, "ApnEnabled", "", Boolean, READABLE),
    (NETWORK, "BasicAuthPassword", "", Text, WO),
];

fn actual(data: &ReportData) -> Option<&VariableAttribute> {
    data.variable_attribute
        .iter()
        .find(|a| a.kind.unwrap_or(AttributeType::Actual) == AttributeType::Actual)
}

fn label((component, variable, instance, ..): Field) -> String {
    if instance.is_empty() {
        format!("{component}.{variable}")
    } else {
        format!("{component}.{variable}[{instance}]")
    }
}

// One flag per required field, independent of the number of report parts or
// vendor variables. No attribute values survive the check of a row.
struct Fields<const N: usize>([bool; N]);

impl<const N: usize> Default for Fields<N> {
    fn default() -> Self {
        Self([false; N])
    }
}

impl<const N: usize> Fields<N> {
    /// Returns true for a recognized variable and instance.
    fn observe(&mut self, fields: &[Field], data: &ReportData) -> Result<bool, String> {
        let instance = data.variable.instance.as_deref().unwrap_or_default();
        let Some((seen, &field)) =
            self.0
                .iter_mut()
                .zip(fields)
                .find(|(_, (component, variable, id, ..))| {
                    data.component.name.eq_ignore_ascii_case(component)
                        && data.variable.name.eq_ignore_ascii_case(variable)
                        && instance.eq_ignore_ascii_case(id)
                })
        else {
            return Ok(false);
        };
        let (_, name, _, kind, mutability) = field;
        let Some(meta) = &data.variable_characteristics else {
            return Err(format!("{} needs variableCharacteristics", label(field)));
        };
        if meta.data_type != kind {
            return Err(format!("{} needs dataType {}", label(field), kind.as_str()));
        }
        if matches!(name, "Power" | "CertificateEntries" | "Entries") && meta.max_limit.is_none() {
            return Err(format!("{} needs maxLimit", label(field)));
        }
        if let Some(attr) = actual(data) {
            let access = attr.mutability.unwrap_or(Mutability::ReadWrite);
            if let Some(required) = mutability {
                if access != required {
                    return Err(format!("{} must be {}", label(field), required.as_str()));
                }
            } else if access == Mutability::WriteOnly {
                return Err(format!("{} must be readable", label(field)));
            }
        } else if name != "Power" {
            return Err(format!("{} needs an Actual attribute", label(field)));
        }
        *seen = true;
        Ok(true)
    }

    fn require(&self, fields: &[Field], applies: impl Fn(Field) -> bool) -> Result<(), String> {
        for (&seen, &field) in self.0.iter().zip(fields) {
            if !seen && applies(field) {
                return Err(format!("missing {}", label(field)));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Slot {
    fields: Fields<{ SLOT.len() }>,
    writable: bool,
}

// Even one digit per slot needs a comma between slots in a 1,000-character valuesList.
const MAX_SLOTS: usize = 500;

#[derive(Default)]
pub(super) struct CoreInventory {
    station: Fields<{ STATION.len() }>,
    evses: BTreeMap<i32, Fields<{ EVSE.len() }>>,
    connectors: BTreeMap<(i32, i32), Fields<{ CONNECTOR.len() }>>,
    local_list: bool,
    advertised_slots: BTreeSet<u32>,
    slots: BTreeMap<u32, Slot>,
}

impl CoreInventory {
    pub(super) fn observe(&mut self, data: &ReportData) -> Result<(), String> {
        let component = &data.component;
        let instance = component.instance.as_deref().unwrap_or_default();
        if let Some(evse) = &component.evse {
            // Part 1 reserves zero for the main controller when the station reports.
            if evse.id == 0
                && evse.connector_id.is_none()
                && !component.name.eq_ignore_ascii_case("EVSE")
                && !component.name.eq_ignore_ascii_case("Connector")
            {
                return Ok(());
            }
            if evse.id <= 0 || evse.connector_id.is_some_and(|id| id <= 0) {
                return Err("device model EVSE and connector IDs must be positive".to_owned());
            }
            let fields = self.evses.entry(evse.id).or_default();
            if let Some(connector) = evse.connector_id {
                let port = self.connectors.entry((evse.id, connector)).or_default();
                if instance.is_empty() {
                    port.observe(CONNECTOR, data)?;
                }
            } else if instance.is_empty() {
                fields.observe(EVSE, data)?;
            }
            if self.evses.len() > MAX_CONNECTORS || self.connectors.len() > MAX_CONNECTORS {
                return Err(format!(
                    "inventory exceeds {MAX_CONNECTORS} EVSEs or connectors"
                ));
            }
            return Ok(());
        }
        self.observe_unscoped(data, instance)
    }

    fn observe_unscoped(&mut self, data: &ReportData, instance: &str) -> Result<(), String> {
        if data.component.name.eq_ignore_ascii_case(NETWORK) {
            let id = instance
                .parse()
                .map_err(|_| "invalid NetworkConfiguration slot")?;
            let slot = self.slots.entry(id).or_default();
            if slot.fields.observe(SLOT, data)? {
                slot.writable |= actual(data).is_some_and(|a| {
                    a.mutability.unwrap_or(Mutability::ReadWrite) == Mutability::ReadWrite
                });
            }
            if self.slots.len() > MAX_SLOTS {
                return Err(format!("inventory exceeds {MAX_SLOTS} network slots"));
            }
        } else if instance.is_empty() {
            self.station.observe(STATION, data)?;
            if data.variable.instance.as_deref().is_none_or(str::is_empty) {
                self.observe_controls(data)?;
            }
        }
        Ok(())
    }

    pub(super) fn observe_network(&mut self, data: &ReportData) -> Result<(), String> {
        if data.component.evse.is_some() {
            return Ok(());
        }
        let instance = data.component.instance.as_deref().unwrap_or_default();
        if data.component.name.eq_ignore_ascii_case(NETWORK) {
            self.observe_unscoped(data, instance)?;
        } else if instance.is_empty() && data.variable.instance.as_deref().is_none_or(str::is_empty)
        {
            self.observe_controls(data)?;
        }
        Ok(())
    }

    fn observe_controls(&mut self, data: &ReportData) -> Result<(), String> {
        let component = &data.component.name;
        let name = &data.variable.name;
        if component.eq_ignore_ascii_case(LOCAL) && name.eq_ignore_ascii_case("Available") {
            self.local_list |= actual(data)
                .and_then(|a| a.value.as_deref())
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
        }
        if component.eq_ignore_ascii_case(COMM)
            && name.eq_ignore_ascii_case("NetworkConfigurationPriority")
        {
            let values = data
                .variable_characteristics
                .as_ref()
                .and_then(|meta| meta.values_list.as_deref())
                .ok_or("NetworkConfigurationPriority needs valuesList")?;
            for slot in values.split(',') {
                self.advertised_slots.insert(
                    slot.trim()
                        .parse()
                        .map_err(|_| "invalid slot in NetworkConfigurationPriority.valuesList")?,
                );
                if self.advertised_slots.len() > MAX_SLOTS {
                    return Err(format!("inventory exceeds {MAX_SLOTS} network slots"));
                }
            }
        }
        Ok(())
    }

    pub(super) fn require_known(&self, known: &[(u32, u32)]) -> Result<(), String> {
        for &(evse, id) in known {
            let pair = (
                i32::try_from(evse).unwrap_or(-1),
                i32::try_from(id).unwrap_or(-1),
            );
            if !self.connectors.contains_key(&pair) {
                return Err(format!(
                    "missing EVSE {evse}, connector {id} from StatusNotification"
                ));
            }
        }
        Ok(())
    }

    pub(super) fn finish(self, protocol: Protocol) -> Result<(), String> {
        self.require_station(protocol)?;
        self.require_network(protocol, None)
    }

    fn require_station(&self, protocol: Protocol) -> Result<(), String> {
        self.station.require(STATION, |(component, name, ..)| {
            (component != LOCAL || self.local_list)
                && (name != "SupportedIdTokenTypes" || protocol == Protocol::V21)
        })?;
        if self.evses.is_empty() {
            return Err("inventory has no EVSE".to_owned());
        }
        // Part 1, sections 7.1 and 7.2 number EVSEs and connectors from one without gaps.
        for (number, (&evse, fields)) in (1..).zip(&self.evses) {
            if evse != number {
                return Err(format!("missing EVSE {number}"));
            }
            fields
                .require(EVSE, |_| true)
                .map_err(|e| format!("EVSE {evse}: {e}"))?;
            if !self.connectors.contains_key(&(evse, 1)) {
                return Err(format!("EVSE {evse} is missing connector 1"));
            }
            let ports = self.connectors.range((evse, 1)..=(evse, i32::MAX));
            for (index, (&(_, connector), port)) in (1..).zip(ports) {
                if connector != index {
                    return Err(format!("EVSE {evse} is missing connector {index}"));
                }
                port.require(CONNECTOR, |_| true)
                    .map_err(|e| format!("EVSE {evse}, connector {connector}: {e}"))?;
            }
        }
        Ok(())
    }

    pub(super) fn require_network(
        mut self,
        protocol: Protocol,
        slot_id: Option<u32>,
    ) -> Result<(), String> {
        if let Some(id) = slot_id
            && !self.advertised_slots.contains(&id)
        {
            return Err(format!(
                "slot {id} is not in NetworkConfigurationPriority.valuesList"
            ));
        }
        // B09.FR.06 and B09.FR.08. All possible slots count, including inactive ones.
        if self.advertised_slots.len() < 2 {
            return Err(
                "NetworkConfigurationPriority needs at least two slots in valuesList".to_owned(),
            );
        }
        if protocol == Protocol::V21 {
            for id in self.advertised_slots {
                let slot = self
                    .slots
                    .remove(&id)
                    .ok_or_else(|| format!("missing NetworkConfiguration slot {id}"))?;
                slot.fields
                    .require(SLOT, |(_, name, ..)| {
                        name != "BasicAuthPassword" || slot.writable || slot_id.is_some()
                    })
                    .map_err(|e| format!("slot {id}: {e}"))?;
            }
            if let Some(id) = self.slots.keys().next() {
                return Err(format!(
                    "NetworkConfigurationPriority.valuesList omits slot {id}"
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirby_ocpp_core::ocpp::v2::types::Evse;
    use serde_json::json;

    fn row(component: &str, variable: &str, kind: &str) -> ReportData {
        serde_json::from_value(json!({
            "component": {"name": component},
            "variable": {"name": variable},
            "variableAttribute": [{"value": "private text"}],
            "variableCharacteristics": {"dataType": kind, "supportsMonitoring": false}
        }))
        .unwrap()
    }

    fn required((component, variable, instance, kind, access): Field) -> ReportData {
        let mut data = row(component, variable, kind.as_str());
        data.variable.instance = (!instance.is_empty()).then(|| instance.to_lowercase());
        data.variable_attribute[0].mutability = access;
        let meta = data.variable_characteristics.as_mut().unwrap();
        if matches!(variable, "Power" | "Entries" | "CertificateEntries") {
            meta.max_limit = Some(10.0);
        }
        if variable == "NetworkConfigurationPriority" {
            meta.values_list = Some("0,1".to_owned());
            data.variable_attribute[0].value = Some("1".to_owned());
        }
        data
    }

    fn station(protocol: Protocol) -> Vec<ReportData> {
        STATION
            .iter()
            .copied()
            .filter(|&(component, name, ..)| {
                component != LOCAL && (protocol == Protocol::V21 || name != "SupportedIdTokenTypes")
            })
            .map(required)
            .collect()
    }

    fn hardware(evse: i32, connector: Option<i32>) -> Vec<ReportData> {
        let fields = if connector.is_some() { CONNECTOR } else { EVSE };
        fields
            .iter()
            .copied()
            .map(|field| {
                let mut data = required(field);
                data.component.evse = Some(Evse {
                    id: evse,
                    connector_id: connector,
                    custom_data: None,
                });
                if field.1 == "Power" {
                    data.variable_attribute[0].value = None;
                }
                data
            })
            .collect()
    }

    fn slot(id: u32, writable: bool) -> Vec<ReportData> {
        SLOT.iter()
            .copied()
            .filter(|&(_, name, ..)| writable || name != "BasicAuthPassword")
            .map(|field| {
                let mut data = required(field);
                data.component.instance = Some(id.to_string());
                if !writable {
                    data.variable_attribute[0].mutability = RO;
                }
                if field.1 == "BasicAuthPassword" {
                    data.variable_attribute[0].value = None;
                }
                data
            })
            .collect()
    }

    fn complete(protocol: Protocol) -> Vec<ReportData> {
        let mut data = hardware(1, Some(1));
        if protocol == Protocol::V21 {
            data.extend(slot(0, false));
            data.extend(slot(1, true));
        }
        data.extend(station(protocol));
        data.extend(hardware(1, None));
        data
    }

    fn check(rows: &[ReportData], protocol: Protocol) -> Result<(), String> {
        let mut inventory = CoreInventory::default();
        for data in rows {
            inventory.observe(data)?;
        }
        inventory.finish(protocol)
    }

    #[test]
    fn a_partial_inventory_needs_the_controller_variables() {
        let mut inventory = CoreInventory::default();
        inventory
            .observe(&row("ClockCtrlr", "TimeSource", "SequenceList"))
            .unwrap();
        let error = inventory.finish(Protocol::V201).unwrap_err();
        assert!(error.contains("OCPPCommCtrlr"));
        assert!(!error.contains("private text"));
    }

    #[test]
    fn instantaneous_power_does_not_replace_the_evse_maximum() {
        let mut power = row("Evse", "Power", "decimal");
        power.component.evse = Some(serde_json::from_value(json!({"id": 2})).unwrap());
        let error = CoreInventory::default().observe(&power).unwrap_err();
        assert!(error.contains("maxLimit"));
        assert!(!error.contains("private text"));
    }

    #[test]
    fn a_complete_report_can_arrive_in_any_order_and_case() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut data = complete(protocol);
            data.extend(hardware(2, Some(2)));
            data.extend(hardware(2, None));
            data.extend(hardware(2, Some(1)));
            data.extend(hardware(1, Some(2)));
            for entry in &mut data {
                entry.component.name.make_ascii_lowercase();
                entry.variable.name.make_ascii_uppercase();
            }
            check(&data, protocol).unwrap();
            data.reverse();
            check(&data, protocol).unwrap();
        }
    }

    #[test]
    fn an_instance_cannot_cover_another_variable_or_slot() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut data = complete(protocol);
            for index in 0..data.len() {
                let removed = data.remove(index);
                let error = check(&data, protocol).unwrap_err();
                assert!(error.contains(&removed.variable.name), "{error}");
                data.insert(index, removed);
            }
        }
    }

    #[test]
    fn local_list_limits_apply_when_available_even_if_the_flag_arrives_last() {
        let mut data = complete(Protocol::V201);
        let mut available = row(LOCAL, "Available", "boolean");
        available.variable_attribute[0].value = Some("false".to_owned());
        data.push(available.clone());
        check(&data, Protocol::V201).unwrap();
        data.pop();
        available.variable_attribute[0].value = Some("true".to_owned());
        data.push(available.clone());
        assert!(
            check(&data, Protocol::V201)
                .unwrap_err()
                .contains("Entries")
        );
        data.pop();
        data.extend(
            STATION
                .iter()
                .copied()
                .filter(|field| field.0 == LOCAL)
                .map(required),
        );
        data.push(available);
        check(&data, Protocol::V201).unwrap();
    }

    #[test]
    fn a_slot_outside_the_active_priority_order_still_needs_its_own_rows() {
        let mut data = complete(Protocol::V21);
        data.retain(|d| d.component.instance.as_deref() != Some("0"));
        assert!(check(&data, Protocol::V21).unwrap_err().contains("slot 0"));
    }

    #[test]
    fn the_priority_enumeration_covers_every_slot() {
        let mut data = complete(Protocol::V21);
        data.extend(slot(2, false));
        assert!(check(&data, Protocol::V21).unwrap_err().contains("slot 2"));
    }

    #[test]
    fn required_fields_need_the_declared_type_access_and_attribute() {
        let mut clock = row("ClockCtrlr", "DateTime", "dateTime");
        let mut token_types = row("AuthCtrlr", "SupportedIdTokenTypes", "string");
        let mut secret = row(NETWORK, "BasicAuthPassword", "string");
        secret.component.instance = Some("1".to_owned());
        token_types.variable_attribute[0].mutability = RO;
        let mut target = row("TxCtrlr", "TxStartPoint", "MemberList");
        target.variable_attribute[0].kind = Some(AttributeType::Target);
        let mut inventory = CoreInventory::default();
        for (data, expected) in [
            (&clock, "ReadOnly"),
            (&token_types, "MemberList"),
            (&secret, "WriteOnly"),
            (&target, "Actual"),
        ] {
            let error = inventory.observe(data).unwrap_err();
            assert!(error.contains(expected) && !error.contains("private text"));
        }
        clock.variable_attribute[0].mutability = RO;
        inventory.observe(&clock).unwrap();
    }

    #[test]
    fn a_scoped_or_instanced_alias_cannot_fill_a_station_row() {
        let mut data = complete(Protocol::V201);
        data.retain(|row| row.variable.name != "LocalPreAuthorize");
        let mut other = row("AuthCtrlr", "LocalPreAuthorize", "boolean");
        other.component.evse = Some(Evse {
            id: 1,
            connector_id: None,
            custom_data: None,
        });
        data.push(other.clone());
        other.component.evse = None;
        other.variable.instance = Some("Other".to_owned());
        data.push(other);
        assert!(
            check(&data, Protocol::V201)
                .unwrap_err()
                .contains("LocalPreAuthorize")
        );
    }

    #[test]
    fn vendor_settings_do_not_make_a_read_only_network_slot_writable() {
        let mut data = complete(Protocol::V21);
        let mut extra = row(NETWORK, "VendorSetting", "boolean");
        extra.component.instance = Some("0".to_owned());
        data.push(extra);
        check(&data, Protocol::V21).unwrap();
    }

    #[test]
    fn missing_evse_and_connector_numbers_leave_holes_in_the_inventory() {
        for (evse, connector) in [(3, 1), (1, 3)] {
            let mut data = complete(Protocol::V201);
            if evse > 1 {
                data.extend(hardware(evse, None));
            }
            data.extend(hardware(evse, Some(connector)));
            let error = check(&data, Protocol::V201).unwrap_err();
            assert!(error.contains('2'), "{error}");
        }
    }

    #[test]
    fn a_main_controller_measurement_does_not_add_an_evse() {
        let mut data = complete(Protocol::V201);
        let mut meter = row("Meter", "SerialNumber", "string");
        meter.component.evse = Some(Evse {
            id: 0,
            connector_id: None,
            custom_data: None,
        });
        data.push(meter);
        check(&data, Protocol::V201).unwrap();
    }

    #[test]
    fn evses_and_connectors_must_have_matching_addresses() {
        let mut data = complete(Protocol::V201);
        data.extend(hardware(2, None));
        assert!(check(&data, Protocol::V201).unwrap_err().contains("EVSE 2"));
        data.extend(hardware(2, Some(1)));
        data.extend(hardware(1, Some(2)));
        data.retain(|entry| {
            !entry.component.evse.as_ref().is_some_and(|evse| {
                evse.id == 1
                    && evse.connector_id == Some(2)
                    && entry.variable.name == "SupplyPhases"
            })
        });
        let error = check(&data, Protocol::V201).unwrap_err();
        assert!(error.contains("connector 2") && error.contains("SupplyPhases"));
    }

    #[test]
    fn optional_components_cannot_bypass_the_address_limit() {
        let mut inventory = CoreInventory::default();
        let mut data = row("Meter", "SerialNumber", "string");
        for id in 1..=i32::try_from(MAX_CONNECTORS).unwrap() {
            data.component.evse = Some(Evse {
                id,
                connector_id: None,
                custom_data: None,
            });
            inventory.observe(&data).unwrap();
        }
        data.component.evse.as_mut().unwrap().id = i32::MAX;
        assert!(inventory.observe(&data).is_err());
    }
}
