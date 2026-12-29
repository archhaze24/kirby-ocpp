//! Renew a V2G certificate for each SECC in a station's inventory.

use std::collections::BTreeMap;

use kirby_csms_core::Protocol;
use kirby_ocpp_core::ocpp::v2::types::AttributeType;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Runner, inventory::ReportParts};

const MAX_TARGETS: usize = 256;

#[derive(Default)]
struct Inventory {
    parts: ReportParts,
    ids: BTreeMap<Option<i32>, String>,
}

impl Inventory {
    /// Require every part, including parts that contain no SECC ID.
    fn append(&mut self, payload: Value) -> Result<bool, String> {
        let (done, rows) = self.parts.push(payload)?;
        for data in rows {
            if !data.component.name.eq_ignore_ascii_case("ISO15118Ctrlr")
                || !data.variable.name.eq_ignore_ascii_case("SeccId")
            {
                continue;
            }
            let evse = data.component.evse.map(|target| target.id);
            for attr in data.variable_attribute {
                if attr.kind.is_some_and(|kind| kind != AttributeType::Actual) {
                    continue;
                }
                let Some(id) = attr.value.filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                if id.chars().count() > 255 || evse.is_some_and(|id| id <= 0) {
                    return Err("invalid SeccId or EVSE in NotifyReport".to_owned());
                }
                if let Some(old) = self.ids.insert(evse, id.clone())
                    && old != id
                {
                    return Err("the inventory lists different SECC IDs for one target".to_owned());
                }
                if self.ids.len() > MAX_TARGETS {
                    return Err(format!("the inventory exceeds {MAX_TARGETS} SECCs"));
                }
            }
        }
        Ok(done)
    }

    fn targets(self) -> Vec<(Option<i32>, Option<String>)> {
        if self.ids.is_empty() {
            return vec![(None, None)];
        }
        self.ids
            .into_iter()
            .map(|(evse, id)| (evse, Some(id)))
            .collect()
    }
}

impl Runner<'_> {
    pub(super) async fn renew_v2g_certificates(
        &mut self,
        station: &str,
        request_id: i32,
        end: Instant,
    ) -> Result<(), String> {
        let session = self
            .handle
            .connected_session(station)
            .ok_or("station disconnected")?;
        if self.protocol == Protocol::V16 || session.protocol_kind() != Some(self.protocol) {
            return Err("V2G certificate renewal needs a matching OCPP 2.x connection".to_owned());
        }
        if !self.handle.signs_certificates() || self.deferred.contains_key(station) {
            return Err(
                "V2G certificate renewal needs a signing CA and no pending batch".to_owned(),
            );
        }
        let mut position = self
            .accepted_command(
                &session,
                "GetBaseReport",
                json!({"requestId":request_id, "reportBase":"FullInventory"}),
                end,
            )
            .await?;
        let mut inventory = Inventory::default();
        loop {
            let part = self
                .later_call(
                    station,
                    position,
                    "NotifyReport",
                    &json!({"requestId":request_id}),
                    end,
                )
                .await?;
            position = self.matched_wire.ok_or("missing NotifyReport position")?;
            if inventory.append(part)? {
                break;
            }
        }
        for (evse, id) in inventory.targets() {
            let hold = self.handle.defer_signing(station)?;
            self.deferred.insert(station.to_owned(), hold);
            let mut trigger = json!({"requestedMessage":"SignV2GCertificate"});
            if let Some(evse) = evse {
                trigger["evse"] = json!({"id":evse});
            }
            let position = self
                .accepted_command(&session, "TriggerMessage", trigger, end)
                .await?;
            let payload = self
                .later_call(
                    station,
                    position,
                    "SignCertificate",
                    &json!({"certificateType":"V2GCertificate"}),
                    end,
                )
                .await?;
            self.check_v2g_request(station, &payload, id.as_deref(), end)
                .await
                .map_err(|e| evse.map_or_else(|| e.clone(), |n| format!("EVSE {n}: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(seq: i32, more: bool, rows: &Value) -> Value {
        json!({"requestId":12, "seqNo":seq, "tbc":more, "generatedAt":"2026-03-20T08:30:00Z",
            "reportData":rows})
    }

    fn secc(evse: i32, id: &str) -> Value {
        json!({"component":{"name":"ISO15118Ctrlr","evse":{"id":evse}},
            "variable":{"name":"SeccId"},
            "variableAttribute":[{"type":"Target","value":"other"},{"value":id}]})
    }

    #[test]
    fn every_reported_evse_has_its_own_expected_subject() {
        let mut inventory = Inventory::default();
        assert!(
            !inventory
                .append(report(0, true, &json!([secc(2, "B")])))
                .unwrap()
        );
        assert!(
            inventory
                .append(report(1, false, &json!([secc(1, "A")])))
                .unwrap()
        );
        assert_eq!(
            inventory.targets(),
            vec![(Some(1), Some("A".into())), (Some(2), Some("B".into()))]
        );
    }

    #[test]
    fn missing_secc_uses_one_unscoped_request_but_incomplete_reports_fail() {
        let mut inventory = Inventory::default();
        assert!(
            inventory
                .append(report(0, false, &json!([secc(2, "")])))
                .unwrap()
        );
        assert_eq!(inventory.targets(), vec![(None, None)]);
        assert!(
            Inventory::default()
                .append(report(2, false, &json!([secc(1, "A")])))
                .is_err()
        );
        assert!(
            Inventory::default()
                .append(report(0, false, &json!([secc(1, "A"), secc(1, "B")])))
                .is_err()
        );
    }
}
