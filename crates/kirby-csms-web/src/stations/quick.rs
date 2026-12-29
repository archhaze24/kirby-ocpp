//! Quick actions of the overview: Start and Unlock on a connector, Stop on a transaction. Each
//! one opens the Commands tab with the action and its fields filled in; nothing is sent until the
//! user presses Send there.

use leptos::prelude::*;

use crate::ui::{Glyph, Icon};

pub const UNLOCK: &str = "UnlockConnector";

/// The action names of a protocol: `(start, stop)`.
pub fn names(protocol: &str) -> (&'static str, &'static str) {
    if protocol.starts_with("ocpp1.6") {
        ("RemoteStartTransaction", "RemoteStopTransaction")
    } else {
        ("RequestStartTransaction", "RequestStopTransaction")
    }
}

fn value(name: &str, number: u32) -> (String, String) {
    (name.to_owned(), number.to_string())
}

/// The fields of Start for a connector: the connector of a 1.6 station, the EVSE of a 2.x one.
pub fn start_values(
    protocol: &str,
    evse: Option<u32>,
    connector: Option<u32>,
) -> Vec<(String, String)> {
    if protocol.starts_with("ocpp1.6") {
        connector
            .map(|c| value("connectorId", c))
            .into_iter()
            .collect()
    } else {
        evse.map(|e| value("evseId", e)).into_iter().collect()
    }
}

/// The fields of Unlock for a connector.
pub fn unlock_values(
    protocol: &str,
    evse: Option<u32>,
    connector: Option<u32>,
) -> Vec<(String, String)> {
    if protocol.starts_with("ocpp1.6") {
        connector
            .map(|c| value("connectorId", c))
            .into_iter()
            .collect()
    } else {
        [
            evse.map(|e| value("evseId", e)),
            connector.map(|c| value("connectorId", c)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// A small button with an icon for one quick action.
#[component]
pub fn QuickButton(
    glyph: Glyph,
    #[prop(into)] label: String,
    #[prop(into)] title: String,
    /// Why the button does not work right now; the button is disabled while this is set.
    #[prop(into)]
    blocked: Signal<Option<&'static str>>,
    on_click: Callback<()>,
) -> impl IntoView {
    view! {
        <button
            class="button small quick"
            type="button"
            title=move || blocked.get().map_or_else(|| title.clone(), str::to_owned)
            disabled=move || blocked.get().is_some()
            on:click=move |_| on_click.run(())
        >
            <Icon glyph=glyph/>
            {label}
        </button>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_protocol() {
        assert_eq!(
            names("ocpp1.6"),
            ("RemoteStartTransaction", "RemoteStopTransaction")
        );
        assert_eq!(names("ocpp2.0.1").0, "RequestStartTransaction");
        assert_eq!(names("ocpp2.1").1, "RequestStopTransaction");
    }

    #[test]
    fn start_fills_the_connector_of_1_6_and_the_evse_of_2_x() {
        assert_eq!(
            start_values("ocpp1.6", None, Some(2)),
            [("connectorId".to_owned(), "2".to_owned())]
        );
        assert_eq!(
            start_values("ocpp2.1", Some(1), Some(1)),
            [("evseId".to_owned(), "1".to_owned())]
        );
        assert_eq!(start_values("ocpp2.1", None, None), Vec::new());
    }

    #[test]
    fn unlock_fills_evse_and_connector_of_2_x() {
        assert_eq!(
            unlock_values("ocpp1.6", None, Some(1)),
            [("connectorId".to_owned(), "1".to_owned())]
        );
        assert_eq!(
            unlock_values("ocpp2.0.1", Some(2), Some(1)),
            [
                ("evseId".to_owned(), "2".to_owned()),
                ("connectorId".to_owned(), "1".to_owned())
            ]
        );
    }
}
