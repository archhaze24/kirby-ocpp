//! The transaction table shared by the Transactions view and the station overview. On narrow
//! screens every row turns into a compact card of three lines: who and which transaction, where
//! and with which token, then the numbers (see `transactions.css`).

use std::collections::HashMap;

use leptos::prelude::*;

use crate::api::Transaction;
use crate::route::{Route, Tab};
use crate::ui::{
    Glyph, Icon, LongId, Time, money, place, power, sentence_case, transaction_energy,
};
use crate::util::clean;

/// Which optional columns a table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    pub station: bool,
    pub stopped: bool,
    pub status: bool,
}

/// A Stop button at the end of each running transaction.
#[derive(Debug, Clone, Copy)]
pub struct StopAction {
    /// Why Stop does not work right now (the button is disabled while this is set).
    pub blocked: Signal<Option<&'static str>>,
    /// Called with the transaction id.
    pub on_stop: Callback<String>,
}

/// What a cell without a value shows.
const NONE: &str = "—";

/// The class of a cell: its column, plus `blank` when it has no value (a phone card leaves
/// those out).
fn cell(column: &str, has_value: bool) -> String {
    if has_value {
        format!("c-{column}")
    } else {
        format!("c-{column} blank")
    }
}

fn status_label(tx: &Transaction) -> String {
    let status = clean(&sentence_case(&tx.status));
    if tx.status == "active" {
        return status;
    }
    if let Some(reason) = tx.stop_reason.as_deref() {
        return format!("{status} ({})", clean(reason));
    }
    match tx.inferred_stop.as_deref() {
        Some("available") => format!("{status} (inferred from Available)"),
        Some("new_transaction") => format!("{status} (inferred from a new transaction)"),
        Some(other) => format!("{status} (inferred from {})", clean(other)),
        None => status,
    }
}

/// The row is also its list key. A new meter reading, a price change or a late stop
/// must replace the visible cells even when the station and transaction IDs stay the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Row {
    station: String,
    id: String,
    location: String,
    token: Option<String>,
    started_at: Option<String>,
    stopped_at: Option<String>,
    active: bool,
    status: String,
    energy: Option<String>,
    power: Option<String>,
    cost: Option<String>,
}

fn row(tx: &Transaction) -> Row {
    let cost = tx.cost.as_ref().and_then(|c| {
        let currency = clean(c.currency.trim());
        let mut amount = if let Some(total) = c.total_incl_tax {
            money(total, &currency)
        } else {
            format!("{} excl. tax", money(c.total_excl_tax?, &currency))
        };
        if tx.status == "stopped" && tx.inferred_stop.is_some() && tx.stop_reason.is_none() {
            amount.push_str(" (last reported)");
        }
        Some(amount)
    });
    Row {
        station: tx.station.clone(),
        id: tx.id.clone(),
        location: place(tx.evse, tx.connector),
        token: tx.id_tag.as_deref().map(clean),
        started_at: tx.started_at.clone(),
        stopped_at: tx.stopped_at.clone(),
        active: tx.status == "active",
        status: status_label(tx),
        energy: transaction_energy(tx),
        power: tx.power_w.map(power),
        cost,
    }
}

fn table_rows(list: &[Transaction]) -> Vec<(usize, Row)> {
    // OCPP 1.6 can reuse a fixed transaction ID even at the same timestamp.
    let mut counts = HashMap::new();
    list.iter()
        .map(|tx| {
            let count = counts
                .entry((&tx.station, &tx.id, &tx.started_at))
                .or_insert(0);
            *count += 1;
            (*count, row(tx))
        })
        .collect()
}

fn stop_button(tx: &Row, action: StopAction) -> impl IntoView + use<> {
    let id = tx.id.clone();
    tx.active.then(|| {
        view! {
            <button
                class="button small quick"
                type="button"
                title=move || action.blocked.get().unwrap_or("Open the stop command for this transaction")
                disabled=move || action.blocked.get().is_some()
                on:click=move |_| action.on_stop.run(id.clone())
            >
                <Icon glyph=Glyph::Stop/>
                "Stop"
            </button>
        }
    })
}

