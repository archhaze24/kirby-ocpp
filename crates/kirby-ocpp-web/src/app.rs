//! The page frame: header, the main area and the token prompt.

use leptos::ev;
use leptos::prelude::*;

use crate::fleet::FleetView;
use crate::route::Route;
use crate::station::StationRoute;
use crate::store::{Link, Store, use_store};
use crate::ui::{Glyph, Icon};
use crate::util::{self, clean};

const THEME_KEY: &str = "kirby-ocpp-theme";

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
        Route::Fleet => "kirby-ocpp".to_owned(),
        Route::Station { id, .. } => format!("{} · kirby-ocpp", clean(id)),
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
    Effect::new(move |previous: Option<Option<String>>| {
        let route = store.route.get();
        let station = store.station_id.get();
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            document.set_title(&page_title(&route));
            // Only a change of station scrolls to the top: a tab change keeps its place.
            if previous.is_some_and(|before| before != station) {
                request_animation_frame(move || {
                    if let Ok(Some(main)) = document.query_selector(".main") {
                        main.set_scroll_top(0);
                    }
                });
            }
        }
        station
    });

    view! {
        <Header/>
        <main class="main">
            {move || match store.station_id.get() {
                Some(id) => view! { <StationRoute id=id/> }.into_any(),
                None => view! { <FleetView/> }.into_any(),
            }}
        </main>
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
    let live = move || match store.live.get() {
        Link::Open => ("live", "Live"),
        Link::Connecting => ("connecting", "Connecting"),
        Link::Reconnecting => ("reconnecting", "Reconnecting"),
    };
    view! {
        <header class="topbar">
            <a class="brand" href=Route::Fleet.hash()>"kirby-ocpp"</a>
            <span class="version">{move || {
                let version = store.version.get();
                if version.is_empty() { String::new() } else { format!("v{version}") }
            }}</span>
            <nav class="views" aria-label="Views">
                <a
                    class="view-button"
                    href=Route::Fleet.hash()
                    class:active=move || store.station_id.get().is_none()
                    aria-current=move || store.station_id.get().is_none().then_some("page")
                >"Stations"</a>
            </nav>
            <span class="spacer"></span>
            <span
                class=move || format!("live live-{}", live().0)
                role="status"
                title="The connection of this page to the emulator's event stream"
            >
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
                            "This emulator needs an API token (--api-token). It is kept for this browser tab only."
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
