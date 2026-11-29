//! Small interactive pieces shared by the screens: a time and a copy button.

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::icons::{Glyph, Icon};
use crate::util::{self, clean};

/// A timestamp by the time rule of the UI, the full time in the tooltip. A missing time is a dash.
#[component]
pub fn Time(#[prop(into)] ts: String) -> impl IntoView {
    if ts.is_empty() {
        return view! { <span class="muted">"-"</span> }.into_any();
    }
    let shown = util::when(&ts);
    let title = util::when_full(&ts);
    view! { <time datetime=clean(&ts) title=title>{shown}</time> }.into_any()
}

/// [`Time`] with milliseconds for today, for log rows.
#[component]
pub fn PreciseTime(#[prop(into)] ts: String) -> impl IntoView {
    if ts.is_empty() {
        return view! { <span class="muted">"-"</span> }.into_any();
    }
    let shown = util::when_precise(&ts);
    let title = util::when_full(&ts);
    view! { <time datetime=clean(&ts) title=title>{shown}</time> }.into_any()
}

/// A state that switches on for a while and falls back by itself. A newer switch-on restarts
/// the wait; the fall-back of an older one does nothing.
#[derive(Debug, Clone, Copy)]
pub struct Flash {
    on: RwSignal<bool>,
    generation: StoredValue<u32>,
}

impl Flash {
    pub fn new() -> Self {
        Self {
            on: RwSignal::new(false),
            generation: StoredValue::new(0),
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.get()
    }

    /// Switches on and off again after `ms` milliseconds.
    pub fn trigger(&self, ms: i32) {
        let this = *self;
        let mine = this.generation.try_update_value(|g| {
            *g += 1;
            *g
        });
        this.on.try_set(true);
        spawn_local(async move {
            util::sleep(ms).await;
            if this.generation.try_get_value() == mine {
                this.on.try_set(false);
            }
        });
    }
}

impl Default for Flash {
    fn default() -> Self {
        Self::new()
    }
}

/// Copies `text` and says so for a moment.
#[component]
pub fn CopyButton(
    #[prop(into)] text: Signal<String>,
    #[prop(optional, into)] label: String,
    #[prop(default = "Copy")] title: &'static str,
) -> impl IntoView {
    let done = Flash::new();
    let failed = Flash::new();
    let click = move |_| {
        let value = text.get_untracked();
        spawn_local(async move {
            if util::copy_text(&value).await {
                done.trigger(1500);
            } else {
                failed.trigger(2500);
            }
        });
    };
    let label = StoredValue::new(label);
    view! {
        <button
            class="button small copy"
            class:done=move || done.is_on()
            type="button"
            title=move || if failed.is_on() { "The browser refused to copy" } else { title }
            aria-label=title
            on:click=click
        >
            {move || {
                if done.is_on() {
                    view! { <Icon glyph=Glyph::Check/> }.into_any()
                } else {
                    view! { <Icon glyph=Glyph::Copy/> }.into_any()
                }
            }}
            {move || {
                let label = label.get_value();
                if failed.is_on() {
                    "Not copied".to_owned()
                } else if done.is_on() {
                    "Copied".to_owned()
                } else {
                    label
                }
            }}
        </button>
    }
}
