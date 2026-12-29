//! Overview of one station: its connectors with what runs on them, the transactions, then the
//! details of the station (connection and boot data), most important first.

use leptos::prelude::*;
use serde_json::Value;

use super::quick::{self, QuickButton};
use super::report::DeviceReport;
use super::v21::{self, V21Section};
use crate::api::{StationDetail, Transaction, TransactionList, encode};
use crate::route::{Route, Tab};
use crate::store::{Prefill, use_fetch, use_store, use_tx_fetch};
use crate::transactions::{Columns, StopAction, TxTable};
use crate::ui::{
    Empty, ErrorLine, Glyph, Section, Time, energy, place, power, short_id, status_class,
    transaction_energy,
};
use crate::util::{clean, when};

const OFFLINE: &str = "The station is offline.";

/// The transaction running on a tile, as the tile shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Running {
    id: String,
    token: Option<String>,
    energy: Option<String>,
    power: Option<String>,
    started_at: Option<String>,
}

/// One connector tile.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Tile {
    label: String,
    status: String,
    detail: Option<String>,
    at: Option<String>,
    /// The latest meter reading of the EVSE (2.x), shown while no transaction runs.
    meter: Option<String>,
    evse: Option<u32>,
    /// `None` for the entry of the station itself (connector 0), which has no quick actions.
    connector: Option<u32>,
    running: Option<Running>,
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
                        running: None,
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
        running: None,
    }
}

/// The running transaction on a tile: on its EVSE (2.x) or its connector (1.6).
fn tx_for<'a>(tile: &Tile, active: &'a [Transaction]) -> Option<&'a Transaction> {
    tile.connector?;
    active.iter().find(|tx| match tile.evse {
        Some(evse) => {
            tx.evse == Some(evse) && tx.connector.is_none_or(|c| Some(c) == tile.connector)
        }
        None => tx.connector == tile.connector,
    })
}

/// The tiles with the transaction that runs on each.
fn with_running(mut tiles: Vec<Tile>, active: &[Transaction]) -> Vec<Tile> {
    for tile in &mut tiles {
        tile.running = tx_for(tile, active).map(|tx| Running {
            id: tx.id.clone(),
            token: tx.id_tag.clone(),
            energy: transaction_energy(tx),
            power: tx.power_w.map(power),
            started_at: tx.started_at.clone(),
        });
    }
    tiles
}

/// Why Start cannot work on a connector in this status.
fn start_blocked(status: &str) -> Option<&'static str> {
    match status {
        "Faulted" => Some("The connector is faulted."),
        "Unavailable" => Some("The connector is unavailable."),
        _ => None,
    }
}

