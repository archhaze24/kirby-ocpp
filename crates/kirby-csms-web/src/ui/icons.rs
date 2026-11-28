//! Inline SVG icons: line drawings on a 24 px grid in the text color. Inline markup keeps the
//! page free of external files, as the content security policy asks.

use leptos::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Menu,
    Moon,
    Sun,
    Copy,
    Check,
    Close,
    Play,
    Stop,
    Unlock,
    Plus,
}

/// One icon. It is decoration: the button around it carries the accessible name.
#[component]
pub fn Icon(glyph: Glyph) -> impl IntoView {
    let shapes = match glyph {
        Glyph::Menu => view! { <path d="M4 6h16M4 12h16M4 18h16"/> }.into_any(),
        Glyph::Moon => view! { <path d="M20 14.5A8 8 0 0 1 9.5 4 8 8 0 1 0 20 14.5z"/> }.into_any(),
        Glyph::Sun => view! {
            <circle cx="12" cy="12" r="4"/>
            <path d="M12 2.5v2M12 19.5v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2.5 12h2M19.5 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>
        }
        .into_any(),
        Glyph::Copy => view! {
            <rect x="9" y="9" width="11" height="11" rx="2"/>
            <path d="M5 15V6a2 2 0 0 1 2-2h9"/>
        }
        .into_any(),
        Glyph::Check => view! { <path d="M5 12.5l4.5 4.5L19 7.5"/> }.into_any(),
        Glyph::Close => view! { <path d="M6 6l12 12M18 6L6 18"/> }.into_any(),
        Glyph::Play => view! { <path d="M8 5l11 7-11 7z"/> }.into_any(),
        Glyph::Stop => view! { <rect x="6" y="6" width="12" height="12" rx="2"/> }.into_any(),
        Glyph::Unlock => view! {
            <rect x="5" y="11" width="14" height="9" rx="2"/>
            <path d="M8 11V8a4 4 0 0 1 7.5-2"/>
        }
        .into_any(),
        Glyph::Plus => view! { <path d="M12 5v14M5 12h14"/> }.into_any(),
    };
    view! {
        <svg
            class="icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            {shapes}
        </svg>
    }
}
