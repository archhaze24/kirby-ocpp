//! The fleet overview, the landing page: one compact card per station. A card stays quiet while
//! the station is connected and idle; it names only what deviates (offline, faulted or
//! unavailable connectors, running transactions, connectors in use).

use leptos::prelude::*;

use crate::api::Station;
use crate::route::{Route, Tab};
use crate::store::use_store;
use crate::ui::{Dot, Empty, count_noun, protocol_label, status_class};
use crate::util::{self, clean};

/// The connectors of a station as `(key, status)`, in numeric order. Connector `0` is the
/// station itself and is left out when real connectors exist.
fn connectors(station: &Station) -> Vec<(String, String)> {
    let mut list: Vec<(&String, &String)> = station.connectors.iter().collect();
    if list.len() > 1 {
        list.retain(|(key, _)| key.as_str() != "0");
    }
    let number = |key: &str| -> Vec<u32> {
        key.split('/')
            .map(|part| part.parse::<u32>().unwrap_or(u32::MAX))
            .collect()
    };
    list.sort_by(|a, b| number(a.0).cmp(&number(b.0)).then_with(|| a.0.cmp(b.0)));
    list.into_iter()
        .map(|(key, status)| (key.clone(), status.clone()))
        .collect()
}

/// A connector key in words: `1` is `connector 1`, `2/1` is `EVSE 2` (its only connector in the
/// common case) and `2/3` is `EVSE 2/3`; `0` is the station.
fn key_label(key: &str) -> String {
    match key.split_once('/') {
        Some((evse, "1")) => format!("EVSE {}", clean(evse)),
        Some(_) => format!("EVSE {}", clean(key)),
        None if key == "0" => "station".to_owned(),
        None => format!("connector {}", clean(key)),
    }
}

/// The parts of the line under a station id, each with its own tone: only what deviates from a
/// connected, idle station, most important first. `[("Idle", "idle")]` when nothing does.
pub fn deviation_parts(station: &Station) -> Vec<(String, &'static str)> {
    if !station.connected {
        return vec![("Offline".to_owned(), "off")];
    }
    let list = connectors(station);
    let with = |wanted: &str| -> Vec<String> {
        list.iter()
            .filter(|(_, status)| status == wanted)
            .map(|(key, _)| key_label(key))
            .collect()
    };
    let mut parts = Vec::new();
    let faulted = with("Faulted");
    if !faulted.is_empty() {
        parts.push((format!("Faulted: {}", faulted.join(", ")), "bad"));
    }
    // Units in use (charging, occupied, reserved, preparing), each status once.
    let mut seen: Vec<&str> = Vec::new();
    for (_, status) in &list {
        let status = status.as_str();
        if !matches!(status, "Available" | "Faulted" | "Unavailable") && !seen.contains(&status) {
            seen.push(status);
            parts.push((
                format!("{}: {}", clean(status), with(status).join(", ")),
                status_class(status),
            ));
        }
    }
    let unavailable = with("Unavailable");
    if !unavailable.is_empty() {
        parts.push((format!("Unavailable: {}", unavailable.join(", ")), "off"));
    }
    let running = station.active_transactions.len();
    if running > 0 {
        parts.push((count_noun(running, "transaction", "transactions"), "active"));
    }
    if parts.is_empty() {
        parts.push(("Idle".to_owned(), "idle"));
    }
    parts
}

/// The line under a station id as one text, and the tone of the station: a fault first, then
/// a running transaction, then the first unit in use.
pub fn deviation(station: &Station) -> (String, &'static str) {
    let parts = deviation_parts(station);
    let text = parts
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let tone = if parts.iter().any(|(_, t)| *t == "bad") {
        "bad"
    } else if station.connected && !station.active_transactions.is_empty() {
        "active"
    } else {
        parts
            .iter()
            .map(|(_, t)| *t)
            .find(|t| *t != "off")
            .unwrap_or(if station.connected { "idle" } else { "off" })
    };
    (text, tone)
}

