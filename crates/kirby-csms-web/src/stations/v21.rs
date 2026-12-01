//! What an OCPP 2.x station reported to the CSMS: the last charging needs per EVSE
//! (`state.v2.ev_charging_needs`, 2.0.1 and 2.1) and, from `state.v2.v21`, the DER alarm in
//! force and the running DER controls, the open event streams, the settlements, the VAT number
//! checks and the battery swaps. The section is absent while every list is empty, so 1.6
//! stations never show it.

use leptos::prelude::*;
use serde_json::Value;

use crate::ui::{Section, Time, short_id};
use crate::util::clean;

/// The most rows one list shows; the CSMS keeps at most 16 settlements and VAT checks.
const LIST_CAP: usize = 32;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settlement {
    pub psp_ref: String,
    pub status: String,
    pub amount: f64,
    pub transaction_id: Option<String>,
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VatCheck {
    pub vat_number: String,
    pub evse: Option<i64>,
    /// `None` when the answer named no status.
    pub status: Option<String>,
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DerAlarm {
    pub control_type: String,
    pub fault: Option<String>,
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stream {
    pub id: i64,
    pub monitor: i64,
    pub interval: Option<i64>,
    pub values: Option<i64>,
    pub opened_at: Option<String>,
}

/// The last charging needs of one EVSE (`state.v2.ev_charging_needs`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EvNeeds {
    pub evse: i64,
    pub transfer: String,
    pub control_mode: Option<String>,
    pub departure: Option<String>,
    pub parameters: Option<String>,
    /// The CSMS answer; `None` while unanswered.
    pub status: Option<String>,
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SwapBattery {
    pub evse: i64,
    pub serial: String,
    pub soc: f64,
    pub soh: f64,
}

/// One `BatterySwap` event.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SwapEvent {
    pub event_type: String,
    pub request_id: i64,
    pub id_token: String,
    pub batteries: Vec<SwapBattery>,
    pub at: Option<String>,
}

/// What the station reported, newest first in the lists that grow.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reports {
    pub ev_needs: Vec<EvNeeds>,
    pub der_alarm: Option<DerAlarm>,
    pub der_running: Vec<String>,
    pub streams: Vec<Stream>,
    pub settlements: Vec<Settlement>,
    pub vat_checks: Vec<VatCheck>,
    pub battery_swaps: Vec<SwapEvent>,
}

impl Reports {
    pub fn is_empty(&self) -> bool {
        self.ev_needs.is_empty()
            && self.der_alarm.is_none()
            && self.der_running.is_empty()
            && self.streams.is_empty()
            && self.settlements.is_empty()
            && self.vat_checks.is_empty()
            && self.battery_swaps.is_empty()
    }

    pub fn has_der(&self) -> bool {
        self.der_alarm.is_some() || !self.der_running.is_empty()
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// The last `LIST_CAP` entries of a list the CSMS keeps newest last, newest first.
fn newest_first(value: &Value) -> impl Iterator<Item = &Value> {
    let list = value.as_array().map_or(&[][..], Vec::as_slice);
    list.iter().rev().take(LIST_CAP)
}

/// `state.v2.ev_charging_needs` (an object keyed by EVSE id), in EVSE order.
fn read_needs(value: &Value) -> Vec<EvNeeds> {
    let Some(map) = value.as_object() else {
        return Vec::new();
    };
    let mut needs: Vec<EvNeeds> = map
        .iter()
        .filter_map(|(evse, n)| {
            Some(EvNeeds {
                evse: evse.parse().ok()?,
                transfer: text(&n["requested_energy_transfer"]).unwrap_or_default(),
                control_mode: text(&n["control_mode"]),
                departure: text(&n["departure_time"]),
                parameters: text(&n["parameters"]).filter(|p| !p.is_empty()),
                status: text(&n["status"]),
                at: text(&n["at"]),
            })
        })
        .collect();
    needs.sort_by_key(|n| n.evse);
    needs.truncate(LIST_CAP);
    needs
}

fn read_swap(event: &Value) -> SwapEvent {
    SwapEvent {
        event_type: text(&event["event_type"]).unwrap_or_default(),
        request_id: event["request_id"].as_i64().unwrap_or(0),
        id_token: text(&event["id_token"]).unwrap_or_default(),
        batteries: event["batteries"].as_array().map_or_default(|list| {
            list.iter()
                .take(LIST_CAP)
                .map(|b| SwapBattery {
                    evse: b["evse"].as_i64().unwrap_or(0),
                    serial: text(&b["serial"]).unwrap_or_default(),
                    soc: b["soc"].as_f64().unwrap_or(0.0),
                    soh: b["soh"].as_f64().unwrap_or(0.0),
                })
                .collect()
        }),
        at: text(&event["at"]),
    }
}

/// Reads the reports of a station's `state`; anything missing reads as empty.
pub fn read(state: &Value) -> Reports {
    let v21 = &state["v2"]["v21"];
    let alarm = &v21["der_alarm"];
    Reports {
        ev_needs: read_needs(&state["v2"]["ev_charging_needs"]),
        battery_swaps: newest_first(&v21["battery_swaps"]).map(read_swap).collect(),
        der_alarm: alarm.is_object().then(|| DerAlarm {
            control_type: text(&alarm["control_type"]).unwrap_or_default(),
            fault: text(&alarm["grid_event_fault"]).filter(|f| !f.is_empty()),
            since: text(&alarm["since"]),
        }),
        der_running: v21["der_running"]
            .as_array()
            .map_or_default(|ids| ids.iter().take(LIST_CAP).filter_map(text).collect()),
        streams: v21["event_streams"].as_array().map_or_default(|list| {
            list.iter()
                .take(LIST_CAP)
                .map(|s| Stream {
                    id: s["id"].as_i64().unwrap_or(0),
                    monitor: s["variable_monitoring_id"].as_i64().unwrap_or(0),
                    interval: s["interval"].as_i64().filter(|n| *n > 0),
                    values: s["values"].as_i64().filter(|n| *n > 0),
                    opened_at: text(&s["opened_at"]),
                })
                .collect()
        }),
        settlements: newest_first(&v21["settlements"])
            .map(|s| Settlement {
                psp_ref: text(&s["psp_ref"]).unwrap_or_default(),
                status: text(&s["status"]).unwrap_or_default(),
                amount: s["amount"].as_f64().unwrap_or(0.0),
                transaction_id: text(&s["transaction_id"]).filter(|t| !t.is_empty()),
                at: text(&s["at"]),
            })
            .collect(),
        vat_checks: newest_first(&v21["vat_numbers"])
            .map(|v| VatCheck {
                vat_number: text(&v["vat_number"]).unwrap_or_default(),
                evse: v["evse"].as_i64(),
                status: text(&v["status"]).filter(|s| !s.is_empty()),
                at: text(&v["at"]),
            })
            .collect(),
    }
}

/// The chip tone of a settlement status.
pub fn settlement_tone(status: &str) -> &'static str {
    match status {
        "Settled" => "ok",
        "Rejected" | "Failed" => "bad",
        _ => "off",
    }
}

/// The chip text and tone of the answer to a VAT number check.
pub fn vat_status(status: Option<&str>) -> (String, &'static str) {
    match status {
        Some("Accepted") => ("Accepted".to_owned(), "ok"),
        Some("Rejected") => ("Rejected".to_owned(), "bad"),
        Some(other) => (clean(other), "off"),
        None => ("No status".to_owned(), "off"),
    }
}

/// How an event stream sends: `every 60 s`, `10 values a message`, both, or `as the station
/// decides`.
pub fn stream_cadence(stream: &Stream) -> String {
    let mut parts = Vec::new();
    if let Some(interval) = stream.interval {
        parts.push(format!("every {interval} s"));
    }
    if let Some(values) = stream.values {
        let noun = if values == 1 { "value" } else { "values" };
        parts.push(format!("{values} {noun} a message"));
    }
    if parts.is_empty() {
        "as the station decides".to_owned()
    } else {
        parts.join(", ")
    }
}

/// The chip tone of the CSMS answer to charging needs.
pub fn needs_tone(status: &str) -> &'static str {
    match status {
        "Accepted" => "ok",
        "Rejected" => "bad",
        "Processing" => "info",
        _ => "off",
    }
}

/// The chip text and tone of a battery swap event.
pub fn swap_event(event_type: &str) -> (String, &'static str) {
    match event_type {
        "BatteryIn" => ("Battery in".to_owned(), "ok"),
        "BatteryOut" => ("Battery out".to_owned(), "info"),
        "BatteryOutTimeout" => ("Not taken".to_owned(), "bad"),
        other => (clean(other), "off"),
    }
}

/// `EVSE 1: BAT-0001 95% (SoH 99%)`.
pub fn swap_battery(b: &SwapBattery) -> String {
    format!(
        "EVSE {}: {} {:.0}% (SoH {:.0}%)",
        b.evse,
        clean(&b.serial),
        b.soc,
        b.soh
    )
}

/// `EVSE 2`, or `Station` for a check without an EVSE (or EVSE 0).
fn vat_place(evse: Option<i64>) -> String {
    match evse {
        Some(evse) if evse > 0 => format!("EVSE {evse}"),
        _ => "Station".to_owned(),
    }
}

#[component]
pub fn V21Section(reports: Memo<Reports>) -> impl IntoView {
    view! {
        <Show when=move || !reports.with(Reports::is_empty)>
            <Section title="Station reports">
                <div class="details v21-parts">
                    {move || {
                        let needs = reports.with(|r| r.ev_needs.clone());
                        (!needs.is_empty()).then(|| view! { <NeedsPart needs=needs/> })
                    }}
                    {move || reports.with(|r| r.has_der().then(|| (r.der_alarm.clone(), r.der_running.clone())))
                        .map(|(alarm, running)| view! { <DerPart alarm=alarm running=running/> })}
                    {move || {
                        let streams = reports.with(|r| r.streams.clone());
                        (!streams.is_empty()).then(|| view! { <StreamsPart streams=streams/> })
                    }}
                    {move || {
                        let settlements = reports.with(|r| r.settlements.clone());
                        (!settlements.is_empty()).then(|| view! { <SettlementsPart settlements=settlements/> })
                    }}
                    {move || {
                        let checks = reports.with(|r| r.vat_checks.clone());
                        (!checks.is_empty()).then(|| view! { <VatPart checks=checks/> })
                    }}
                    {move || {
                        let swaps = reports.with(|r| r.battery_swaps.clone());
                        (!swaps.is_empty()).then(|| view! { <SwapsPart swaps=swaps/> })
                    }}
                </div>
            </Section>
        </Show>
    }
}

#[component]
fn NeedsPart(needs: Vec<EvNeeds>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"EV charging needs"</h4>
            <ul class="v21-rows">
                {needs.into_iter().map(|n| view! {
                    <li class="v21-row">
                        <div class="v21-row-head">
                            <span class="v21-name">{format!("EVSE {}", n.evse)}</span>
                            <span class="mono v21-meta">{clean(&n.transfer)}</span>
                            {n.control_mode.map(|m| view! { <span class="v21-meta">{clean(&m)}</span> })}
                            {match n.status {
                                Some(status) => {
                                    let tone = needs_tone(&status);
                                    view! { <span class=format!("chip chip-{tone}")>{clean(&status)}</span> }.into_any()
                                }
                                None => view! { <span class="chip chip-off">"Unanswered"</span> }.into_any(),
                            }}
                        </div>
                        {n.parameters.map(|p| view! { <div class="v21-text">{clean(&p)}</div> })}
                        <div class="v21-meta">
                            {n.departure.map(|ts| view! { "Departs " <Time ts=ts/> " · " })}
                            {n.at.map(|ts| view! { "sent " <Time ts=ts/> })}
                        </div>
                    </li>
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn SwapsPart(swaps: Vec<SwapEvent>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"Battery swaps"</h4>
            <ul class="v21-rows">
                {swaps.into_iter().map(|s| {
                    let (label, tone) = swap_event(&s.event_type);
                    view! {
                        <li class="v21-row">
                            <div class="v21-row-head">
                                <span class=format!("chip chip-{tone}")>{label}</span>
                                <span class="v21-meta">{format!("request {}", s.request_id)}</span>
                                {(!s.id_token.is_empty()).then(|| view! {
                                    <span class="mono v21-meta">{clean(&s.id_token)}</span>
                                })}
                            </div>
                            {s.batteries.iter().map(|b| view! {
                                <div class="v21-text mono">{swap_battery(b)}</div>
                            }).collect_view()}
                            {s.at.map(|ts| view! { <div class="v21-meta"><Time ts=ts/></div> })}
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn DerPart(alarm: Option<DerAlarm>, running: Vec<String>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"DER"</h4>
            {alarm.map(|alarm| view! {
                <div class="v21-alarm" role="status">
                    <div class="v21-row-head">
                        <span class="chip chip-bad">"Alarm"</span>
                        <span class="v21-name">{clean(&alarm.control_type)}</span>
                    </div>
                    {alarm.fault.map(|fault| view! { <div class="v21-text">{clean(&fault)}</div> })}
                    {alarm.since.map(|ts| view! { <div class="v21-meta">"Since " <Time ts=ts/></div> })}
                </div>
            })}
            <dl class="facts">
                <dt>"Running controls"</dt>
                <dd>{if running.is_empty() {
                    "None reported".to_owned()
                } else {
                    running.iter().map(|id| clean(id)).collect::<Vec<_>>().join(", ")
                }}</dd>
            </dl>
        </div>
    }
}

#[component]
fn StreamsPart(streams: Vec<Stream>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"Event streams"</h4>
            <ul class="v21-rows">
                {streams.into_iter().map(|s| view! {
                    <li class="v21-row">
                        <div class="v21-row-head">
                            <span class="v21-name">{format!("Stream {}", s.id)}</span>
                            <span class="v21-meta">{format!("monitor {}", s.monitor)}</span>
                        </div>
                        <div class="v21-meta">
                            {stream_cadence(&s)}
                            {s.opened_at.map(|ts| view! { " · opened " <Time ts=ts/> })}
                        </div>
                    </li>
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn SettlementsPart(settlements: Vec<Settlement>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"Settlements"</h4>
            <ul class="v21-rows">
                {settlements.into_iter().map(|s| {
                    let tone = settlement_tone(&s.status);
                    view! {
                        <li class="v21-row">
                            <div class="v21-row-head">
                                <span class="mono v21-name">{clean(&s.psp_ref)}</span>
                                <span class=format!("chip chip-{tone}")>{clean(&s.status)}</span>
                                <span class="v21-amount">{format!("{:.2}", s.amount)}</span>
                            </div>
                            <div class="v21-meta">
                                {s.transaction_id.map(|id| {
                                    let id = clean(&id);
                                    view! { "Transaction " <span class="mono" title=id.clone()>{short_id(&id)}</span> " · " }
                                })}
                                {s.at.map(|ts| view! { <Time ts=ts/> })}
                            </div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn VatPart(checks: Vec<VatCheck>) -> impl IntoView {
    view! {
        <div class="v21-part">
            <h4 class="v21-title">"VAT number checks"</h4>
            <ul class="v21-rows">
                {checks.into_iter().map(|v| {
                    let (status, tone) = vat_status(v.status.as_deref());
                    view! {
                        <li class="v21-row">
                            <div class="v21-row-head">
                                <span class="mono v21-name">{clean(&v.vat_number)}</span>
                                <span class=format!("chip chip-{tone}")>{status}</span>
                            </div>
                            <div class="v21-meta">
                                {vat_place(v.evse)}
                                {v.at.map(|ts| view! { " · " <Time ts=ts/> })}
                            </div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn state() -> Value {
        json!({"v2": {"v21": {
            "settlements": [
                {"psp_ref": "OLD", "status": "Settled", "amount": 1.0, "transaction_id": null,
                 "at": "2026-12-01T10:00:00Z"},
                {"psp_ref": "NEW", "status": "Failed", "amount": 12.5, "transaction_id": "t1",
                 "at": "2026-12-01T11:00:00Z"}
            ],
            "vat_numbers": [{"vat_number": "DE123", "evse": 2, "status": null,
                             "at": "2026-12-01T11:00:00Z"}],
            "der_alarm": {"control_type": "FreqDroop", "grid_event_fault": "OverFrequency",
                          "since": "2026-12-01T11:00:00Z"},
            "der_running": ["DER-1"],
            "event_streams": [{"id": 1, "variable_monitoring_id": 4, "interval": 60,
                               "values": null, "opened_at": "2026-12-01T11:00:00Z"}]
        }}})
    }

    #[test]
    fn the_2_1_reports_read_newest_first() {
        let r = read(&state());
        assert_eq!(r.settlements.len(), 2);
        assert_eq!(r.settlements[0].psp_ref, "NEW");
        assert_eq!(r.settlements[0].transaction_id.as_deref(), Some("t1"));
        assert_eq!(r.settlements[1].transaction_id, None);
        assert_eq!(r.vat_checks[0].evse, Some(2));
        assert_eq!(r.vat_checks[0].status, None);
        let alarm = r.der_alarm.as_ref().unwrap();
        assert_eq!(alarm.fault.as_deref(), Some("OverFrequency"));
        assert_eq!(r.der_running, ["DER-1"]);
        assert_eq!(r.streams[0].monitor, 4);
        assert_eq!(r.streams[0].values, None);
        assert!(r.has_der() && !r.is_empty());
    }

    #[test]
    fn empty_reports_and_other_protocols_show_nothing() {
        let empty = json!({"v2": {"v21": {"settlements": [], "vat_numbers": [], "der_alarm": null,
                                          "der_running": [], "event_streams": []}}});
        assert!(read(&empty).is_empty());
        // 1.6, or a 2.x station that has not reported yet: `v2` is null.
        assert!(read(&json!({"v2": null})).is_empty());
        assert!(read(&Value::Null).is_empty());
    }

    #[test]
    fn charging_needs_and_battery_swaps_read() {
        let state = json!({"v2": {
            "ev_charging_needs": {
                "2": {"requested_energy_transfer": "DC", "control_mode": null,
                      "departure_time": null, "parameters": null, "status": null,
                      "at": "2026-12-01T11:00:00Z"},
                "1": {"requested_energy_transfer": "AC_BPT", "control_mode": "DynamicControl",
                      "departure_time": "2026-12-01T14:00:00Z",
                      "parameters": "V2X target 18000 Wh", "status": "Accepted",
                      "at": "2026-12-01T10:00:00Z"},
                "bogus": {"requested_energy_transfer": "DC"}
            },
            "v21": {"battery_swaps": [
                {"event_type": "BatteryIn", "request_id": 1, "id_token": "", "token_type": "",
                 "batteries": [], "at": "2026-12-01T10:00:00Z"},
                {"event_type": "BatteryOutTimeout", "request_id": 3, "id_token": "TOK",
                 "token_type": "ISO14443",
                 "batteries": [{"evse": 1, "serial": "BAT-0100", "soc": 12.0, "soh": 99.4}],
                 "at": "2026-12-01T11:00:00Z"}
            ]}
        }});
        let r = read(&state);
        assert!(!r.is_empty());
        assert_eq!(r.ev_needs.len(), 2);
        assert_eq!(r.ev_needs[0].evse, 1);
        assert_eq!(r.ev_needs[0].status.as_deref(), Some("Accepted"));
        assert_eq!(r.ev_needs[1].transfer, "DC");
        assert_eq!(r.ev_needs[1].status, None);
        assert_eq!(r.battery_swaps[0].request_id, 3);
        assert_eq!(
            swap_battery(&r.battery_swaps[0].batteries[0]),
            "EVSE 1: BAT-0100 12% (SoH 99%)"
        );
        assert_eq!(
            swap_event("BatteryOutTimeout"),
            ("Not taken".to_owned(), "bad")
        );
        assert_eq!(needs_tone("Processing"), "info");
        assert_eq!(needs_tone("NoChargingProfile"), "off");
        // A 2.0.1 station has needs but no `v21`.
        let only_needs = json!({"v2": {"ev_charging_needs": {"1": {"requested_energy_transfer": "DC"}},
                                       "v21": null}});
        assert_eq!(read(&only_needs).ev_needs.len(), 1);
    }

    #[test]
    fn long_lists_are_capped() {
        let many: Vec<Value> = (0..100)
            .map(|i| json!({"psp_ref": format!("P{i}"), "status": "Settled", "amount": 1.0}))
            .collect();
        let r = read(&json!({"v2": {"v21": {"settlements": many}}}));
        assert_eq!(r.settlements.len(), LIST_CAP);
        assert_eq!(r.settlements[0].psp_ref, "P99");
    }

    #[test]
    fn statuses_and_cadences_read_as_words() {
        assert_eq!(settlement_tone("Settled"), "ok");
        assert_eq!(settlement_tone("Rejected"), "bad");
        assert_eq!(settlement_tone("Canceled"), "off");
        assert_eq!(vat_status(Some("Accepted")), ("Accepted".to_owned(), "ok"));
        assert_eq!(vat_status(None).0, "No status");
        let mut stream = Stream {
            interval: Some(60),
            ..Stream::default()
        };
        assert_eq!(stream_cadence(&stream), "every 60 s");
        stream.values = Some(10);
        assert_eq!(stream_cadence(&stream), "every 60 s, 10 values a message");
        stream.interval = None;
        stream.values = Some(1);
        assert_eq!(stream_cadence(&stream), "1 value a message");
        stream.values = None;
        assert_eq!(stream_cadence(&stream), "as the station decides");
        assert_eq!(vat_place(Some(2)), "EVSE 2");
        assert_eq!(vat_place(Some(0)), "Station");
        assert_eq!(vat_place(None), "Station");
    }
}
