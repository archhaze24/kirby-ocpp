//! The station sidebar and the page of one station with its tabs.

mod overview;
mod quick;
mod report;
mod v21;

use leptos::prelude::*;

use crate::api::{Station, encode};
use crate::commands::CommandsTab;
use crate::fleet::{DeviationLine, FleetView, deviation, deviation_parts, dot_tone};
use crate::log::LogTab;
use crate::route::{Route, Tab};
use crate::rules::RulesTab;
use crate::store::use_store;
use crate::ui::{
    Badge, ConfirmButton, Dot, Empty, ErrorLine, Time, protocol_label, station_subtitle,
};
use crate::util::clean;
use overview::OverviewTab;

fn matches_filter(station: &Station, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return true;
    }
    [
        Some(station.id.as_str()),
        station.vendor.as_deref(),
        station.model.as_deref(),
        station.protocol.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|text| text.to_lowercase().contains(&filter))
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let store = use_store();
    let filter = RwSignal::new(String::new());
    let shown = Memo::new(move |_| {
        let text = filter.get();
        store.stations.with(|stations| {
            stations
                .iter()
                .filter(|station| matches_filter(station, &text))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    view! {
        <aside class="sidebar" aria-label="Stations">
            <div class="sidebar-head">
                <input
                    id="station-filter"
                    class="input"
                    type="search"
                    placeholder="Filter stations (press /)"
                    aria-label="Filter stations"
                    autocomplete="off"
                    prop:value=move || filter.get()
                    on:input=move |event| filter.set(event_target_value(&event))
                    on:keydown=move |event| {
                        if event.key() == "Escape" {
                            filter.set(String::new());
                        }
                    }
                />
            </div>
            <ul class="station-list">
                <For
                    each=move || shown.get()
                    key=|station| station.id.clone()
                    children=move |station| {
                        let id = station.id.clone();
                        let current = {
                            let id = id.clone();
                            move || store.station(&id).unwrap_or_default()
                        };
                        // The same line as the fleet card: only what deviates.
                        let state = {
                            let current = current.clone();
                            Memo::new(move |_| deviation(&current()))
                        };
                        let active_id = id.clone();
                        let href = Route::station(&id, Tab::Overview).hash();
                        let is_current = move || store.station_id.get().as_deref() == Some(active_id.as_str());
                        view! {
                            <li>
                                <a
                                    class="station-item"
                                    href=href
                                    class:selected=is_current.clone()
                                    aria-current=move || is_current().then_some("page")
                                >
                                    <Dot class=Signal::derive(move || dot_tone(state.get().1))/>
                                    <span class="station-main">
                                        <span class="station-id">{clean(&id)}</span>
                                        <DeviationLine
                                            class="station-sub"
                                            parts={
                                                let current = current.clone();
                                                Signal::derive(move || deviation_parts(&current()))
                                            }
                                            title={
                                                let current = current.clone();
                                                Signal::derive(move || Some(station_subtitle(&current())))
                                            }
                                        />
                                    </span>
                                    <span class="station-meta">
                                        <span class="station-proto" title="OCPP version">{
                                            let current = current.clone();
                                            move || protocol_label(current().protocol.as_deref())
                                        }</span>
                                    </span>
                                </a>
                            </li>
                        }
                    }
                />
            </ul>
            <Show when=move || shown.with(Vec::is_empty)>
                <p class="empty">
                    {move || if store.stations.with(Vec::is_empty) { "No stations yet." } else { "No station matches." }}
                </p>
            </Show>
        </aside>
    }
}

/// What the route knows about a station id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    Loading,
    Yes,
    No,
}

/// The station of the URL: its page, or the fleet overview with a note when the server does
/// not know the id.
#[component]
pub fn StationRoute(id: String) -> impl IntoView {
    let store = use_store();
    let known = {
        let id = id.clone();
        Memo::new(move |_| {
            if store.station(&id).is_some() {
                Known::Yes
            } else if store.loaded.get() {
                Known::No
            } else {
                Known::Loading
            }
        })
    };
    move || {
        let id = id.clone();
        match known.get() {
            Known::Yes => view! { <StationPage id=id/> }.into_any(),
            Known::No => view! { <FleetView missing=id/> }.into_any(),
            Known::Loading => view! { <Empty>"Loading…"</Empty> }.into_any(),
        }
    }
}

#[component]
fn StationPage(id: String) -> impl IntoView {
    let store = use_store();
    let station = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id))
    };
    store.load_activity_of(&id);
    let seen = {
        let id = id.clone();
        Memo::new(move |_| store.activity.with(|map| map.get(&id).cloned()))
    };
    let upstream_failure = {
        let id = id.clone();
        Memo::new(move |_| store.upstream_failures.with(|map| map.get(&id).cloned()))
    };
    let tab_id = id.clone();
    let forget_error = RwSignal::new(None::<String>);
    let forget = {
        let id = id.clone();
        Callback::new(move |()| {
            let id = id.clone();
            leptos::task::spawn_local(async move {
                let path = format!("/v1/stations/{}", encode(&id));
                match store.send("DELETE", &path, None).await {
                    Ok(_) => {
                        store.navigate(&Route::Fleet);
                        store.bump();
                    }
                    Err(error) => {
                        forget_error.try_set(Some(error.to_string()));
                    }
                }
            });
        })
    };
    let connected = move || station.get().is_some_and(|s| s.connected);
    view! {
        <div class="station-page">
            <header class="page-head station-head">
                <div class="page-heading">
                    <div class="title-row">
                        <h2 class="page-title">
                            <Dot class=Signal::derive(move || if connected() { "ok" } else { "off" })/>
                            {clean(&id)}
                        </h2>
                        <Badge text=Signal::derive(move || {
                            format!("OCPP {}", protocol_label(station.get().and_then(|s| s.protocol).as_deref()))
                        })/>
                    </div>
                    <p class="page-sub status-line">
                        <span class:tone-off=move || !connected()>
                            {move || if connected() { "Connected" } else { "Disconnected" }}
                        </span>
                        // What deviates, as in the station list: faults, connectors in use,
                        // running transactions.
                        {move || station.get().filter(|s| s.connected).map(|s| deviation_parts(&s)).filter(|parts| parts.iter().all(|(_, tone)| *tone != "idle")).map(|parts| view! {
                            <span class="sep" aria-hidden="true">" · "</span>
                            <DeviationLine class="head-state" parts=parts/>
                        })}
                        // Vendor and model, once the station has booted.
                        {move || station.get().filter(|s| s.vendor.is_some() || s.model.is_some()).map(|s| station_subtitle(&s)).map(|s| view! {
                            <span class="sep" aria-hidden="true">" · "</span>
                            {s}
                        })}
                        {move || seen.get().map(|ts| view! {
                            <span class="sep" aria-hidden="true">" · "</span>
                            {if connected() { "last activity " } else { "last seen " }}
                            <Time ts=ts/>
                        })}
                    </p>
                </div>
                // The slot keeps its place while the station is connected, so the header does
                // not change height from one station to the next.
                <span class="head-slot" class:vacant=connected>
                    <ConfirmButton
                        label="Forget"
                        confirm_label="Confirm forget"
                        class="danger"
                        title="Forget this disconnected station and its state"
                        on_confirm=forget
                    />
                </span>
            </header>
            <ErrorLine text=forget_error/>
            {move || upstream_failure.get().map(|failure| view! {
                <p class="error" role="alert">
                    "Upstream connection failed"
                    {failure.ts.map(|ts| view! { " at " <Time ts=ts/> })}
                    ": " {clean(&failure.reason)}
                </p>
            })}
            <nav class="tabs" role="tablist" aria-label="Station sections">
                {Tab::ALL
                    .into_iter()
                    .map(|tab| {
                        let href = Route::station(&id, tab).hash();
                        view! {
                            <a
                                class="tab"
                                role="tab"
                                href=href
                                class:active=move || store.tab.get() == tab
                                aria-selected=move || (store.tab.get() == tab).to_string()
                            >{tab.label()}</a>
                        }
                    })
                    .collect_view()}
            </nav>
            <div class="tab-body" class:fill=move || store.tab.get() == Tab::Log role="tabpanel">
                {move || {
                    let id = tab_id.clone();
                    match store.tab.get() {
                        Tab::Overview => view! { <OverviewTab id=id/> }.into_any(),
                        Tab::Log => view! { <LogTab id=id/> }.into_any(),
                        Tab::Commands => view! { <CommandsTab id=id/> }.into_any(),
                        Tab::Rules => view! { <RulesTab id=id/> }.into_any(),
                    }
                }}
            </div>
        </div>
    }
}
