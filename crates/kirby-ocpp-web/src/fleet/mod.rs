//! The station list, the landing page when the emulator runs more than one station: one card per
//! station with its connection, registration, connector or EVSE statuses and running
//! transactions, and a filter for larger fleets.

use leptos::prelude::*;

use crate::api::Station;
use crate::route::{Route, Tab};
use crate::station::model::status_tone;
use crate::store::use_store;
use crate::ui::{Badge, Dot, Empty, count_noun, protocol_label};
use crate::util::clean;

/// From this many stations on, the list has a filter.
const FILTER_FROM: usize = 9;

/// The badge text of a station's registration.
fn registration_text(station: &Station) -> &'static str {
    match station.registration.as_deref() {
        Some("Accepted") => "Registered",
        Some("Pending") => "Registration pending",
        Some("Rejected") => "Registration rejected",
        _ => "Not registered yet",
    }
}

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
    let shown = Memo::new(move |_| {
        let needle = filter.get();
        let needle = if many.get() { needle.trim() } else { "" };
        store.stations.with(|list| {
            list.iter()
                .filter(|s| needle.is_empty() || filter_matches(s, needle))
                .map(|s| s.id.clone())
                .collect::<Vec<String>>()
        })
    });
    // The statuses on the cards are read while the list is on screen.
    Effect::new(move |_| {
        store.tick.track();
        store.stations.track();
        store.follow_units();
    });
    view! {
        <div class="fleet">
            <header class="page-head">
                <h2 class="page-title">"Stations"</h2>
                <span class="muted">{move || store.stations.with(|s| summary(s))}</span>
            </header>
            {missing.map(|id| view! {
                <p class="note" role="status">{format!("Station {} is not known to this emulator.", clean(&id))}</p>
            })}
            <Show when=move || many.get()>
                <div class="fleet-filter">
                    <input
                        class="input"
                        type="search"
                        placeholder="Filter by id, protocol or state, e.g. disconnected"
                        aria-label="Filter stations"
                        autocomplete="off"
                        spellcheck="false"
                        prop:value=move || filter.get()
                        on:input=move |e| filter.set(event_target_value(&e))
                    />
                    <span class="muted" role="status">
                        {move || {
                            let total = store.stations.with(Vec::len);
                            let count = shown.with(Vec::len);
                            if count == total {
                                String::new()
                            } else {
                                format!("{count} of {total} shown")
                            }
                        }}
                    </span>
                </div>
            </Show>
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
                    children=move |id| view! { <StationCard id=id/> }
                />
            </div>
        </div>
    }
}

#[component]
fn StationCard(id: String) -> impl IntoView {
    let store = use_store();
    let current = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id).unwrap_or_default())
    };
    let units = {
        let id = id.clone();
        Memo::new(move |_| store.units.with(|map| map.get(&id).cloned()))
    };
    let v16 = Memo::new(move |_| current.with(|s| s.protocol == "ocpp1.6"));
    let href = Route::station(&id, Tab::Control).hash();
    view! {
        <a class="fleet-card" href=href>
            <span class="fleet-head">
                <Dot
                    class=Signal::derive(move || if current.get().connected { "ok" } else { "off" })
                    title="connection"
                />
                <span class="fleet-id">{clean(&id)}</span>
                {move || {
                    let count = current.get().active_transactions;
                    (count > 0).then(|| view! {
                        <span class="badge tx" title="Running transactions">
                            {count_noun(usize::try_from(count).unwrap_or(usize::MAX), "transaction", "transactions")}
                        </span>
                    })
                }}
                <Badge text=Signal::derive(move || protocol_label(&current.get().protocol))/>
            </span>
            <span class="fleet-sub">
                {move || if current.get().connected { "Connected" } else { "Disconnected" }}
                " · "
                {move || registration_text(&current.get())}
            </span>
            <span class="fleet-chips">
                {move || match units.get() {
                    None => view! { <span class="muted">"Reading statuses…"</span> }.into_any(),
                    Some(list) if list.is_empty() => {
                        view! { <span class="muted">"No connector reported"</span> }.into_any()
                    }
                    Some(list) => {
                        let word = if v16.get() { "Connector" } else { "EVSE" };
                        list.into_iter()
                            .map(|(number, status)| {
                                let status = clean(&status);
                                view! {
                                    <span
                                        class=format!("chip chip-{}", status_tone(&status))
                                        title=format!("{word} {number}: {status}")
                                    >
                                        <b>{number}</b>" "{status.clone()}
                                    </span>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }
                }}
            </span>
            <span class="fleet-foot muted" title=move || clean(&current.get().url)>
                {move || clean(&current.get().url)}
            </span>
        </a>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(connected: bool, running: u64) -> Station {
        Station {
            id: "CP".to_owned(),
            connected,
            active_transactions: running,
            ..Station::default()
        }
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
    fn registration_reads_in_words() {
        let mut one = station(true, 0);
        assert_eq!(registration_text(&one), "Not registered yet");
        one.registration = Some("Accepted".to_owned());
        assert_eq!(registration_text(&one), "Registered");
        one.registration = Some("Rejected".to_owned());
        assert_eq!(registration_text(&one), "Registration rejected");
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
