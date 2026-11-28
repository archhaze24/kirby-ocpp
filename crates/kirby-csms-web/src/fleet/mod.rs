//! The fleet overview, the landing page: one card per station with its state at a glance.

use leptos::prelude::*;

use crate::api::Station;
use crate::route::{Route, Tab};
use crate::store::use_store;
use crate::ui::{
    Badge, Dot, Empty, Time, count_noun, protocol_label, station_subtitle, status_class,
};
use crate::util::clean;

/// The connectors of a station as `(label, status)`, in numeric order. Connector `0` is the
/// station itself and is left out when real connectors exist.
fn connector_chips(station: &Station) -> Vec<(String, String)> {
    let mut list: Vec<(&String, &String)> = station.connectors.iter().collect();
    if list.len() > 1 {
        list.retain(|(key, _)| key.as_str() != "0");
    }
    list.sort_by(|a, b| {
        let number = |key: &str| key.parse::<u32>().ok();
        number(a.0).cmp(&number(b.0)).then_with(|| a.0.cmp(b.0))
    });
    list.into_iter()
        .map(|(key, status)| {
            let label = if key == "0" {
                "Station".to_owned()
            } else {
                clean(key)
            };
            (label, clean(status))
        })
        .collect()
}

/// The landing page. `missing` is a station id from the URL that the server does not know.
#[component]
pub fn FleetView(#[prop(optional, into)] missing: Option<String>) -> impl IntoView {
    let store = use_store();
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
            <header class="page-head">
                <h2 class="page-title">"Stations"</h2>
                <span class="muted">{summary}</span>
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
    let seen = {
        let id = id.clone();
        Memo::new(move |_| store.activity.with(|map| map.get(&id).cloned()))
    };
    let href = Route::station(&id, Tab::Overview).hash();
    view! {
        <a class="fleet-card" href=href>
            <span class="fleet-head">
                <Dot
                    class=Signal::derive(move || if current.get().connected { "ok" } else { "off" })
                    title="connection"
                />
                <span class="fleet-id">{clean(&id)}</span>
                <Badge text=Signal::derive(move || protocol_label(current.get().protocol.as_deref()))/>
                {move || {
                    let count = current.get().active_transactions.len();
                    (count > 0).then(|| view! {
                        <span class="badge tx" title="Running transactions">{format!("{count} tx")}</span>
                    })
                }}
            </span>
            <span class="fleet-sub">{move || station_subtitle(&current.get())}</span>
            <span class="fleet-chips">
                {move || {
                    let chips = connector_chips(&current.get());
                    if chips.is_empty() {
                        view! { <span class="muted">"No connector reported"</span> }.into_any()
                    } else {
                        chips
                            .into_iter()
                            .map(|(label, status)| {
                                let class = format!("chip chip-{}", status_class(&status));
                                view! {
                                <span class=class>
                                    <b>{label}</b>" "{status}
                                </span>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }
                }}
            </span>
            <span class="fleet-foot muted">
                {move || match seen.get() {
                    Some(ts) => view! { "Last activity " <Time ts=ts/> }.into_any(),
                    None => view! { "No activity seen yet" }.into_any(),
                }}
            </span>
        </a>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn station(connectors: &[(&str, &str)]) -> Station {
        Station {
            connectors: connectors
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            ..Station::default()
        }
    }

    #[test]
    fn connectors_sort_by_number_and_hide_the_station_entry() {
        let chips = connector_chips(&station(&[
            ("0", "Available"),
            ("10", "Faulted"),
            ("2", "Charging"),
            ("1", "Available"),
        ]));
        let labels: Vec<&str> = chips.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["1", "2", "10"]);
    }

    #[test]
    fn a_lone_station_connector_stays() {
        let chips = connector_chips(&station(&[("0", "Available")]));
        assert_eq!(chips, [("Station".to_owned(), "Available".to_owned())]);
    }
}
