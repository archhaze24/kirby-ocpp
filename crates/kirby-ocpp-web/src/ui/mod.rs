//! Components and helpers shared by the screens. Everything that comes from a station or a CSMS
//! is shown as text.

mod icons;
mod text;
pub mod time;
mod widgets;

use std::cell::Cell;

use leptos::prelude::*;

pub use icons::{Glyph, Icon};
pub use text::{count_noun, sentence_case, short_id};
pub use widgets::{CopyButton, PreciseTime, Time};

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// A DOM id that no other element of the page has, for `aria-describedby` and `for`.
pub fn unique_id(prefix: &str) -> String {
    let n = NEXT_ID.with(|next| {
        let n = next.get();
        next.set(n + 1);
        n
    });
    format!("{prefix}-{n}")
}

/// `ocpp2.1` as `2.1`; other values unchanged.
pub fn protocol_label(protocol: &str) -> String {
    protocol.strip_prefix("ocpp").unwrap_or(protocol).to_owned()
}

/// A round marker in the color of a state.
#[component]
pub fn Dot(
    #[prop(into)] class: Signal<&'static str>,
    #[prop(into, optional)] title: String,
) -> impl IntoView {
    view! { <span class=move || format!("dot dot-{}", class.get()) title=title.clone() aria-hidden="true"></span> }
}

/// A small label such as the protocol version.
#[component]
pub fn Badge(
    #[prop(into)] text: Signal<String>,
    #[prop(into, optional)] tone: String,
) -> impl IntoView {
    view! { <span class=format!("badge {tone}")>{move || text.get()}</span> }
}

/// An empty-state line.
#[component]
pub fn Empty(children: Children) -> impl IntoView {
    view! { <p class="empty">{children()}</p> }
}

/// An error message that stays in view until the cause is fixed.
#[component]
pub fn ErrorLine(#[prop(into)] text: Signal<Option<String>>) -> impl IntoView {
    view! {
        <Show when=move || text.get().is_some()>
            <p class="error" role="alert">{move || text.get().unwrap_or_default()}</p>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocols_read_without_the_prefix() {
        assert_eq!(protocol_label("ocpp1.6"), "1.6");
        assert_eq!(protocol_label("ocpp2.0.1"), "2.0.1");
        assert_eq!(protocol_label("other"), "other");
        assert_eq!(protocol_label(""), "");
    }
}
