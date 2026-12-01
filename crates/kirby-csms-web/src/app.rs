//! The page frame: header, station sidebar, the main area and the token prompt.

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::fleet::FleetView;
use crate::route::Route;
use crate::stations::{Sidebar, StationRoute};
use crate::store::{Link, Store, use_store};
use crate::transactions::TransactionsView;
use crate::ui::{Glyph, Icon};
use crate::util::{self, clean};

const THEME_KEY: &str = "kirby-csms-theme";

fn apply_theme(theme: Option<&str>) {
    if let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = match theme {
            Some(theme) => root.set_attribute("data-theme", theme),
            None => root.remove_attribute("data-theme"),
        };
    }
}

fn system_prefers_dark() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten())
        .is_some_and(|query| query.matches())
}

/// The tab title of a route.
fn page_title(route: &Route) -> String {
    match route {
        Route::Fleet => "kirby-csms".to_owned(),
        Route::Transactions => "Transactions · kirby-csms".to_owned(),
        Route::Station { id, .. } => format!("{} · kirby-csms", clean(id)),
    }
}

#[component]
pub fn App() -> impl IntoView {
    let store = Store::new();
    provide_context(store);
    store.start();

    // Back and forward, and links to a hash, change the screen.
    window_event_listener(ev::hashchange, move |_| store.follow_hash());
    // A new screen starts at its top, and the tab title names it.
    Effect::new(move |previous: Option<()>| {
        let route = store.route.get();
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            document.set_title(&page_title(&route));
            if previous.is_some() {
                request_animation_frame(move || {
                    if let Ok(Some(main)) = document.query_selector(".main") {
                        main.set_scroll_top(0);
                    }
                });
            }
        }
    });

    // `/` focuses the station filter, `Escape` closes the drawer. Typing in a field is left alone.
    window_event_listener(ev::keydown, move |event| {
        let in_field = event
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
            .is_some_and(|el| matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT"));
        if event.key() == "/" && !in_field && !event.ctrl_key() && !event.meta_key() {
            if let Some(input) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("station-filter"))
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                event.prevent_default();
                if store.on_transactions.get_untracked() {
                    store.navigate(&Route::Fleet);
                }
                store.drawer.set(true);
                // The list may be hidden until this change is drawn.
                request_animation_frame(move || {
                    let _ = input.focus();
                });
            }
        } else if event.key() == "Escape" {
            store.drawer.set(false);
        }
    });

    view! {
        <Header/>
        <div
            class="layout"
            class:drawer-open=move || store.drawer.get()
            // The transactions table needs the width, and the fleet page lists the stations
            // itself: the station list steps aside on both.
            class:wide=move || store.on_transactions.get() || store.route.with(|r| *r == Route::Fleet)
        >
            <Sidebar/>
            <button
                class="scrim"
                aria-label="Close the station list"
                tabindex="-1"
                on:click=move |_| store.drawer.set(false)
            ></button>
            <main class="main">
                {move || {
                    if store.on_transactions.get() {
                        view! { <TransactionsView/> }.into_any()
                    } else {
                        match store.station_id.get() {
                            Some(id) => view! { <StationRoute id=id/> }.into_any(),
                            None => view! { <FleetView/> }.into_any(),
                        }
                    }
                }}
            </main>
        </div>
        <TokenPrompt/>
    }
}

