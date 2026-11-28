//! The transaction table shared by the Transactions view and the station overview. On narrow
//! screens every row turns into a card (the cells carry their column name in `data-label`).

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

fn dash() -> String {
    "-".to_owned()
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
            <table class="table stack">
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
                                <td data-label="Station">
                                    <a class="link" href=href>{clean(&tx.station)}</a>
                                </td>
                            }
                        });
                        let stopped = columns.stopped.then(|| view! {
                            <td data-label="Stopped">
                                {match tx.stopped_at.clone() {
                                    Some(ts) => view! { <Time ts=ts/> }.into_any(),
                                    None => dash().into_any(),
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
                            let chip = if tx.status == "active" { "chip chip-busy" } else { "chip" };
                            view! { <td data-label="Status"><span class=chip>{label}</span></td> }
                        });
                        let actions = stop.map(|action| view! { <td class="actions">{stop_button(&tx, action)}</td> });
                        view! {
                            <tr>
                                {station_link}
                                <td data-label="Id"><LongId id=tx.id.clone()/></td>
                                <td data-label="Where">{place(tx.evse, tx.connector)}</td>
                                <td data-label="Token" class="mono">{clean(tx.id_tag.as_deref().unwrap_or("-"))}</td>
                                <td data-label="Started">
                                    {match tx.started_at.clone() {
                                        Some(ts) => view! { <Time ts=ts/> }.into_any(),
                                        None => dash().into_any(),
                                    }}
                                </td>
                                {stopped}
                                <td data-label="Energy" class="num">{delivered_wh(&tx).map_or_else(dash, energy)}</td>
                                <td data-label="Power" class="num">{tx.power_w.map_or_else(dash, power)}</td>
                                <td data-label="Cost" class="num">{tx.cost.as_ref().and_then(|c| c.total_incl_tax.map(|v| money(v, &c.currency))).unwrap_or_else(dash)}</td>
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