/// The line under a station id: each part in its own tone, so only a fault is red.
#[component]
pub fn DeviationLine(
    #[prop(into)] parts: Signal<Vec<(String, &'static str)>>,
    #[prop(into)] class: String,
    #[prop(optional, into)] title: MaybeProp<String>,
) -> impl IntoView {
    view! {
        <span class=class title=move || title.get()>
            {move || {
                parts
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(i, (text, tone))| view! {
                        {(i > 0).then(|| view! { <span class="sep" aria-hidden="true">" · "</span> })}
                        <span class=format!("tone-{tone}")>{text}</span>
                    })
                    .collect_view()
            }}
        </span>
    }
}

/// The tone of the dot of a station: the most important deviation, green when there is none.
pub fn dot_tone(tone: &'static str) -> &'static str {
    match tone {
        "idle" => "ok",
        other => other,
    }
}

/// The groups of the filter over the cards, in the order the filter lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Attention,
    Offline,
    InUse,
    Idle,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::Attention, Group::Offline, Group::InUse, Group::Idle];

    pub fn label(self) -> &'static str {
        match self {
            Group::Attention => "Needs attention",
            Group::Offline => "Offline",
            Group::InUse => "In use",
            Group::Idle => "Idle",
        }
    }
}

/// The group of a station, from its most important deviation.
pub fn group(station: &Station) -> Group {
    if !station.connected {
        return Group::Offline;
    }
    match deviation(station).1 {
        "bad" => Group::Attention,
        "idle" => Group::Idle,
        _ => Group::InUse,
    }
}

/// How many stations each group has, in the order of [`Group::ALL`].
pub fn group_counts(stations: &[Station]) -> [(Group, usize); 4] {
    Group::ALL.map(|g| (g, stations.iter().filter(|s| group(s) == g).count()))
}