#[component]
fn Header() -> impl IntoView {
    let store = use_store();
    let dark = RwSignal::new(false);
    // The effective theme at start: the stored choice, else the system setting.
    let stored = util::stored(false, THEME_KEY).filter(|t| t == "light" || t == "dark");
    dark.set(
        stored
            .as_deref()
            .map_or_else(system_prefers_dark, |t| t == "dark"),
    );
    apply_theme(stored.as_deref());
    let toggle = move |_| {
        let next = !dark.get_untracked();
        dark.set(next);
        let name = if next { "dark" } else { "light" };
        util::store(false, THEME_KEY, Some(name));
        apply_theme(Some(name));
    };
    let connected = move || {
        store
            .stations
            .with(|stations| stations.iter().filter(|s| s.connected).count())
    };
    let live = move || match store.live.get() {
        Link::Open => ("live", "Live"),
        Link::Connecting => ("connecting", "Connecting"),
        Link::Reconnecting => ("reconnecting", "Reconnecting"),
    };
    view! {
        <header class="topbar">
            <button
                class="icon-button menu-button"
                aria-label="Station list"
                on:click=move |_| store.drawer.update(|open| *open = !*open)
            ><Icon glyph=Glyph::Menu/></button>
            <a class="brand" href=Route::Fleet.hash() aria-label="kirby-csms">
                <svg class="brand-mark" viewBox="0 0 32 32" aria-hidden="true">
                    <rect class="brand-mark-bg" width="32" height="32" rx="7"/>
                    <path class="brand-mark-fg" d="M18 5 9 18h6l-1 9 9-13h-6z"/>
                </svg>
                <span class="brand-name">"kirby-csms"</span>
            </a>
            <span class="version">{move || {
                let version = store.version.get();
                if version.is_empty() { String::new() } else { format!("v{version}") }
            }}</span>
            <nav class="views" aria-label="Views">
                <a
                    class="view-button"
                    href=Route::Fleet.hash()
                    class:active=move || !store.on_transactions.get()
                    aria-current=move || (!store.on_transactions.get()).then_some("page")
                >"Stations"</a>
                <a
                    class="view-button"
                    href=Route::Transactions.hash()
                    class:active=move || store.on_transactions.get()
                    aria-current=move || store.on_transactions.get().then_some("page")
                >"Transactions"</a>
            </nav>
            <span class="spacer"></span>
            // The fleet page says the same in its header.
            <Show when=move || store.route.with(|r| *r != Route::Fleet)>
                <span class="count">
                    {move || {
                        let total = store.stations.with(Vec::len);
                        let noun = if total == 1 { "station" } else { "stations" };
                        format!("{total} {noun} · {} connected", connected())
                    }}
                </span>
            </Show>
            <span class=move || format!("live live-{}", live().0) role="status">
                <span class="live-dot" aria-hidden="true"></span>
                {move || live().1}
            </span>
            <button
                class="icon-button"
                aria-label=move || if dark.get() { "Switch to the light theme" } else { "Switch to the dark theme" }
                title=move || if dark.get() { "Light theme" } else { "Dark theme" }
                on:click=toggle
            >
                {move || if dark.get() {
                    view! { <Icon glyph=Glyph::Sun/> }.into_any()
                } else {
                    view! { <Icon glyph=Glyph::Moon/> }.into_any()
                }}
            </button>
        </header>
    }
}

#[component]
fn TokenPrompt() -> impl IntoView {
    let store = use_store();
    let value = RwSignal::new(String::new());
    let submit = move || {
        let token = value.get_untracked();
        let token = token.trim();
        if !token.is_empty() {
            store.set_token(Some(token.to_owned()));
            value.set(String::new());
        }
    };
    view! {
        <Show when=move || store.need_token.get()>
            <div class="modal-backdrop">
                <form
                    class="modal"
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby="token-title"
                    on:submit=move |event| {
                        event.prevent_default();
                        submit();
                    }
                >
                    <h2 id="token-title">"API token"</h2>
                    <p class="muted">
                        {move || if store.token.get().is_some() {
                            "The server refused this token. Enter the right one."
                        } else {
                            "This server needs an API token (--api-token). It is kept for this browser tab only."
                        }}
                    </p>
                    <input
                        class="input"
                        type="password"
                        autocomplete="off"
                        autofocus
                        aria-label="API token"
                        prop:value=move || value.get()
                        on:input=move |event| value.set(event_target_value(&event))
                    />
                    <div class="modal-actions">
                        <button class="button primary" type="submit">"Continue"</button>
                    </div>
                </form>
            </div>
        </Show>
    }
}