#[component]
pub fn TxTable(
    #[prop(into)] rows: Signal<Vec<Transaction>>,
    columns: Columns,
    #[prop(optional)] stop: Option<StopAction>,
) -> impl IntoView {
    view! {
        <div class="table-wrap">
            <table class="table stack tx-table">
                <thead>
                    <tr>
                        {columns.station.then(|| view! { <th>"Station"</th> })}
                        <th>"Id"</th><th>"Where"</th><th>"Token"</th><th>"Started"</th>
                        {columns.stopped.then(|| view! { <th>"Stopped"</th> })}
                        <th class="num">"Energy"</th><th class="num">"Power"</th><th class="num">"Cost"</th>
                        {columns.status.then(|| view! { <th>"Status"</th> })}
                        {stop.map(|_| view! { <th class="actions"><span class="visually-hidden">"Actions"</span></th> })}
                    </tr>
                </thead>
                <tbody>
                    <For each=move || rows.with(|list| table_rows(list)) key=Clone::clone children=move |(_, tx)| {
                        let station_link = columns.station.then(|| {
                            let href = Route::station(&tx.station, Tab::Overview).hash();
                            view! {
                                <td data-label="Station" class="c-station">
                                    <a class="link" href=href>{clean(&tx.station)}</a>
                                </td>
                            }
                        });
                        let stopped = columns.stopped.then(|| view! {
                            <td data-label="Stopped" class=cell("stopped", tx.stopped_at.is_some())>
                                {match tx.stopped_at.clone() {
                                    Some(ts) => view! { <Time ts=ts/> }.into_any(),
                                    None => NONE.into_any(),
                                }}
                            </td>
                        });
                        let status = columns.status.then(|| {
                            let label = tx.status.clone();
                            let chip = if tx.active { "chip chip-active" } else { "chip" };
                            view! { <td data-label="Status" class="c-status"><span class=chip>{label}</span></td> }
                        });
                        let actions = stop.map(|action| view! { <td class="actions c-actions">{stop_button(&tx, action)}</td> });
                        let token = cell("token", tx.token.is_some());
                        let energy = cell("energy", tx.energy.is_some());
                        let power = cell("power", tx.power.is_some());
                        let cost = cell("cost", tx.cost.is_some());
                        view! {
                            <tr>
                                {station_link}
                                <td data-label="Id" class="c-id"><LongId id=tx.id.clone()/></td>
                                <td data-label="Where" class="c-where">{tx.location}</td>
                                <td data-label="Token" class=token>
                                    <span class="mono">{tx.token.unwrap_or_else(|| NONE.to_owned())}</span>
                                </td>
                                <td data-label="Started" class=cell("started", tx.started_at.is_some())>
                                    {match tx.started_at.clone() {
                                        Some(ts) => view! { <Time ts=ts/> }.into_any(),
                                        None => NONE.into_any(),
                                    }}
                                </td>
                                {stopped}
                                <td data-label="Energy" class=format!("num {energy}")>{tx.energy.unwrap_or_else(|| NONE.to_owned())}</td>
                                <td data-label="Power" class=format!("num {power}")>{tx.power.unwrap_or_else(|| NONE.to_owned())}</td>
                                <td data-label="Cost" class=format!("num {cost}")>{tx.cost.unwrap_or_else(|| NONE.to_owned())}</td>
                                {status}
                                {actions}
                            </tr>
                        }
                    }/>
                </tbody>
            </table>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_fixed_ids_and_timestamps_still_have_distinct_keys() {
        let tx = Transaction {
            station: "CP-1".into(),
            id: "123".into(),
            status: "stopped".into(),
            started_at: Some("2026-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        let rows = table_rows(&[tx.clone(), tx]);
        assert_ne!(rows.first(), rows.last());
    }

    #[test]
    fn a_live_row_updates_even_if_its_status_does_not_change() {
        let mut tx = Transaction {
            id: "123".into(),
            status: "active".into(),
            meter_start: Some(1_000),
            energy_wh: Some(1_040.0),
            ..Transaction::default()
        };
        let before = row(&tx);
        tx.energy_wh = Some(1_100.0);
        assert_ne!(before, row(&tx));
        let before = row(&tx);
        assert_eq!(before.energy.as_deref(), Some("100 Wh"));
        tx.power_w = Some(7_500.0);
        assert_ne!(before, row(&tx));
        let before = row(&tx);
        assert_eq!(before.power.as_deref(), Some("7.50 kW"));
        tx.cost = Some(crate::api::Cost {
            currency: "EUR".into(),
            total_excl_tax: Some(1.25),
            ..Default::default()
        });
        assert_ne!(before, row(&tx));
        let before = row(&tx);
        assert_eq!(before.cost.as_deref(), Some("1.25 EUR excl. tax"));
        tx.connector = Some(2);
        assert_ne!(before, row(&tx));
    }

    #[test]
    fn a_reported_stop_replaces_the_inference() {
        let mut tx: Transaction =
            serde_json::from_str(r#"{"status":"stopped","inferred_stop":"new_transaction"}"#)
                .unwrap();
        assert_eq!(
            status_label(&tx),
            "Stopped (inferred from a new transaction)"
        );
        tx.inferred_stop = Some("available".to_owned());
        assert_eq!(status_label(&tx), "Stopped (inferred from Available)");
        tx.cost = Some(crate::api::Cost {
            currency: "EUR".into(),
            total_incl_tax: Some(1.50),
            total_excl_tax: Some(1.25),
        });
        assert_eq!(row(&tx).cost.as_deref(), Some("1.50 EUR (last reported)"));
        tx.stop_reason = Some("Local".to_owned());
        assert_eq!(status_label(&tx), "Stopped (Local)");
        assert_eq!(row(&tx).cost.as_deref(), Some("1.50 EUR"));
        tx.inferred_stop = None;
        tx.stop_reason = None;
        assert_eq!(status_label(&tx), "Stopped");
        assert_eq!(row(&tx).cost.as_deref(), Some("1.50 EUR"));
    }

    #[test]
    fn a_cell_without_a_value_is_marked_blank() {
        assert_eq!(cell("cost", true), "c-cost");
        assert_eq!(cell("cost", false), "c-cost blank");
    }
}
