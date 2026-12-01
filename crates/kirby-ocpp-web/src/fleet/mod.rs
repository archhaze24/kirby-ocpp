//! The station list, the landing page when the emulator runs more than one station: one compact
//! card per station. A card stays quiet while the station is connected, registered and idle; it
//! names only what deviates (offline, registration, faults, running transactions). A filter
//! helps with larger fleets.

use leptos::prelude::*;

use crate::api::Station;
use crate::route::{Route, Tab};
use crate::station::model::status_tone;
use crate::steps::table::Proto;
use crate::store::use_store;
use crate::ui::{Dot, Empty, count_noun, protocol_label};
use crate::util::clean;

/// From this many stations on, the list has a filter.
const FILTER_FROM: usize = 9;

/// The summary line over the list: `3 stations · 2 connected · 1 running transaction`.
fn summary(stations: &[Station]) -> String {
    let connected = stations.iter().filter(|s| s.connected).count();
    let running: u64 = stations.iter().map(|s| s.active_transactions).sum();
    format!(
        "{} · {connected} connected · {}",
        count_noun(stations.len(), "station", "stations"),
        count_noun(
            usize::try_from(running).unwrap_or(usize::MAX),
            "running transaction",
            "running transactions"
        )
    )
}

/// The URL every station connects to, when they all share one: the list names it once instead
/// of on every card.
fn common_url(stations: &[Station]) -> Option<String> {
    let first = stations.first()?;
    stations
        .iter()
        .all(|s| s.url == first.url)
        .then(|| first.url.clone())
        .filter(|url| !url.is_empty())
}

