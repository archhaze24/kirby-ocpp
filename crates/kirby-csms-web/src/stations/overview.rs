//! Overview of one station: connection, boot data, connector grid and its transactions.

use leptos::prelude::*;
use serde_json::Value;

use super::quick::{self, QuickButton};
use crate::api::{StationDetail, Transaction, TransactionList, encode};
use crate::route::{Route, Tab};
use crate::store::{Prefill, use_fetch, use_store, use_tx_fetch};
use crate::transactions::{Columns, StopAction, TxTable};
use crate::ui::{Empty, ErrorLine, Glyph, Section, Time, energy, place, power, status_class};
use crate::util::{clean, when};

const OFFLINE: &str = "The station is offline.";

/// One connector tile.
#[derive(Debug, Clone, PartialEq)]
struct Tile {
    label: String,
    status: String,
    detail: Option<String>,
    at: Option<String>,
    meter: Option<String>,
    evse: Option<u32>,
    /// `None` for the entry of the station itself (connector 0), which has no quick actions.
    connector: Option<u32>,
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// The tiles of a station: EVSEs and connectors of a 2.x station, connectors of a 1.6 station,
/// or the plain status map of the station object when the state has nothing yet.
fn tiles(detail: &StationDetail) -> Vec<Tile> {
    let state = detail.state.as_ref().unwrap_or(&Value::Null);
    let mut tiles = Vec::new();
    if let Some(evses) = state["v2"]["evses"].as_object() {
        for (evse, body) in evses {
            let meter = {
                let reading = &state["v2"]["meters"][evse];
                let energy_wh = reading["energy_wh"].as_f64().map(energy);
                let power_w = reading["power_w"].as_f64().map(power);
                match (energy_wh, power_w) {
                    (Some(e), Some(p)) => Some(format!("{e} · {p}")),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            };
            if let Some(connectors) = body["connectors"].as_object() {
                for (connector, one) in connectors {
                    let evse_no = evse.parse::<u32>().ok();
                    let connector_no = connector.parse::<u32>().ok();
                    tiles.push(Tile {
                        label: place(evse_no, connector_no),
                        status: one["status"].as_str().unwrap_or("Unknown").to_owned(),
                        detail: None,
                        at: one["timestamp"].as_str().map(str::to_owned),
                        meter: meter.clone(),
                        evse: evse_no,
                        connector: connector_no,
                    });
                }
            }
        }
    } else if let Some(connectors) = state["connectors"].as_object().filter(|c| !c.is_empty()) {
        for (connector, one) in connectors {
            let error = one["error_code"].as_str().filter(|code| *code != "NoError");
            let info = one["info"].as_str();
            tiles.push(connector_tile(
                connector,
                one["status"].as_str().unwrap_or("Unknown"),
                match (error, info) {
                    (Some(error), Some(info)) => Some(format!("{error}: {info}")),
                    (Some(only), None) | (None, Some(only)) => Some(only.to_owned()),
                    (None, None) => None,
                },
                one["timestamp"].as_str().map(str::to_owned),
            ));
        }
    } else {
        for (connector, status) in &detail.station.connectors {
            tiles.push(connector_tile(connector, status, None, None));
        }
    }
    tiles
}

/// A tile of a 1.6 connector; connector `0` is the station as a whole.
fn connector_tile(
    connector: &str,
    status: &str,
    detail: Option<String>,
    at: Option<String>,
) -> Tile {
    let number = connector.parse::<u32>().ok().filter(|n| *n > 0);
    Tile {
        label: if connector == "0" {
            "Station".to_owned()
        } else {
            place(None, connector.parse::<u32>().ok())
        },
        status: status.to_owned(),
        detail,
        at,
        meter: None,
        evse: None,
        connector: number,
    }
}

/// Boot data as label and value, in reading order; unknown values are left out.
fn boot_rows(detail: &StationDetail) -> Vec<(&'static str, String)> {
    let boot = detail
        .state
        .as_ref()
        .map_or(&Value::Null, |state| &state["boot"]);
    [
        ("Vendor", "vendor"),
        ("Model", "model"),
        ("Firmware", "firmware_version"),
        ("Charge point serial", "charge_point_serial_number"),
        ("Charge box serial", "charge_box_serial_number"),
        ("Meter type", "meter_type"),
        ("Meter serial", "meter_serial_number"),
        ("ICCID", "iccid"),
        ("IMSI", "imsi"),
        ("Registration", "registration"),
        ("Heartbeat interval", "interval"),
        ("Booted", "booted_at"),
    ]
    .into_iter()
    .filter_map(|(label, key)| {
        let value = text(&boot[key])?;
        let value = if key == "booted_at" {
            when(&value)
        } else if key == "interval" {
            format!("{value} s")
        } else {
            clean(&value)
        };
        Some((label, value))
    })
    .collect()
}

#[component]
pub fn OverviewTab(id: String) -> impl IntoView {
    let store = use_store();
    let detail = {
        let id = id.clone();
        use_fetch::<StationDetail>(move || format!("/v1/stations/{}", encode(&id)))
    };
    let transactions = {
        let id = id.clone();
        use_tx_fetch::<TransactionList>(move || format!("/v1/transactions?station={}", encode(&id)))
    };
    let station = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id).unwrap_or_default())
    };
    let protocol = Memo::new(move |_| {
        station
            .get()
            .protocol
            .unwrap_or_else(|| "ocpp1.6".to_owned())
    });
    // The quick actions need the action table: a button whose action the table lacks is hidden.
    Effect::new(move |_| {
        let protocol = protocol.get();
        leptos::task::spawn_local(async move {
            let _ = store.ensure_actions(&protocol).await;
        });
    });
    let has_action = move |name: &str| {
        store.actions.with(|tables| {
            tables
                .get(&protocol.get())
                .is_some_and(|table| table.actions.iter().any(|a| a.name == name))
        })
    };
    let blocked = Signal::derive(move || (!station.get().connected).then_some(OFFLINE));
    let open = {
        let id = id.clone();
        move |action: String, values: Vec<(String, String)>| {
            store.prefill.set(Some(Prefill {
                station: id.clone(),
                action,
                values,
            }));
            store.navigate(&Route::station(&id, Tab::Commands));
        }
    };
    let open_stop = open.clone();
    let stop = StopAction {
        blocked,
        on_stop: Callback::new(move |transaction: String| {
            open_stop(
                quick::names(&protocol.get_untracked()).1.to_owned(),
                vec![("transactionId".to_owned(), transaction)],
            );
        }),
    };
    let can_stop = Memo::new(move |_| has_action(quick::names(&protocol.get()).1));

    let tile_list = Memo::new(move |_| detail.data.with(|d| d.as_ref().map_or_default(tiles)));
    let boot = Memo::new(move |_| detail.data.with(|d| d.as_ref().map_or_default(boot_rows)));
    let active = Memo::new(move |_| {
        transactions.data.with(|d| {
            d.as_ref().map_or_default(|list| {
                list.transactions
                    .iter()
                    .filter(|t| t.status == "active")
                    .cloned()
                    .collect::<Vec<_>>()
            })
        })
    });
    let recent = Memo::new(move |_| {
        transactions.data.with(|d| {
            d.as_ref().map_or_default(|list| {
                let mut stopped: Vec<Transaction> = list
                    .transactions
                    .iter()
                    .filter(|t| t.status != "active")
                    .cloned()
                    .collect();
                stopped.reverse();
                stopped.truncate(5);
                stopped
            })
        })
    });
    let facts = Memo::new(move |_| {
        detail.data.with(|d| {
            d.as_ref().map_or_default(|d| {
                let heartbeat = d
                    .state
                    .as_ref()
                    .and_then(|s| s["last_heartbeat_at"].as_str().map(str::to_owned));
                vec![
                    (
                        "Connection",
                        if d.station.connected {
                            "Connected"
                        } else {
                            "Disconnected"
                        }
                        .to_owned(),
                        None,
                    ),
                    (
                        if d.station.connected {
                            "Remote address"
                        } else {
                            "Last address"
                        },
                        d.station
                            .remote_addr
                            .clone()
                            .unwrap_or_else(|| "-".to_owned()),
                        None,
                    ),
                    ("CALLs received", d.station.received_calls.to_string(), None),
                    ("Last heartbeat answered", String::new(), Some(heartbeat)),
                    (
                        "Security events",
                        d.station.security_events.to_string(),
                        None,
                    ),
                ]
            })
        })
    });
    view! {
        <div class="overview">
            <ErrorLine text=detail.error/>
            <div class="cards">
                <Section title="Connection">
                    <dl class="facts">
                        <For each=move || facts.get() key=|(label, _, _)| *label children=move |(label, value, time)| view! {
                            <dt>{label}</dt>
                            <dd>{match time {
                                Some(Some(ts)) => view! { <Time ts=ts/> }.into_any(),
                                Some(None) => "None yet".into_any(),
                                None => value.into_any(),
                            }}</dd>
                        }/>
                    </dl>
                </Section>
                <Section title="Boot">
                    <Show when=move || boot.with(Vec::is_empty)>
                        <Empty>"No BootNotification received yet."</Empty>
                    </Show>
                    <dl class="facts">
                        <For each=move || boot.get() key=|(label, _)| *label children=move |(label, value)| view! {
                            <dt>{label}</dt><dd>{value}</dd>
                        }/>
                    </dl>
                </Section>
            </div>
            <Section title="Connectors">
                <Show when=move || tile_list.with(Vec::is_empty)>
                    <Empty>"No connector status reported yet."</Empty>
                </Show>
                <div class="tiles">
                    <For each=move || tile_list.get() key=|tile| tile.label.clone() children=move |tile| {
                        let class = format!("tile tile-{}", status_class(&tile.status));
                        let start_open = open.clone();
                        let unlock_open = open.clone();
                        let (evse, connector) = (tile.evse, tile.connector);
                        let actions = connector.map(|_| view! {
                            <div class="tile-actions">
                                <Show when=move || has_action(quick::names(&protocol.get()).0)>
                                    <QuickButton
                                        glyph=Glyph::Play
                                        label="Start"
                                        title="Open the start command for this connector"
                                        blocked=blocked
                                        on_click=Callback::new({
                                            let start_open = start_open.clone();
                                            move |()| {
                                                let protocol = protocol.get_untracked();
                                                start_open(
                                                    quick::names(&protocol).0.to_owned(),
                                                    quick::start_values(&protocol, evse, connector),
                                                );
                                            }
                                        })
                                    />
                                </Show>
                                <Show when=move || has_action(quick::UNLOCK)>
                                    <QuickButton
                                        glyph=Glyph::Unlock
                                        label="Unlock"
                                        title="Open the unlock command for this connector"
                                        blocked=blocked
                                        on_click=Callback::new({
                                            let unlock_open = unlock_open.clone();
                                            move |()| {
                                                let protocol = protocol.get_untracked();
                                                unlock_open(
                                                    quick::UNLOCK.to_owned(),
                                                    quick::unlock_values(&protocol, evse, connector),
                                                );
                                            }
                                        })
                                    />
                                </Show>
                            </div>
                        });
                        view! {
                            <div class=class>
                                <div class="tile-head">
                                    <span class="tile-label">{tile.label.clone()}</span>
                                    <span class=format!("chip chip-{}", status_class(&tile.status))>{tile.status.clone()}</span>
                                </div>
                                {tile.at.clone().map(|at| view! { <div class="tile-time">"Since " <Time ts=at/></div> })}
                                {tile.detail.clone().map(|d| view! { <div class="tile-note">{clean(&d)}</div> })}
                                {tile.meter.clone().map(|m| view! { <div class="tile-note">{m}</div> })}
                                {actions}
                            </div>
                        }
                    }/>
                </div>
            </Section>
            <Section title="Active transactions">
                <Show when=move || active.with(Vec::is_empty)>
                    <Empty>"No transaction is running."</Empty>
                </Show>
                <Show when=move || !active.with(Vec::is_empty)>
                    {move || {
                        let columns = Columns { station: false, stopped: false, status: false };
                        if can_stop.get() {
                            view! { <TxTable rows=active columns=columns stop=stop/> }.into_any()
                        } else {
                            view! { <TxTable rows=active columns=columns/> }.into_any()
                        }
                    }}
                </Show>
            </Section>
            <Show when=move || !recent.with(Vec::is_empty)>
                <Section title="Recent transactions">
                    <TxTable rows=recent columns=Columns { station: false, stopped: true, status: true }/>
                </Section>
            </Show>
        </div>
    }
}
