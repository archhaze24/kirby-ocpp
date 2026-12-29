//! The page of one station: header with its actions, the connector or EVSE cards, the step
//! runner, the live log and the state tree.

mod cards;
mod details;
pub mod features;
pub mod model;
pub mod quick;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::api::{ApiError, StationDetail, encode};
use crate::fleet::FleetView;
use crate::log::LogTab;
use crate::route::{Route, Tab};
use crate::steps::StepRunner;
use crate::steps::runner::{RunToast, Runner};
use crate::steps::table::Proto;
use crate::store::use_store;
use crate::tree::Tree;
use crate::ui::{Badge, Dot, Empty, ErrorLine, count_noun, protocol_label};
use crate::util::clean;
use cards::{HeaderActions, Units};
use details::StationDetails;
use model::Overview;

/// What the route knows about a station id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    Loading,
    Yes,
    No,
}

/// The station of the URL: its page, or the station list with a note when the server does not
/// know the id.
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

/// The badge text and tone of the registration of the station with the CSMS.
fn registration(status: Option<&str>) -> (String, &'static str) {
    match status {
        Some("Accepted") => ("Registered".to_owned(), "ok"),
        Some("Pending") => ("Registration pending".to_owned(), "busy"),
        Some("Rejected") => ("Registration rejected".to_owned(), "bad"),
        _ => ("Not registered yet".to_owned(), ""),
    }
}

#[component]
fn StationPage(id: String) -> impl IntoView {
    let store = use_store();
    let runner = Runner::new(&id);
    provide_context(runner);
    let station = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id).unwrap_or_default())
    };
    let proto = Memo::new(move |_| Proto::parse(&station.get().protocol));

    // The live state: read again when the server says something changed.
    let detail = RwSignal::new(None::<Value>);
    let load_error = RwSignal::new(None::<String>);
    let latest = StoredValue::new(0_u64);
    {
        let id = id.clone();
        Effect::new(move |_| {
            store.tick.track();
            store.resync.track();
            store.need_token.track();
            let request = latest.get_value() + 1;
            latest.set_value(request);
            let id = id.clone();
            spawn_local(async move {
                let path = format!("/v1/stations/{}", encode(&id));
                let result = store.get::<StationDetail>(&path).await;
                if latest.try_get_value() != Some(request) {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        // The station list shows the same statuses without reading them again.
                        store.set_units(&id, proto.get_untracked(), &loaded.state);
                        detail.try_set(Some(loaded.state));
                        load_error.try_set(None);
                    }
                    Err(ApiError::Unauthorized) => {}
                    Err(error) => {
                        load_error.try_set(Some(format!(
                            "The state of the station could not be read. {error}"
                        )));
                    }
                }
            });
        });
    }
    // The log of a station that was running before the page opened.
    {
        let id = id.clone();
        spawn_local(async move {
            let _ = store.load_history(&id).await;
        });
    }

    let overview = Memo::new(move |_| {
        detail.with(|state| {
            state
                .as_ref()
                .map_or_else(Overview::default, |state| model::read(state, proto.get()))
        })
    });
    let state_text = Memo::new(move |_| detail.get().unwrap_or(Value::Null));
    // Keep the control tab mounted while meter readings and other live facts change.
    let powered_off = Memo::new(move |_| overview.with(|o| o.powered_off));

    let many = move || store.stations.with(Vec::len) > 1;
    let tab_id = id.clone();
    let title_id = clean(&id);
    view! {
        <div class="station-page">
            <Show when=many>
                <nav class="crumbs" aria-label="Breadcrumb">
                    <a href=Route::Fleet.hash()>"Stations"</a>
                    <span aria-hidden="true">"/"</span>
                </nav>
            </Show>
            <header class="page-head station-head">
                <div class="page-heading">
                    <div class="title-row">
                        <h2 class="page-title">
                            <Dot class=Signal::derive(move || if overview.get().link.is_connected() { "ok" } else { "off" })/>
                            {title_id}
                        </h2>
                        <Badge text=Signal::derive(move || format!("OCPP {}", protocol_label(&station.get().protocol)))/>
                        {move || {
                            let (text, tone) = registration(overview.get().registration.as_deref());
                            // Registered is the normal case: it is named in the line below.
                            (tone != "ok" && !powered_off.get()).then(|| view! { <Badge text=text tone=tone/> })
                        }}
                    </div>
                    <p class="page-sub status-line">
                        <span class=move || if overview.get().link.is_connected() { "" } else { "tone-off" }>
                            {move || overview.with(|o| if o.powered_off {
                                "Power off".to_owned()
                            } else {
                                o.link.label()
                            })}
                        </span>
                        {move || {
                            let url = station.get().url;
                            (!url.is_empty()).then(|| view! {
                                <span class="sep" aria-hidden="true">" · "</span>
                                <span class="head-url">{clean(&url)}</span>
                            })
                        }}
                        {move || (overview.get().registration.as_deref() == Some("Accepted")).then(|| view! {
                            <span class="sep" aria-hidden="true">" · "</span>
                            "Registered"
                        })}
                        {move || {
                            let queued = overview.with(|o| o.queued);
                            (queued > 0).then(|| view! {
                                <span class="sep" aria-hidden="true">" · "</span>
                                <span class="tone-busy">{count_noun(usize::try_from(queued).unwrap_or(usize::MAX), "message waits", "messages wait")}" for a connection"</span>
                            })
                        }}
                    </p>
                </div>
                <HeaderActions overview=overview/>
            </header>
            <ErrorLine text=load_error/>
            {move || overview.get().reconnect_stopped.map(|why| view! {
                <p class="note" role="status">{format!("The automatic reconnect stopped: {}.", clean(&why))}</p>
            })}
            <RunToast/>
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
                        Tab::Control if powered_off.get() => view! {
                            <p class="note" role="status">"Power is off. Select Power on to restart the station and reconnect."</p>
                        }.into_any(),
                        Tab::Control => view! {
                            <Units overview=overview proto=proto/>
                            <StationDetails overview=overview/>
                            <StepRunner
                                proto=proto.get_untracked()
                                unit=Signal::derive(move || overview.with(|o| model::free_unit(&o.units)))
                                running=Signal::derive(move || overview.with(|o| model::running_unit(&o.units)))
                            />
                        }
                        .into_any(),
                        Tab::Log => view! { <LogTab id=id/> }.into_any(),
                        Tab::State => view! { <StateTab state=state_text/> }.into_any(),
                    }
                }}
            </div>
        </div>
    }
}

/// The raw state as a tree.
#[component]
fn StateTab(state: Memo<Value>) -> impl IntoView {
    view! {
        <section class="section">
            <header class="section-head">
                <h3>"State of the station"</h3>
            </header>
            <p class="muted state-note">"What the station reports to the API, as it is now. Secrets are replaced by ***."</p>
            <Show when=move || state.with(Value::is_null)>
                <Empty>"Loading…"</Empty>
            </Show>
            <Show when=move || !state.with(Value::is_null)>
                <Tree value=state/>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_reads_as_words_and_tones() {
        assert_eq!(
            registration(Some("Accepted")),
            ("Registered".to_owned(), "ok")
        );
        assert_eq!(registration(Some("Pending")).1, "busy");
        assert_eq!(registration(Some("Rejected")).1, "bad");
        assert_eq!(registration(None), ("Not registered yet".to_owned(), ""));
    }
}
