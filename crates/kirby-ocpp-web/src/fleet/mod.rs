//! The station list, the landing page when the emulator runs more than one station: one row per
//! station with its connection, registration and running transactions.

use leptos::prelude::*;

use crate::api::Station;
use crate::route::{Route, Tab};
use crate::store::use_store;
use crate::ui::{Badge, Dot, Empty, count_noun, protocol_label};
use crate::util::clean;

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

/// The list. `missing` is a station id from the URL that the server does not know.
#[component]
pub fn FleetView(#[prop(optional, into)] missing: Option<String>) -> impl IntoView {
    let store = use_store();
    view! {
        <div class="fleet">
            <header class="page-head">
                <h2 class="page-title">"Stations"</h2>
                <span class="muted">{move || store.stations.with(|s| summary(s))}</span>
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
            <div class="fleet-grid">
                <For
                    each=move || store.stations.get()
                    key=|station| station.id.clone()
                    children=move |station| view! { <StationCard id=station.id/> }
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
    let href = Route::station(&id, Tab::Control).hash();
    view! {
        <a class="fleet-card" href=href>
            <span class="fleet-head">
                <Dot
                    class=Signal::derive(move || if current.get().connected { "ok" } else { "off" })
                    title="connection"
                />
                <span class="fleet-id">{clean(&id)}</span>
                <Badge text=Signal::derive(move || protocol_label(&current.get().protocol))/>
                {move || {
                    let count = current.get().active_transactions;
                    (count > 0).then(|| view! {
                        <span class="badge tx" title="Running transactions">{format!("{count} tx")}</span>
                    })
                }}
            </span>
            <span class="fleet-sub">
                {move || if current.get().connected { "Connected" } else { "Disconnected" }}
                " · "
                {move || registration_text(&current.get())}
            </span>
            <span class="fleet-foot muted">
                {move || {
                    let station = current.get();
                    format!(
                        "{} · {}",
                        count_noun(
                            usize::try_from(station.evse_count).unwrap_or(usize::MAX),
                            if station.protocol == "ocpp1.6" { "connector" } else { "EVSE" },
                            if station.protocol == "ocpp1.6" { "connectors" } else { "EVSEs" },
                        ),
                        clean(&station.url)
                    )
                }}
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
}