/// `1`, `1 and 3`, `1, 2 and 4`.
fn numbers(list: &[u32]) -> String {
    match list {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., final_one] => format!(
            "{} and {final_one}",
            rest.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// What a card says under the id, and its tone: only what deviates from a connected, registered,
/// idle station, most important first. `units` are the `(number, status)` pairs read so far.
fn deviation(station: &Station, units: Option<&[(u32, String)]>) -> (String, &'static str) {
    let parts = deviation_parts(station, units);
    let text = parts
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let in_use = station.connected
        && station.registration.as_deref() == Some("Accepted")
        && station.active_transactions > 0;
    let tone = if parts.iter().any(|(_, t)| *t == "bad") {
        "bad"
    } else if in_use {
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

/// The parts of the line under a station id, each with its own tone (see [`deviation`]).
fn deviation_parts(
    station: &Station,
    units: Option<&[(u32, String)]>,
) -> Vec<(String, &'static str)> {
    if !station.connected {
        return vec![("Offline".to_owned(), "off")];
    }
    match station.registration.as_deref() {
        Some("Accepted") => {}
        Some("Pending") => return vec![("Registration pending".to_owned(), "busy")],
        Some("Rejected") => return vec![("Registration rejected".to_owned(), "bad")],
        _ => return vec![("Not registered yet".to_owned(), "busy")],
    }
    let word = if Proto::parse(&station.protocol).is_v2() {
        "EVSE"
    } else {
        "connector"
    };
    let units = units.unwrap_or_default();
    let with = |wanted: &str| -> Vec<u32> {
        units
            .iter()
            .filter(|(_, status)| status == wanted)
            .map(|(number, _)| *number)
            .collect()
    };
    let mut parts = Vec::new();
    let faulted = with("Faulted");
    if !faulted.is_empty() {
        parts.push((format!("Faulted: {word} {}", numbers(&faulted)), "bad"));
    }
    // Units in use (charging, occupied, reserved, preparing), each status once.
    let mut seen: Vec<&str> = Vec::new();
    for (_, status) in units {
        let status = status.as_str();
        if !matches!(status, "Available" | "Faulted" | "Unavailable") && !seen.contains(&status) {
            seen.push(status);
            parts.push((
                format!("{status}: {word} {}", numbers(&with(status))),
                status_tone(status),
            ));
        }
    }
    let unavailable = with("Unavailable");
    if !unavailable.is_empty() {
        parts.push((
            format!("Unavailable: {word} {}", numbers(&unavailable)),
            "off",
        ));
    }
    if station.active_transactions > 0 {
        parts.push((
            count_noun(
                usize::try_from(station.active_transactions).unwrap_or(usize::MAX),
                "transaction",
                "transactions",
            ),
            "active",
        ));
    }
    if parts.is_empty() {
        parts.push(("Idle".to_owned(), "idle"));
    }
    parts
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

/// The group of a station: offline, a fault or a registration that did not go through, in use,
/// or idle.
fn group(station: &Station, units: Option<&[(u32, String)]>) -> Group {
    if !station.connected {
        return Group::Offline;
    }
    if station.registration.as_deref() != Some("Accepted") {
        return Group::Attention;
    }
    match deviation(station, units).1 {
        "bad" => Group::Attention,
        "idle" => Group::Idle,
        _ => Group::InUse,
    }
}

/// The tooltip of a card: every connector or EVSE with its status.
fn units_title(word: &str, units: &[(u32, String)]) -> String {
    units
        .iter()
        .map(|(number, status)| format!("{word} {number}: {}", clean(status)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The tone of the dot of a card: the most important deviation, green when there is none.
fn dot_tone(tone: &'static str) -> &'static str {
    match tone {
        "idle" => "ok",
        other => other,
    }
}

/// Whether the filter text matches a station, ignoring case: every word of the filter is part
/// of the id, or the start of the protocol (`2.0`) or of the connection (`connected`,
/// `disconnected`, `online`, `offline`).
fn filter_matches(station: &Station, needle: &str) -> bool {
    let id = station.id.to_lowercase();
    let protocol = protocol_label(&station.protocol);
    let tags = [
        protocol.as_str(),
        station.protocol.as_str(),
        if station.connected {
            "connected"
        } else {
            "disconnected"
        },
        if station.connected {
            "online"
        } else {
            "offline"
        },
    ];
    needle.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        id.contains(&word) || tags.iter().any(|tag| tag.starts_with(&word))
    })
}

/// The list. `missing` is a station id from the URL that the server does not know.
#[component]
pub fn FleetView(#[prop(optional, into)] missing: Option<String>) -> impl IntoView {
    let store = use_store();
    let filter = RwSignal::new(String::new());
    let many = Memo::new(move |_| store.stations.with(Vec::len) >= FILTER_FROM);
    let picked = RwSignal::new(None::<Group>);
    // The group of every station, in list order.
    let groups = Memo::new(move |_| {
        store.stations.with(|list| {
            store.units.with(|units| {
                list.iter()
                    .map(|s| (s.id.clone(), group(s, units.get(&s.id).map(Vec::as_slice))))
                    .collect::<Vec<_>>()
            })
        })
    });
    let counts = Memo::new(move |_| {
        groups.with(|list| Group::ALL.map(|g| (g, list.iter().filter(|(_, x)| *x == g).count())))
    });
    let shown = Memo::new(move |_| {
        let needle = filter.get();
        let needle = if many.get() { needle.trim() } else { "" };
        let picked = picked.get();
        store.stations.with(|list| {
            groups.with(|groups| {
                list.iter()
                    .zip(groups)
                    .filter(|(_, (_, g))| picked.is_none_or(|p| p == *g))
                    .filter(|(s, _)| needle.is_empty() || filter_matches(s, needle))
                    .map(|(s, _)| s.id.clone())
                    .collect::<Vec<String>>()
            })
        })
    });
    let shared_url = Memo::new(move |_| store.stations.with(|s| common_url(s)));
    // The statuses on the cards are read while the list is on screen.
    Effect::new(move |_| {
        store.tick.track();
        store.stations.track();
        store.follow_units();
    });
    view! {
        <div class="fleet">
            <header class="page-head fleet-head-row">
                <div class="page-heading">
                    <h2 class="page-title">"Stations"</h2>
                    <p class="page-sub">
                        {move || store.stations.with(|s| summary(s))}
                        {move || shared_url.get().map(|url| view! {
                            <span class="sep" aria-hidden="true">" · "</span>
                            <span class="fleet-url" title="The CSMS every station connects to">{clean(&url)}</span>
                        })}
                    </p>
                </div>
                <Show when=move || store.stations.with(|s| s.len() > 1)>
                    <GroupFilter counts=counts picked=picked/>
                </Show>
                <Show when=move || many.get()>
                    <div class="fleet-filter">
                        <input
                            class="input"
                            type="search"
                            placeholder="Filter: id, protocol or offline"
                            aria-label="Filter stations"
                            title="Every word must match the id, the start of the protocol (2.0) or the connection (connected, offline)"
                            autocomplete="off"
                            spellcheck="false"
                            prop:value=move || filter.get()
                            on:input=move |e| filter.set(event_target_value(&e))
                        />
                        <span class="muted fleet-count" role="status">
                            {move || {
                                let total = store.stations.with(Vec::len);
                                let count = shown.with(Vec::len);
                                if count == total {
                                    String::new()
                                } else {
                                    format!("{count} of {total}")
                                }
                            }}
                        </span>
                    </div>
                </Show>
            </header>
            {missing.map(|id| view! {
                <p class="note" role="status">{format!("Station {} is not known to this emulator.", clean(&id))}</p>
            })}
            <Show when=move || store.stations.with(Vec::is_empty)>
                <Empty>
                    {move || if store.loaded.get() {
                        "This emulator runs no station."
                    } else {
                        "Loading stations…"
                    }}
                </Empty>
            </Show>
            <Show when=move || shown.with(Vec::is_empty) && !store.stations.with(Vec::is_empty)>
                <Empty>"No station matches the filter."</Empty>
            </Show>
            <div class="fleet-grid">
                <For
                    each=move || shown.get()
                    key=Clone::clone
                    children=move |id| view! { <StationCard id=id shared_url=shared_url/> }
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
fn StationCard(id: String, shared_url: Memo<Option<String>>) -> impl IntoView {
    let store = use_store();
    let current = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id).unwrap_or_default())
    };
    let units = {
        let id = id.clone();
        Memo::new(move |_| store.units.with(|map| map.get(&id).cloned()))
    };
    let state = Memo::new(move |_| {
        let station = current.get();
        units.with(|list| deviation(&station, list.as_deref()))
    });
    let word = Memo::new(move |_| {
        if Proto::parse(&current.get().protocol).is_v2() {
            "EVSE"
        } else {
            "Connector"
        }
    });
    let href = Route::station(&id, Tab::Control).hash();
    view! {
        <a
            class="fleet-card"
            class:offline=move || !current.get().connected
            href=href
            title=move || units.with(|list| units_title(word.get(), list.as_deref().unwrap_or_default()))
        >
            <span class="fleet-top">
                <Dot class=Signal::derive(move || dot_tone(state.get().1))/>
                <span class="fleet-id">{clean(&id)}</span>
                <span class="fleet-proto" title="OCPP version">{move || protocol_label(&current.get().protocol)}</span>
            </span>
            // Each part in its own tone, so only a fault is red.
            <span class="fleet-state">
                {move || {
                    let station = current.get();
                    units.with(|list| deviation_parts(&station, list.as_deref()))
                        .into_iter()
                        .enumerate()
                        .map(|(i, (text, tone))| view! {
                            {(i > 0).then(|| view! { <span class="sep" aria-hidden="true">" · "</span> })}
                            <span class=format!("tone-{tone}")>{clean(&text)}</span>
                        })
                        .collect_view()
                }}
            </span>
            {move || {
                let url = current.get().url;
                (shared_url.get().is_none() && !url.is_empty()).then(|| view! {
                    <span class="fleet-foot" title=clean(&url)>{clean(&url)}</span>
                })
            }}
        </a>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(connected: bool, running: u64) -> Station {
        Station {
            id: "CP".to_owned(),
            protocol: "ocpp2.0.1".to_owned(),
            connected,
            registration: Some("Accepted".to_owned()),
            active_transactions: running,
            ..Station::default()
        }
    }

    fn units(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter().map(|(n, s)| (*n, (*s).to_owned())).collect()
    }

    #[test]
    fn the_summary_counts_stations_connections_and_transactions() {
        assert_eq!(
            summary(&[]),
            "0 stations · 0 connected · 0 running transactions"
        );
        assert_eq!(
            summary(&[station(true, 1), station(false, 0)]),
            "2 stations · 1 connected · 1 running transaction"
        );
    }

    #[test]
    fn a_shared_url_is_named_once() {
        let mut one = station(true, 0);
        one.url = "ws://csms/ocpp".to_owned();
        let mut two = one.clone();
        assert_eq!(
            common_url(&[one.clone(), two.clone()]).as_deref(),
            Some("ws://csms/ocpp")
        );
        two.url = "ws://other/ocpp".to_owned();
        assert_eq!(common_url(&[one, two]), None);
        assert_eq!(common_url(&[]), None);
    }

    #[test]
    fn a_quiet_station_reads_idle() {
        let list = units(&[(1, "Available"), (2, "Available")]);
        assert_eq!(
            deviation(&station(true, 0), Some(&list)),
            ("Idle".to_owned(), "idle")
        );
        assert_eq!(dot_tone("idle"), "ok");
    }

    #[test]
    fn deviations_lead_by_importance() {
        assert_eq!(deviation(&station(false, 1), None).0, "Offline");
        let mut pending = station(true, 0);
        pending.registration = Some("Pending".to_owned());
        assert_eq!(
            deviation(&pending, None),
            ("Registration pending".to_owned(), "busy")
        );
        pending.registration = None;
        assert_eq!(deviation(&pending, None).0, "Not registered yet");

        let list = units(&[(1, "Occupied"), (2, "Faulted"), (3, "Faulted")]);
        assert_eq!(
            deviation(&station(true, 1), Some(&list)),
            (
                "Faulted: EVSE 2 and 3 · Occupied: EVSE 1 · 1 transaction".to_owned(),
                "bad"
            )
        );
        // A unit in use is named by its status, with or without a transaction.
        let list = units(&[(1, "Occupied"), (2, "Unavailable")]);
        assert_eq!(
            deviation(&station(true, 2), Some(&list)),
            (
                "Occupied: EVSE 1 · Unavailable: EVSE 2 · 2 transactions".to_owned(),
                "active"
            )
        );
        let list = units(&[(1, "Occupied"), (2, "Available"), (3, "Preparing")]);
        assert_eq!(
            deviation(&station(true, 0), Some(&list)),
            ("Occupied: EVSE 1 · Preparing: EVSE 3".to_owned(), "active")
        );
        let mut v16 = station(true, 0);
        v16.protocol = "ocpp1.6".to_owned();
        let list = units(&[(1, "Faulted")]);
        assert_eq!(deviation(&v16, Some(&list)).0, "Faulted: connector 1");
    }

    #[test]
    fn every_part_of_the_line_has_its_own_tone() {
        let list = units(&[(1, "Occupied"), (2, "Faulted"), (3, "Unavailable")]);
        assert_eq!(
            deviation_parts(&station(true, 1), Some(&list)),
            [
                ("Faulted: EVSE 2".to_owned(), "bad"),
                ("Occupied: EVSE 1".to_owned(), "active"),
                ("Unavailable: EVSE 3".to_owned(), "off"),
                ("1 transaction".to_owned(), "active"),
            ]
        );
        let mut rejected = station(true, 0);
        rejected.registration = Some("Rejected".to_owned());
        assert_eq!(
            deviation_parts(&rejected, None),
            [("Registration rejected".to_owned(), "bad")]
        );
    }

    #[test]
    fn stations_fall_into_the_groups_of_the_filter() {
        assert_eq!(group(&station(false, 0), None), Group::Offline);
        let mut pending = station(true, 0);
        pending.registration = Some("Pending".to_owned());
        assert_eq!(group(&pending, None), Group::Attention);
        let faulted = units(&[(1, "Faulted")]);
        assert_eq!(group(&station(true, 0), Some(&faulted)), Group::Attention);
        assert_eq!(group(&station(true, 1), None), Group::InUse);
        let quiet = units(&[(1, "Available")]);
        assert_eq!(group(&station(true, 0), Some(&quiet)), Group::Idle);
        assert_eq!(Group::Attention.label(), "Needs attention");
    }

    #[test]
    fn numbers_read_as_a_list() {
        assert_eq!(numbers(&[]), "");
        assert_eq!(numbers(&[2]), "2");
        assert_eq!(numbers(&[1, 3]), "1 and 3");
        assert_eq!(numbers(&[1, 2, 4]), "1, 2 and 4");
    }

    #[test]
    fn the_filter_matches_id_protocol_and_state_words() {
        let mut one = Station {
            id: "FX-07".to_owned(),
            protocol: "ocpp2.0.1".to_owned(),
            ..station(false, 0)
        };
        assert!(filter_matches(&one, "fx-0"));
        assert!(filter_matches(&one, "2.0.1 offline"));
        assert!(filter_matches(&one, "disconnected"));
        assert!(!filter_matches(&one, "connected"));
        assert!(!filter_matches(&one, "fx-08"));
        one.connected = true;
        assert!(filter_matches(&one, "Connected fx"));
        assert!(!filter_matches(&one, "offline"));
    }
}
