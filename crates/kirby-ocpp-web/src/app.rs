//! The page frame: header, the main area and the token prompt.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ApiError, StationList};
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
            <a class="brand" href=Route::Fleet.hash() aria-label="kirby-ocpp">
                <svg class="brand-mark" viewBox="0 0 32 32" aria-hidden="true">
                    <rect class="brand-mark-bg" width="32" height="32" rx="7"/>
                    <path class="brand-mark-fg" d="M18 5 9 18h6l-1 9 9-13h-6z"/>
                </svg>
                <span class="brand-name">"kirby-ocpp"</span>
            </a>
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

/// What the token prompt says under its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenState {
    Idle,
    Empty,
    Checking,
    Refused,
    Unreachable,
}

#[component]
fn TokenPrompt() -> impl IntoView {
    let store = use_store();
    let value = RwSignal::new(String::new());
    let state = RwSignal::new(TokenState::Idle);
    // A token kept from earlier that the server refuses is reported as refused at once.
    Effect::new(move |_| {
        if store.need_token.get() && store.token.get_untracked().is_some() {
            state.set(TokenState::Refused);
        }
    });
    // The token is tried before the prompt closes, so a wrong one says so right here.
    let submit = move || {
        let token = value.get_untracked().trim().to_owned();
        if state.get_untracked() == TokenState::Checking {
            return;
        }
        if token.is_empty() {
            state.set(TokenState::Empty);
            return;
        }
        state.set(TokenState::Checking);
        spawn_local(async move {
            match api::request_json::<StationList>("GET", "/v1/stations", None, Some(&token)).await
            {
                Err(ApiError::Unauthorized) => {
                    state.try_set(TokenState::Refused);
                }
                Err(ApiError::Network(_)) => {
                    state.try_set(TokenState::Unreachable);
                }
                Ok(_) | Err(ApiError::Http { .. }) => {
                    state.try_set(TokenState::Idle);
                    value.try_set(String::new());
                    store.set_token(Some(token));
                }
            }
        });
    };
    let message = move || match state.get() {
        TokenState::Idle => None,
        TokenState::Checking => Some(("muted", "Checking the token…")),
        TokenState::Empty => Some(("field-error", "Enter the token first.")),
        TokenState::Refused => Some((
            "field-error",
            "The server does not accept this token. Check the value given to --api-token.",
        )),
        TokenState::Unreachable => Some((
            "field-error",
            "The server cannot be reached. Check that kirby-ocpp still runs, then try again.",
        )),
    };
    view! {
        <Show when=move || store.need_token.get()>
            <div class="modal-backdrop">
                <form
                    class="modal"
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby="token-title"
                    aria-describedby="token-intro"
                    on:submit=move |event| {
                        event.prevent_default();
                        submit();
                    }
                >
                    <h2 id="token-title">"API token"</h2>
                    <p class="muted" id="token-intro">
                        "This emulator was started with an API token (--api-token). The page keeps it for this browser tab only."
                    </p>
                    <label class="field token-field">
                        <span class="field-label">"Token"</span>
                        <input
                            class="input"
                            type="password"
                            autocomplete="off"
                            spellcheck="false"
                            autofocus
                            placeholder="Paste the token"
                            aria-invalid=move || matches!(state.get(), TokenState::Refused | TokenState::Empty).to_string()
                            aria-describedby="token-message"
                            prop:value=move || value.get()
                            on:input=move |event| {
                                value.set(event_target_value(&event));
                                if state.get_untracked() != TokenState::Checking {
                                    state.set(TokenState::Idle);
                                }
                            }
                        />
                        <span id="token-message" role="alert" class=move || message().map_or("field-error", |m| m.0)>
                            {move || message().map(|m| m.1)}
                        </span>
                    </label>
                    <div class="modal-actions">
                        <button
                            class="button primary"
                            type="submit"
                            disabled=move || state.get() == TokenState::Checking
                        >"Continue"</button>
                    </div>
                </form>
            </div>
        </Show>
    }
}