/// Boot data as label and value, in reading order; unknown values are left out. Vendor and
/// model are in the page header.
fn boot_rows(detail: &StationDetail) -> Vec<(&'static str, String)> {
    let boot = detail
        .state
        .as_ref()
        .map_or(&Value::Null, |state| &state["boot"]);
    [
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
    let open_report = {
        let open = open.clone();
        Callback::new(move |()| open("GetBaseReport".to_owned(), Vec::new()))
    };
    let on_stop = Callback::new(move |transaction: String| {
        open_stop(
            quick::names(&protocol.get_untracked()).1.to_owned(),
            vec![("transactionId".to_owned(), transaction)],
        );
    });
    let stop = StopAction { blocked, on_stop };
    let can_stop = Memo::new(move |_| has_action(quick::names(&protocol.get()).1));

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
    let tile_list = Memo::new(move |_| {
        let tiles = detail.data.with(|d| d.as_ref().map_or_default(tiles));
        active.with(|list| with_running(tiles, list))
    });
    let boot = Memo::new(move |_| detail.data.with(|d| d.as_ref().map_or_default(boot_rows)));
    let reports = Memo::new(move |_| {
        detail.data.with(|d| {
            d.as_ref()
                .and_then(|d| d.state.as_ref())
                .map_or_default(v21::read)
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
                        if d.station.connected {
                            "Remote address"
                        } else {
                            "Last address"
                        },
                        d.station
                            .remote_addr
                            .clone()
                            .unwrap_or_else(|| "—".to_owned()),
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
            <Section title="Connectors">
                <Show when=move || tile_list.with(Vec::is_empty)>
                    <Empty>"No connector status reported yet."</Empty>
                </Show>
                <div class="tiles">
                    <For each=move || tile_list.get() key=Clone::clone children=move |tile| {
                        let tone = status_class(&tile.status);
                        let start_open = open.clone();
                        let unlock_open = open.clone();
                        let (evse, connector) = (tile.evse, tile.connector);
                        let running_id = tile.running.as_ref().map(|r| r.id.clone());
                        let start_reason = start_blocked(&tile.status);
                        let start_blocked = Signal::derive(move || blocked.get().or(start_reason));
                        let actions = connector.map(|_| {
                            // A connector with a transaction offers Stop; any other offers Start.
                            let lead = match running_id.clone() {
                                Some(tx) => view! {
                                    <Show when=move || can_stop.get()>
                                        <QuickButton
                                            glyph=Glyph::Stop
                                            label="Stop"
                                            title="Open the stop command for this transaction"
                                            blocked=blocked
                                            on_click=Callback::new({
                                                let tx = tx.clone();
                                                move |()| on_stop.run(tx.clone())
                                            })
                                        />
                                    </Show>
                                }
                                .into_any(),
                                None => view! {
                                    <Show when=move || has_action(quick::names(&protocol.get()).0)>
                                        <QuickButton
                                            glyph=Glyph::Play
                                            label="Start"
                                            title="Open the start command for this connector"
                                            blocked=start_blocked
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
                                }
                                .into_any(),
                            };
                            view! {
                                <div class="tile-actions">
                                    {lead}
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
                            }
                        });
                        let body = match tile.running.clone() {
                            Some(running) => {
                                let id = clean(&running.id);
                                view! {
                                    <div class="tile-figures">
                                        <span class="tile-energy">{running.energy.unwrap_or_else(|| "No energy reading".to_owned())}</span>
                                        {running.power.map(|p| view! { <span class="tile-power">{p}</span> })}
                                    </div>
                                    <div class="tile-sub">
                                        <span class="mono" title=id.clone()>{short_id(&id)}</span>
                                        {running.token.map(|t| view! {
                                            <span class="sep" aria-hidden="true">" · "</span>
                                            <span class="mono" title="Token">{clean(&t)}</span>
                                        })}
                                        {running.started_at.map(|ts| view! {
                                            <span class="sep" aria-hidden="true">" · "</span>
                                            "since " <Time ts=ts/>
                                        })}
                                    </div>
                                }
                                .into_any()
                            }
                            None => view! {
                                {tile.meter.clone().map(|m| view! { <div class="tile-meter" title="Latest meter value">{m}</div> })}
                                {tile.at.clone().map(|at| view! { <div class="tile-sub">"Since " <Time ts=at/></div> })}
                            }
                            .into_any(),
                        };
                        view! {
                            <div class="tile" class:tile-running=tile.running.is_some()>
                                <div class="tile-head">
                                    <span class="tile-label">{tile.label.clone()}</span>
                                    <span class=format!("chip chip-{tone}")>{clean(&tile.status)}</span>
                                </div>
                                {body}
                                {tile.detail.clone().map(|d| view! {
                                    <div class="tile-note" class:tone-bad=tone == "bad">{clean(&d)}</div>
                                })}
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
            <V21Section reports=reports/>
            <Show when=move || protocol.with(|p| p.starts_with("ocpp2."))>
                <Section title="Device report" actions=move || view! {
                    <Show when=move || has_action("GetBaseReport")>
                        <button class="button small" type="button"
                            title=move || blocked.get().unwrap_or("Open GetBaseReport in Commands")
                            disabled=move || blocked.get().is_some()
                            on:click=move |_| open_report.run(())>
                            "Get base report"
                        </button>
                    </Show>
                }>
                    <DeviceReport detail=detail.data/>
                </Section>
            </Show>
            // The facts of the station come last: connection on the left, boot data on the right.
            <Section title="Station details">
                <div class="details">
                    <dl class="facts">
                        <For each=move || facts.get() key=Clone::clone children=move |(label, value, time)| view! {
                            <dt>{label}</dt>
                            <dd>{match time {
                                Some(Some(ts)) => view! { <Time ts=ts/> }.into_any(),
                                Some(None) => "None yet".into_any(),
                                None => value.into_any(),
                            }}</dd>
                        }/>
                    </dl>
                    <div>
                        <Show when=move || boot.with(Vec::is_empty)>
                            <Empty>"No BootNotification received yet."</Empty>
                        </Show>
                        <dl class="facts">
                            <For each=move || boot.get() key=Clone::clone children=move |(label, value)| view! {
                                <dt>{label}</dt><dd>{value}</dd>
                            }/>
                        </dl>
                    </div>
                </div>
            </Section>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(evse: Option<u32>, connector: Option<u32>) -> Tile {
        Tile {
            label: place(evse, connector),
            status: "Charging".to_owned(),
            detail: None,
            at: None,
            meter: None,
            evse,
            connector,
            running: None,
        }
    }

    fn tx(id: &str, evse: Option<u32>, connector: Option<u32>) -> Transaction {
        Transaction {
            id: id.to_owned(),
            evse,
            connector,
            status: "active".to_owned(),
            ..Transaction::default()
        }
    }

    #[test]
    fn a_tile_finds_the_transaction_on_its_connector() {
        let active = [tx("a", None, Some(1)), tx("b", None, Some(2))];
        assert_eq!(
            tx_for(&tile(None, Some(2)), &active).map(|t| t.id.as_str()),
            Some("b")
        );
        assert!(tx_for(&tile(None, Some(3)), &active).is_none());
        // 2.x: by EVSE, and by connector when the transaction names one.
        let active = [tx("c", Some(2), None), tx("d", Some(1), Some(2))];
        assert_eq!(
            tx_for(&tile(Some(2), Some(1)), &active).map(|t| t.id.as_str()),
            Some("c")
        );
        assert!(tx_for(&tile(Some(1), Some(1)), &active).is_none());
        assert_eq!(
            tx_for(&tile(Some(1), Some(2)), &active).map(|t| t.id.as_str()),
            Some("d")
        );
        // The station entry (connector 0) has no transaction.
        assert!(tx_for(&tile(None, None), &[tx("e", None, None)]).is_none());
    }

    #[test]
    fn a_running_tile_shows_delivered_energy_and_power() {
        let mut running = tx("a", None, Some(1));
        running.meter_start = Some(1000);
        running.energy_wh = Some(5200.0);
        running.power_w = Some(7200.0);
        running.id_tag = Some("TAG".to_owned());
        let tiles = with_running(vec![tile(None, Some(1)), tile(None, Some(2))], &[running]);
        let shown = tiles[0].running.as_ref().unwrap();
        assert_eq!(shown.energy.as_deref(), Some("4.20 kWh"));
        assert_eq!(shown.power.as_deref(), Some("7.20 kW"));
        assert_eq!(shown.token.as_deref(), Some("TAG"));
        assert!(tiles[1].running.is_none());
    }

    #[test]
    fn station_details_keep_serial_numbers_and_label_heartbeat_seconds() {
        let detail = StationDetail {
            state: Some(serde_json::json!({"boot":{
                "charge_point_serial_number": "1234567890123456789012345678901234567890",
                "charge_box_serial_number": null,
                "firmware_version": "v1\u{202e}7",
                "interval": 300
            }})),
            ..Default::default()
        };
        assert_eq!(
            boot_rows(&detail),
            [
                ("Firmware", "v1\u{fffd}7".to_owned()),
                (
                    "Charge point serial",
                    "1234567890123456789012345678901234567890".to_owned()
                ),
                ("Heartbeat interval", "300 s".to_owned())
            ]
        );
    }

    #[test]
    fn an_idle_evse_shows_meter_units_without_converting_the_register_to_delivery() {
        let detail = StationDetail {
            state: Some(serde_json::json!({"v2":{
                "evses":{"4":{"connectors":{"2":{"status":"Available"}}}},
                "meters":{"4":{"energy_wh": 12800.0,"power_w": 320.0}}
            }})),
            ..Default::default()
        };
        let tiles = tiles(&detail);
        let tile = tiles.first().unwrap();
        assert_eq!(tile.label, "EVSE 4 / connector 2");
        assert_eq!(tile.meter.as_deref(), Some("12.80 kWh · 320 W"));
    }

    #[test]
    fn start_waits_for_a_usable_connector() {
        assert!(start_blocked("Faulted").is_some());
        assert!(start_blocked("Unavailable").is_some());
        assert_eq!(start_blocked("Available"), None);
        assert_eq!(start_blocked("Preparing"), None);
    }
}