/// The tooltip of a card: every connector with its status.
fn units_title(station: &Station) -> String {
    connectors(station)
        .iter()
        .map(|(key, status)| {
            let label = key_label(key);
            let mut chars = label.chars();
            let label = chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            });
            format!("{label}: {}", clean(status))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The landing page. `missing` is a station id from the URL that the server does not know.
#[component]
pub fn FleetView(#[prop(optional, into)] missing: Option<String>) -> impl IntoView {
    let store = use_store();
    let picked = RwSignal::new(None::<Group>);
    let counts = Memo::new(move |_| store.stations.with(|s| group_counts(s)));
    let shown = Memo::new(move |_| {
        let picked = picked.get();
        store.stations.with(|list| {
            list.iter()
                .filter(|s| picked.is_none_or(|g| group(s) == g))
                .map(|s| s.id.clone())
                .collect::<Vec<_>>()
        })
    });
    // The clock of the "12 s ago" texts.
    let now = RwSignal::new(js_sys::Date::now());
    if let Ok(handle) = set_interval_with_handle(
        move || {
            now.try_set(js_sys::Date::now());
        },
        std::time::Duration::from_secs(5),
    ) {
        on_cleanup(move || handle.clear());
    }
    // The last activity of stations that sent nothing since the page opened comes from the history.
    Effect::new(move |_| {
        store.stations.track();
        store.load_activity();
    });
    let summary = move || {
        store.stations.with(|stations| {
            let total = stations.len();
            let connected = stations.iter().filter(|s| s.connected).count();
            let running: usize = stations.iter().map(|s| s.active_transactions.len()).sum();
            format!(
                "{} · {connected} connected · {}",
                count_noun(total, "station", "stations"),
                count_noun(running, "running transaction", "running transactions")
            )
        })
    };
    view! {
        <div class="fleet">
            <header class="page-head fleet-head-row">
                <div class="page-heading">
                    <h2 class="page-title">"Stations"</h2>
                    <p class="page-sub">{summary}</p>
                </div>
                <Show when=move || store.stations.with(|s| s.len() > 1)>
                    <GroupFilter counts=counts picked=picked/>
                </Show>
            </header>
            {missing.map(|id| view! {
                <p class="note" role="status">{format!("Station {} is not known.", clean(&id))}</p>
            })}
            <Show when=move || store.stations.with(Vec::is_empty)>
                <Empty>
                    {move || if store.loaded.get() {
                        "No station has connected yet. Point a charge point or the emulator at this server and it shows up here."
                    } else {
                        "Loading stations…"
                    }}
                </Empty>
            </Show>
            <div class="fleet-grid">
                <For
                    each=move || shown.get()
                    key=Clone::clone
                    children=move |id| view! { <StationCard id=id now=now/> }
                />
            </div>
        </div>
    }
}

/// The group filter: one toggle per group that has stations, with its count.
#[component]
fn GroupFilter(
    counts: Memo<[(Group, usize); 4]>,
    picked: RwSignal<Option<Group>>,
) -> impl IntoView {
    view! {
        <div class="group-filter" role="group" aria-label="Show stations">
            <button
                class="group-option"
                type="button"
                aria-pressed=move || picked.get().is_none().to_string()
                on:click=move |_| picked.set(None)
            >
                "All"
                <span class="group-count">{move || counts.with(|c| c.iter().map(|(_, n)| n).sum::<usize>())}</span>
            </button>
            {Group::ALL
                .into_iter()
                .map(|g| {
                    let count = move || counts.with(|c| c.iter().find(|(x, _)| *x == g).map_or(0, |(_, n)| *n));
                    view! {
                        <button
                            class=format!("group-option group-{}", g.label().to_lowercase().replace(' ', "-"))
                            type="button"
                            hidden=move || count() == 0 && picked.get() != Some(g)
                            aria-pressed=move || (picked.get() == Some(g)).to_string()
                            on:click=move |_| picked.update(|p| *p = if *p == Some(g) { None } else { Some(g) })
                        >
                            {g.label()}
                            <span class="group-count">{count}</span>
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[component]
fn StationCard(id: String, now: RwSignal<f64>) -> impl IntoView {
    let store = use_store();
    let current = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id).unwrap_or_default())
    };
    let seen = {
        let id = id.clone();
        Memo::new(move |_| store.activity.with(|map| map.get(&id).cloned()))
    };
    let state = Memo::new(move |_| current.with(deviation));
    let href = Route::station(&id, Tab::Overview).hash();
    view! {
        <a
            class="fleet-card"
            class:offline=move || !current.get().connected
            href=href
            title=move || current.with(units_title)
        >
            <span class="fleet-top">
                <Dot class=Signal::derive(move || dot_tone(state.get().1))/>
                <span class="fleet-id">{clean(&id)}</span>
                <span class="fleet-proto" title="OCPP version">{move || protocol_label(current.get().protocol.as_deref())}</span>
            </span>
            <DeviationLine class="fleet-state" parts=Signal::derive(move || current.with(deviation_parts))/>
            <span class="fleet-foot">
                {move || match seen.get() {
                    Some(ts) => {
                        let title = util::when_full(&ts);
                        let datetime = clean(&ts);
                        view! { <time datetime=datetime title=title>"Last activity " {move || util::age(&ts, now.get())}</time> }.into_any()
                    }
                    None => view! { "No activity seen yet" }.into_any(),
                }}
            </span>
        </a>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ActiveTx;
    use std::collections::BTreeMap;

    fn station(connected: bool, running: usize, connectors: &[(&str, &str)]) -> Station {
        Station {
            connected,
            connectors: connectors
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            active_transactions: vec![ActiveTx::default(); running],
            ..Station::default()
        }
    }

    #[test]
    fn connectors_sort_by_number_and_hide_the_station_entry() {
        let list = connectors(&station(
            true,
            0,
            &[
                ("0", "Available"),
                ("10", "Faulted"),
                ("2", "Charging"),
                ("1", "Available"),
            ],
        ));
        let keys: Vec<&str> = list.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["1", "2", "10"]);
        let list = connectors(&station(
            true,
            0,
            &[("10/1", "Available"), ("2/1", "Available")],
        ));
        assert_eq!(list[0].0, "2/1");
    }

    #[test]
    fn a_lone_station_connector_stays() {
        let list = connectors(&station(true, 0, &[("0", "Available")]));
        assert_eq!(list, [("0".to_owned(), "Available".to_owned())]);
    }

    #[test]
    fn keys_read_in_words() {
        assert_eq!(key_label("1"), "connector 1");
        assert_eq!(key_label("2/1"), "EVSE 2");
        assert_eq!(key_label("2/3"), "EVSE 2/3");
        assert_eq!(key_label("0"), "station");
    }

    #[test]
    fn stations_fall_into_the_groups_of_the_filter() {
        assert_eq!(group(&station(false, 0, &[])), Group::Offline);
        assert_eq!(
            group(&station(true, 0, &[("1", "Faulted")])),
            Group::Attention
        );
        assert_eq!(group(&station(true, 1, &[("1", "Charging")])), Group::InUse);
        assert_eq!(group(&station(true, 0, &[("1", "Available")])), Group::Idle);
        let list = [
            station(false, 0, &[]),
            station(true, 0, &[("1", "Available")]),
            station(true, 0, &[("1", "Available")]),
        ];
        assert_eq!(
            group_counts(&list),
            [
                (Group::Attention, 0),
                (Group::Offline, 1),
                (Group::InUse, 0),
                (Group::Idle, 2)
            ]
        );
        assert_eq!(Group::InUse.label(), "In use");
    }

    #[test]
    fn every_part_of_the_line_has_its_own_tone() {
        let parts = deviation_parts(&station(
            true,
            1,
            &[
                ("1/1", "Occupied"),
                ("2/1", "Faulted"),
                ("3/1", "Unavailable"),
            ],
        ));
        assert_eq!(
            parts,
            [
                ("Faulted: EVSE 2".to_owned(), "bad"),
                ("Occupied: EVSE 1".to_owned(), "active"),
                ("Unavailable: EVSE 3".to_owned(), "off"),
                ("1 transaction".to_owned(), "active"),
            ]
        );
        assert_eq!(
            deviation_parts(&station(false, 0, &[])),
            [("Offline".to_owned(), "off")]
        );
    }

    #[test]
    fn a_quiet_station_reads_idle() {
        let quiet = station(true, 0, &[("0", "Available"), ("1", "Available")]);
        assert_eq!(deviation(&quiet), ("Idle".to_owned(), "idle"));
        assert_eq!(dot_tone("idle"), "ok");
    }

    #[test]
    fn deviations_lead_by_importance() {
        assert_eq!(
            deviation(&station(false, 1, &[("1", "Faulted")])),
            ("Offline".to_owned(), "off")
        );
        assert_eq!(
            deviation(&station(
                true,
                1,
                &[("1/1", "Occupied"), ("2/1", "Faulted")]
            )),
            (
                "Faulted: EVSE 2 · Occupied: EVSE 1 · 1 transaction".to_owned(),
                "bad"
            )
        );
        // Every unit in use is named the same way, with or without a transaction.
        assert_eq!(
            deviation(&station(
                true,
                2,
                &[("1", "Charging"), ("2", "Unavailable"), ("3", "Charging")]
            )),
            (
                "Charging: connector 1, connector 3 · Unavailable: connector 2 · 2 transactions"
                    .to_owned(),
                "active"
            )
        );
        assert_eq!(
            deviation(&station(
                true,
                0,
                &[("1/1", "Occupied"), ("2/1", "Available")]
            )),
            ("Occupied: EVSE 1".to_owned(), "active")
        );
    }
}
