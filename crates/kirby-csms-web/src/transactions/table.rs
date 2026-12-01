//! The transaction table shared by the Transactions view and the station overview. On narrow
//! screens every row turns into a compact card of three lines: who and which transaction, where
//! and with which token, then the numbers (see `transactions.css`).

use leptos::prelude::*;

use crate::api::Transaction;
use crate::route::{Route, Tab};
use crate::ui::{
    Glyph, Icon, LongId, Time, delivered_wh, energy, money, place, power, sentence_case,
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

fn stop_button(tx: &Transaction, action: StopAction) -> impl IntoView + use<> {
    let id = tx.id.clone();
    let running = tx.status == "active";
    running.then(|| {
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
                    <For each=move || rows.get() key=|tx| format!("{}|{}|{}", tx.station, tx.id, tx.started_at.clone().unwrap_or_default()) children=move |tx| {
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
                            let label = match tx.stop_reason.as_deref() {
                                Some(reason) if tx.status != "active" => {
                                    format!("{} ({})", sentence_case(&tx.status), clean(reason))
                                }
                                _ => sentence_case(&tx.status),
                            };
                            let chip = if tx.status == "active" { "chip chip-active" } else { "chip" };
                            view! { <td data-label="Status" class="c-status"><span class=chip>{label}</span></td> }
                        });
                        let actions = stop.map(|action| view! { <td class="actions c-actions">{stop_button(&tx, action)}</td> });
                        let delivered = delivered_wh(&tx);
                        let cost = tx.cost.as_ref().and_then(|c| c.total_incl_tax.map(|v| money(v, &c.currency)));
                        view! {
                            <tr>
                                {station_link}
                                <td data-label="Id" class="c-id"><LongId id=tx.id.clone()/></td>
                                <td data-label="Where" class="c-where">{place(tx.evse, tx.connector)}</td>
                                <td data-label="Token" class=cell("token", tx.id_tag.is_some())>
                                    <span class="mono">{clean(tx.id_tag.as_deref().unwrap_or(NONE))}</span>
                                </td>
                                <td data-label="Started" class=cell("started", tx.started_at.is_some())>
                                    {match tx.started_at.clone() {
                                        Some(ts) => view! { <Time ts=ts/> }.into_any(),
                                        None => NONE.into_any(),
                                    }}
                                </td>
                                {stopped}
                                <td data-label="Energy" class=format!("num {}", cell("energy", delivered.is_some()))>{delivered.map_or_else(|| NONE.to_owned(), energy)}</td>
                                <td data-label="Power" class=format!("num {}", cell("power", tx.power_w.is_some()))>{tx.power_w.map_or_else(|| NONE.to_owned(), power)}</td>
                                <td data-label="Cost" class=format!("num {}", cell("cost", cost.is_some()))>{cost.clone().unwrap_or_else(|| NONE.to_owned())}</td>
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
    fn a_cell_without_a_value_is_marked_blank() {
        assert_eq!(cell("cost", true), "c-cost");
        assert_eq!(cell("cost", false), "c-cost blank");
    }
}
