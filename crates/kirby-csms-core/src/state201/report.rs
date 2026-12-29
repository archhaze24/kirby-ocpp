//! B07 and B08 inventories. The protocol does not guarantee that each part arrives.
//! Only successive parts of one request can contribute to the same set of rows.

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::frame::is_secret_variable;
use kirby_ocpp_core::ocpp::v2::messages::{NotifyReportRequest, ReportData, VariableAttribute};
use kirby_ocpp_core::ocpp::v2::types::WireEnum;
use serde::{Serialize, Serializer};
use std::sync::Arc;

/// Most variable attributes retained for the last report of a station.
pub const MAX_REPORT_ROWS: usize = 2_000;
const VALUE_BYTES: usize = 256;

/// One safe attribute of a device-model variable in a `NotifyReport`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReportRow {
    pub component: String,
    pub component_instance: Option<String>,
    pub evse: Option<i32>,
    pub connector: Option<i32>,
    pub variable: String,
    pub variable_instance: Option<String>,
    pub attribute: String,
    pub value: Option<String>,
    pub mutability: Option<String>,
    pub data_type: Option<String>,
    pub unit: Option<String>,
}

/// The last `NotifyReport`, including the preceding parts of the same request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportInfo {
    pub request_id: i32,
    pub seq_no: i32,
    /// Whether more parts follow.
    pub tbc: bool,
    /// Time the CSMS received the last part.
    pub at: DateTime<Utc>,
    /// Snapshots share the rows until the next part arrives.
    #[serde(serialize_with = "serialize_rows")]
    pub rows: Arc<Vec<ReportRow>>,
    /// The report exceeded the row limit or a field length limit.
    pub truncated: bool,
    /// The first part was missing or the sequence had a gap.
    pub incomplete: bool,
}

fn serialize_rows<S: Serializer>(rows: &[ReportRow], serializer: S) -> Result<S::Ok, S::Error> {
    rows.serialize(serializer)
}

/// Keep neither an oversized allocation nor a partial UTF-8 character.
fn bounded(value: &str, bytes: usize, truncated: &mut bool) -> String {
    if value.len() <= bytes {
        return value.to_owned();
    }
    *truncated = true;
    value
        .chars()
        .scan(0usize, |n, c| {
            *n += c.len_utf8();
            (*n <= bytes).then_some(c)
        })
        .collect()
}

fn row(data: &ReportData, attr: &VariableAttribute, truncated: &mut bool) -> ReportRow {
    let c = &data.component;
    let v = &data.variable;
    let ch = data.variable_characteristics.as_ref();
    let mutability = attr.mutability.as_ref().map(WireEnum::as_str);
    let mut short = |text: &str| bounded(text, 64, truncated);
    ReportRow {
        component: short(&c.name),
        component_instance: c.instance.as_deref().map(&mut short),
        evse: c.evse.as_ref().map(|e| e.id),
        connector: c.evse.as_ref().and_then(|e| e.connector_id),
        variable: short(&v.name),
        variable_instance: v.instance.as_deref().map(&mut short),
        attribute: short(attr.kind.as_ref().map_or("Actual", WireEnum::as_str)),
        mutability: mutability.map(&mut short),
        data_type: ch.map(|info| short(info.data_type.as_str())),
        unit: ch.and_then(|info| info.unit.as_deref()).map(&mut short),
        value: attr
            .value
            .as_deref()
            .filter(|_| !mutability.is_some_and(|s| s.trim().eq_ignore_ascii_case("WriteOnly")))
            .map(|s| bounded(s, VALUE_BYTES, truncated)),
    }
}

/// A bounded copy extracted before locking the station state. Custom data never enters it.
pub(crate) struct Part {
    request_id: i32,
    seq_no: i32,
    tbc: bool,
    truncated: bool,
    rows: Vec<ReportRow>,
}

impl Part {
    pub(super) fn read(req: &NotifyReportRequest) -> Self {
        let mut rows = Vec::new();
        let mut truncated = false;
        'data: for data in req.report_data.iter().flatten() {
            if is_secret_variable(&data.component.name, &data.variable.name) {
                continue;
            }
            for attr in &data.variable_attribute {
                if rows.len() == MAX_REPORT_ROWS {
                    truncated = true;
                    break 'data;
                }
                rows.push(row(data, attr, &mut truncated));
            }
        }
        Self {
            request_id: req.request_id,
            seq_no: req.seq_no,
            tbc: req.tbc.unwrap_or(false),
            truncated,
            rows,
        }
    }

    pub(super) fn fold(self, last: &mut Option<ReportInfo>, now: DateTime<Utc>, superseded: bool) {
        if !superseded
            && let Some(report) = last
            && self.seq_no > 0
            && report.tbc
            && report.request_id == self.request_id
            && report.seq_no.checked_add(1) == Some(self.seq_no)
        {
            let room = MAX_REPORT_ROWS.saturating_sub(report.rows.len());
            report.truncated |= self.truncated || self.rows.len() > room;
            if room > 0 && !self.rows.is_empty() {
                Arc::make_mut(&mut report.rows).extend(self.rows.into_iter().take(room));
            }
            report.seq_no = self.seq_no;
            report.tbc = self.tbc;
            report.at = now;
            return;
        }
        *last = Some(ReportInfo {
            request_id: self.request_id,
            seq_no: self.seq_no,
            tbc: self.tbc,
            at: now,
            rows: Arc::new(self.rows),
            truncated: self.truncated,
            incomplete: self.seq_no != 0,
        });
    }
}
