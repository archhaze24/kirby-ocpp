//! Browse the latest NotifyReport parts from the OCPP 2.x station state.

use leptos::prelude::*;
use serde_json::Value;

use crate::api::StationDetail;
use crate::ui::{Empty, Time, place};
use crate::util::clean;

const ROW_LIMIT: usize = 2_000;
const PAGE_SIZE: usize = 20;

#[derive(Debug, PartialEq, Eq)]
struct Report {
    request: i64,
    sequence: i64,
    at: Option<String>,
    pending: bool,
    incomplete: bool,
    truncated: bool,
    /// Older servers return metadata alone.
    rows: Option<Vec<Row>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Row {
    index: usize,
    component: String,
    variable: String,
    attribute: String,
    location: Option<String>,
    value: String,
    summary_unit: Option<String>,
    details: Vec<(&'static str, String)>,
}

fn qualified(name: String, instance: Option<&str>) -> String {
    match instance {
        Some(instance) => format!("{name}[{instance}]"),
        None => name,
    }
}

impl Row {
    fn read(index: usize, row: &Value) -> Option<Self> {
        let text = |key: &str| row.get(key)?.as_str().map(clean);
        let component = text("component")?;
        let variable = row.get("variable")?.as_str()?;
        // Exclude credentials and write-only values from display and search.
        if [
            "AuthorizationKey",
            "BasicAuthPassword",
            "VpnPassword",
            "VpnKey",
            "ApnPassword",
            "SimPin",
            "SharedSecret",
        ]
        .iter()
        .any(|secret| variable.trim().eq_ignore_ascii_case(secret))
        {
            return None;
        }
        let id = |key: &str| u32::try_from(row.get(key)?.as_u64()?).ok();
        let evse = id("evse");
        let connector = id("connector");
        let location = (evse.is_some() || connector.is_some()).then(|| place(evse, connector));
        let mutability = row.get("mutability").and_then(Value::as_str);
        let unit = text("unit").filter(|s| !s.is_empty());
        let write_only = mutability.is_some_and(|m| m.trim().eq_ignore_ascii_case("WriteOnly"));
        let (value, summary_unit) = if write_only {
            ("Write only".to_owned(), None)
        } else {
            match text("value") {
                Some(s) if s.is_empty() => ("Empty string".to_owned(), None),
                Some(s) => (s, unit.clone()),
                None => ("No value".to_owned(), None),
            }
        };
        let component_instance = text("component_instance");
        let variable_instance = text("variable_instance");
        let component = qualified(component, component_instance.as_deref());
        let variable = qualified(clean(variable), variable_instance.as_deref());
        let details = [
            ("Component instance", component_instance),
            ("Variable instance", variable_instance),
            ("Mutability", mutability.map(clean)),
            ("Data type", text("data_type")),
            ("Unit", unit),
        ]
        .into_iter()
        .filter_map(|(label, value)| Some((label, value?)))
        .collect();
        Some(Self {
            index,
            component,
            variable,
            attribute: text("attribute")?,
            location,
            value,
            summary_unit,
            details,
        })
    }

    fn matches(&self, terms: &[&str]) -> bool {
        if terms.is_empty() {
            return true;
        }
        let mut fields = format!(
            "{} {} {} {} {}",
            self.component,
            self.variable,
            self.attribute,
            self.location.as_deref().unwrap_or_default(),
            self.value
        );
        for (_, value) in &self.details {
            fields.push(' ');
            fields.push_str(value);
        }
        let fields = fields.to_lowercase();
        terms.iter().all(|term| fields.contains(term))
    }
}

fn read(state: &Value) -> Option<Report> {
    let data = state.pointer("/v2/last_report")?;
    let rows = data.get("rows").and_then(Value::as_array);
    let flag = |key: &str| data.get(key).and_then(Value::as_bool) == Some(true);
    Some(Report {
        request: data.get("request_id")?.as_i64()?,
        sequence: data.get("seq_no")?.as_i64()?,
        at: data.get("at").and_then(Value::as_str).map(clean),
        pending: flag("tbc"),
        incomplete: flag("incomplete"),
        truncated: flag("truncated") || rows.is_some_and(|r| r.len() > ROW_LIMIT),
        rows: rows.map(|list| {
            list.iter()
                .take(ROW_LIMIT)
                .enumerate()
                .filter_map(|(index, row)| Row::read(index, row))
                .collect()
        }),
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Page {
    rows: Vec<Row>,
    start: usize,
    count: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Snapshot {
    report: Option<Report>,
    revision: u64,
}

impl Snapshot {
    fn update(previous: Option<&Self>, report: Option<Report>) -> Self {
        // A refresh may cover several parts. Only an unchanged report or an append
        // keeps the page and expanded rows, even if the request ID is reused.
        let revision = previous.map_or(0, |p| {
            let same = match (&p.report, &report) {
                (Some(old), Some(new)) => {
                    old == new
                        || (old.pending
                            && old.request == new.request
                            && old.sequence < new.sequence
                            && old.incomplete == new.incomplete
                            && old
                                .rows
                                .as_ref()
                                .zip(new.rows.as_ref())
                                .is_some_and(|(before, after)| after.starts_with(before)))
                }
                (None, None) => true,
                _ => false,
            };
            p.revision + u64::from(!same)
        });
        Self { report, revision }
    }

    fn page(&self, query: &str, position: (u64, usize)) -> Page {
        let start = if position.0 == self.revision {
            position.1
        } else {
            0
        };
        let rows = self.report.as_ref().and_then(|r| r.rows.as_deref());
        page(rows.unwrap_or_default(), query, start)
    }
}

fn page(rows: &[Row], query: &str, start: usize) -> Page {
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let matches: Vec<_> = rows.iter().filter(|row| row.matches(&terms)).collect();
    let count = matches.len();
    let start = if start < count { start } else { 0 };
    Page {
        rows: matches
            .into_iter()
            .skip(start)
            .take(PAGE_SIZE)
            .cloned()
            .collect(),
        start,
        count,
    }
}

fn report_row(row: Row) -> impl IntoView {
    view! {
        <details class="report-row">
            <summary>
                <span class="report-line">
                    <span>{row.component}{row.location.map(|location| view! {
                        <span class="muted">" · "{location}</span>
                    })}</span>
                    <span>{row.variable}" · "<span class="muted">{row.attribute}</span></span>
                    <span class="mono report-value">
                        {row.value.clone()}{row.summary_unit.map(|unit| format!(" {unit}"))}
                    </span>
                </span>
            </summary>
            <dl class="facts">
                <dt>"Value"</dt><dd class="mono">{row.value}</dd>
                {row.details.into_iter().map(|(label, value)| view! {
                    <dt>{label}</dt><dd>{value}</dd>
                }).collect_view()}
            </dl>
        </details>
    }
}

#[component]
pub(super) fn DeviceReport(detail: RwSignal<Option<StationDetail>>) -> impl IntoView {
    let snapshot = Memo::new(move |previous| {
        let report = detail.with(|detail| read(detail.as_ref()?.state.as_ref()?));
        Snapshot::update(previous, report)
    });
    let query = RwSignal::new(String::new());
    let position = RwSignal::new((0, 0));
    let current = Memo::new(move |_| snapshot.with(|s| s.page(&query.get(), position.get())));
    let go = move |start| position.set((snapshot.with_untracked(|s| s.revision), start));
    let empty = Memo::new(move |_| {
        snapshot.with(|s| match &s.report {
            None => Some("No device report yet. Open GetBaseReport in Commands to request one."),
            Some(r) => match &r.rows {
                None => Some("This server provides report metadata only."),
                Some(rows) if rows.is_empty() => Some("No variable attributes to display."),
                Some(_) => None,
            },
        })
    });
    view! {
        <div class="device-report">
            {move || snapshot.with(|s| s.report.as_ref().map(|r| view! {
                <p class="report-meta muted">
                    {format!("Request {} · Sequence {}", r.request, r.sequence)}
                    {r.at.clone().map(|ts| view! { " · "<Time ts=ts/> })}
                    {r.pending.then_some(" · More parts expected")}
                </p>
                {r.incomplete.then(|| view! { <p class="note">"Some report parts are missing."</p> })}
                {r.truncated.then(|| view! { <p class="note">"Some report rows or values were truncated."</p> })}
            }))}
            {move || empty.get().map(|text| view! { <Empty>{text}</Empty> })}
            <Show when=move || empty.get().is_none()>
                <div class="toolbar">
                    <label class="field-inline grow">
                        <span>"Search report"</span>
                        <input class="input" type="search" autocomplete="off" maxlength="256"
                            placeholder="Component, variable, EVSE, value"
                            prop:value=move || query.get()
                            on:input=move |e| { go(0); query.set(event_target_value(&e)); }/>
                    </label>
                    <div class="report-page">
                        <span class="muted" aria-live="polite">
                            {move || current.with(|p| if p.count == 0 {
                                "No matching rows".to_owned()
                            } else {
                                format!("{} to {} of {}", p.start + 1, p.start + p.rows.len(), p.count)
                            })}
                        </span>
                        <Show when=move || current.with(|p| p.count > PAGE_SIZE)>
                            <button class="button small" type="button"
                                disabled=move || current.with(|p| p.start == 0)
                                on:click=move |_| go(current.with_untracked(|p| p.start.saturating_sub(PAGE_SIZE)))>
                                "Previous"
                            </button>
                            <button class="button small" type="button"
                                disabled=move || current.with(|p| p.start + p.rows.len() >= p.count)
                                on:click=move |_| go(current.with_untracked(|p| p.start + PAGE_SIZE))>
                                "Next"
                            </button>
                        </Show>
                    </div>
                </div>
                <For each=move || {
                    let revision = snapshot.with(|s| s.revision);
                    current.with(|p| p.rows.iter().cloned().map(|row| (revision, row)).collect::<Vec<_>>())
                } key=Clone::clone children=move |(_, row)| report_row(row)/>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with_rows(rows: Vec<Value>) -> Value {
        json!({"v2":{"last_report":{
            "request_id":7,"seq_no":2,"tbc":true,"at":"2026-01-01T00:00:00Z",
            "incomplete":true,"truncated":false,"rows":rows
        }}})
    }

    #[test]
    fn no_report_metadata_only_and_empty_reports_are_distinct() {
        assert!(read(&json!({"v2":null})).is_none());
        assert!(read(&json!({"v2":{"last_report":null}})).is_none());
        let legacy = read(&json!({"v2":{"last_report":{"request_id":1,"seq_no":0}}})).unwrap();
        assert_eq!(legacy.request, 1);
        assert_eq!(legacy.rows, None);
        assert_eq!(read(&with_rows(vec![])).unwrap().rows, Some(Vec::new()));
    }

    #[test]
    fn report_matches_qualifiers_attributes_and_values_across_fields() {
        let mut state = with_rows(vec![json!({
            "component":"Connector", "component_instance":"L2", "evse":4, "connector":2,
            "variable":"MaxCurrent", "variable_instance":"PhaseA", "attribute":"Actual",
            "value":"16", "mutability":"ReadOnly", "data_type":"decimal", "unit":"Amp"
        })]);
        state["v2"]["last_report"]["truncated"] = json!(true);
        let report = read(&state).unwrap();
        assert_eq!((report.request, report.sequence), (7, 2));
        assert!(report.pending && report.incomplete && report.truncated);
        assert_eq!(report.at.as_deref(), Some("2026-01-01T00:00:00Z"));
        let rows = report.rows.unwrap();
        let row = rows.first().unwrap();
        assert_eq!(row.component, "Connector[L2]");
        assert_eq!(row.variable, "MaxCurrent[PhaseA]");
        assert_eq!(row.value, "16");
        assert_eq!(row.summary_unit.as_deref(), Some("Amp"));
        let query = "EVSE 4 connector 2 phasea L2 16 ACTUAL ReadOnly decimal Amp maxCurrent";
        assert_eq!(page(&rows, query, 0).count, 1);
        assert_eq!(page(&rows, "maxcurrent 99", 0).count, 0);
        assert_eq!(page(&rows, "maxcurrent[phasea]", 0).count, 1);
    }

    #[test]
    fn report_pages_are_bounded_and_can_reset_after_a_refresh() {
        let row = json!({"component":"EVSE","variable":"Status","attribute":"Actual"});
        let report = read(&with_rows(vec![row; ROW_LIMIT + 1])).unwrap();
        assert!(report.truncated);
        let rows = report.rows.unwrap();
        let first = page(&rows, "", 0);
        assert_eq!(first.count, ROW_LIMIT);
        assert_eq!(first.rows.len(), PAGE_SIZE);
        let next = page(&rows, "", PAGE_SIZE);
        assert_eq!(next.rows.first().unwrap().index, PAGE_SIZE);
        assert_eq!(page(&first.rows, "", PAGE_SIZE).start, 0);
    }

    #[test]
    fn a_replacement_keeps_the_filter_but_cannot_restore_an_old_page() {
        let snapshot = |old: Option<&Snapshot>, request, sequence, len| {
            let mut rows =
                vec![json!({"component":"EVSE","variable":"Status","attribute":"Actual"}); len];
            rows.insert(
                0,
                json!({"component":"ClockCtrlr","variable":"Time","attribute":"Actual"}),
            );
            let mut state = with_rows(rows);
            state["v2"]["last_report"]["request_id"] = json!(request);
            state["v2"]["last_report"]["seq_no"] = json!(sequence);
            Snapshot::update(old, read(&state))
        };
        let original = snapshot(None, 7, 0, 40);
        let position = (original.revision, PAGE_SIZE);
        let unchanged = snapshot(Some(&original), 7, 0, 40);
        assert_eq!(unchanged.page("status", position).start, PAGE_SIZE);
        let appended = snapshot(Some(&unchanged), 7, 2, 45);
        assert_eq!(appended.page("status", position).start, PAGE_SIZE);
        let reused = snapshot(Some(&appended), 7, 0, 40);
        assert_eq!(reused.page("status", position).start, 0);
        let fresh = snapshot(Some(&original), 8, 0, 2);
        assert_eq!(fresh.page("status", position).start, 0);
        let grown = snapshot(Some(&fresh), 8, 1, 45);
        let shown = grown.page("status", position);
        assert_eq!(shown.count, 45);
        assert_eq!(shown.start, 0);
        let replaced = snapshot(Some(&original), 8, 0, 40);
        assert_eq!(replaced.page("status", position).start, 0);
    }

    #[test]
    fn report_search_skips_credentials_and_write_only_values() {
        let report = read(&with_rows(vec![
            json!({"component":"SecurityCtrlr","variable":"BasicAuthPassword","attribute":"Actual","value":"example"}),
            json!({"component":"NetworkConfiguration","variable":"SimPin","attribute":"Actual","value":"example"}),
            json!({"component":"Other","variable":"AUTHORIZATIONKEY","attribute":"Actual","value":"example"}),
            json!({"component":"Other","variable":"Sample","attribute":"Actual","value":"example","mutability":"WriteOnly ","unit":"W"}),
            json!({"component":"Other","variable":"Reading","attribute":"Target","value":"","unit":"W"}),
        ])).unwrap();
        let rows = report.rows.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.summary_unit.is_none()));
        assert_eq!(page(&rows, "example", 0).count, 0);
        assert_eq!(
            page(&rows, "sample", 0).rows.first().unwrap().value,
            "Write only"
        );
        assert_eq!(
            page(&rows, "reading", 0).rows.first().unwrap().value,
            "Empty string"
        );
    }
}
