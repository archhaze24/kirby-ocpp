//! Components and helpers shared by the screens. Everything that comes from a station is shown as
//! text.

mod icons;
mod text;
pub mod time;
mod widgets;

use leptos::prelude::*;

pub use icons::{Glyph, Icon};
pub use text::{count_noun, place, sentence_case, short_id};
pub use widgets::{ConfirmButton, CopyButton, Flash, LongId, PreciseTime, Time};

/// `ocpp2.1` as `2.1`; other values unchanged, `none` for a station without a subprotocol.
pub fn protocol_label(protocol: Option<&str>) -> String {
    protocol.map_or_else(
        || "none".to_owned(),
        |p| p.strip_prefix("ocpp").unwrap_or(p).to_owned(),
    )
}

/// The line under a station id: vendor and model, or what is known about the connection.
pub fn station_subtitle(station: &crate::api::Station) -> String {
    use crate::util::clean;
    match (&station.vendor, &station.model) {
        (Some(vendor), Some(model)) => clean(&format!("{model} by {vendor}")),
        (Some(only), None) | (None, Some(only)) => clean(only),
        (None, None) if station.connected => "Booting".to_owned(),
        (None, None) => "Offline".to_owned(),
    }
}

/// The CSS class of a connector status: the part of the status name that decides the color.
pub fn status_class(status: &str) -> &'static str {
    match status {
        "Available" => "ok",
        "Charging" | "Occupied" => "active",
        "Preparing" | "SuspendedEV" | "SuspendedEVSE" | "Finishing" => "busy",
        "Reserved" => "info",
        "Faulted" => "bad",
        "Unavailable" => "off",
        _ => "idle",
    }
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

/// A section with a title and optional actions at the right of the title.
#[component]
pub fn Section(
    #[prop(into)] title: String,
    #[prop(optional, into)] actions: Option<ViewFn>,
    children: Children,
) -> impl IntoView {
    view! {
        <section class="section">
            <header class="section-head">
                <h3>{title}</h3>
                <div class="section-actions">{actions.map(|actions| actions.run())}</div>
            </header>
            {children()}
        </section>
    }
}

/// Whole watt-hours as `12.34 kWh` and watts as `7.4 kW` (or the plain unit below 1000).
pub fn energy(wh: f64) -> String {
    if wh.abs() >= 1000.0 {
        format!("{:.2} kWh", wh / 1000.0)
    } else {
        format!("{wh:.0} Wh")
    }
}

pub fn power(w: f64) -> String {
    if w.abs() >= 1000.0 {
        format!("{:.2} kW", w / 1000.0)
    } else {
        format!("{w:.0} W")
    }
}

/// A stop reading takes precedence over the last sample once the transaction ends.
#[allow(clippy::cast_precision_loss)]
fn register_wh(tx: &crate::api::Transaction) -> Option<f64> {
    if tx.status == "stopped" {
        tx.meter_stop.map(|stop| stop as f64).or(tx.energy_wh)
    } else {
        tx.energy_wh
    }
}

/// A missing start or a meter reset leaves the delivered energy unknown.
#[allow(clippy::cast_precision_loss)]
pub fn delivered_wh(tx: &crate::api::Transaction) -> Option<f64> {
    let delivered = register_wh(tx)? - tx.meter_start? as f64;
    (delivered >= 0.0).then_some(delivered)
}

pub fn transaction_energy(tx: &crate::api::Transaction) -> Option<String> {
    delivered_wh(tx)
        .map(energy)
        .or_else(|| register_wh(tx).map(|wh| format!("Meter {}", energy(wh))))
}

/// `1.23 EUR` style amount.
pub fn money(amount: f64, currency: &str) -> String {
    format!("{amount:.2} {currency}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivered_energy_needs_a_start_and_a_non_decreasing_register() {
        let mut tx = crate::api::Transaction {
            status: "active".into(),
            energy_wh: Some(5_125.0),
            ..Default::default()
        };
        assert_eq!(delivered_wh(&tx), None);
        assert_eq!(transaction_energy(&tx).as_deref(), Some("Meter 5.12 kWh"));
        tx.meter_start = Some(6_000);
        assert_eq!(delivered_wh(&tx), None);
        tx.meter_start = Some(5_125);
        assert_eq!(delivered_wh(&tx), Some(0.0));
        assert_eq!(transaction_energy(&tx).as_deref(), Some("0 Wh"));
        tx.meter_stop = Some(5_300);
        assert_eq!(delivered_wh(&tx), Some(0.0));
        tx.status = "stopped".into();
        assert_eq!(delivered_wh(&tx), Some(175.0));
    }

    #[test]
    fn vendor_and_model_read_as_one_phrase() {
        let mut station = crate::api::Station {
            vendor: Some("Acme".to_owned()),
            model: Some("Wallbox 22".to_owned()),
            connected: true,
            ..crate::api::Station::default()
        };
        assert_eq!(station_subtitle(&station), "Wallbox 22 by Acme");
        station.model = None;
        assert_eq!(station_subtitle(&station), "Acme");
        station.vendor = None;
        assert_eq!(station_subtitle(&station), "Booting");
    }

    #[test]
    fn statuses_have_tones() {
        assert_eq!(status_class("Available"), "ok");
        assert_eq!(status_class("Charging"), "active");
        assert_eq!(status_class("Occupied"), "active");
        assert_eq!(status_class("SuspendedEVSE"), "busy");
        assert_eq!(status_class("Reserved"), "info");
        assert_eq!(status_class("Faulted"), "bad");
        assert_eq!(status_class("Unavailable"), "off");
    }
}
