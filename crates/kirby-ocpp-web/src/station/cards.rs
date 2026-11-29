//! The header actions of a station and the connector (1.6) or EVSE (2.x) cards with their quick
//! actions. Every action is one scenario step (see `quick`); a button that cannot work now is
//! disabled and the reason sits under it as text.

use leptos::prelude::*;

use super::model::{Overview, Unit, energy, power, status_tone};
use super::quick::{self, Reason};
use crate::steps::runner::use_runner;
use crate::steps::table::{
    CONNECTOR_STATUSES, DEFAULT_TOKEN_TYPE, ERROR_CODES, Proto, TOKEN_TYPES,
};
use crate::store::use_store;
use crate::ui::{Empty, short_id};
use crate::util::{self, clean};

/// The token the card starts with, and where the last one used is kept.
const DEFAULT_TOKEN: &str = "KIRBY-OCPP-TAG";
const TOKEN_KEY: &str = "kirby-ocpp-token-text";

/// The actions of the station itself: the connection, BootNotification and Heartbeat.
const HEADER: [(&str, &str, &str); 5] = [
    ("connect", "Connect", "Open the WebSocket to the CSMS"),
    ("disconnect", "Disconnect", "Close the WebSocket"),
    (
        "reconnect",
        "Reconnect",
        "Close the WebSocket and open it again",
    ),
    ("boot", "Send boot", "Send BootNotification"),
    ("heartbeat", "Send heartbeat", "Send Heartbeat"),
];

/// A button with its reason: the text under it names what is missing, whether the button is
/// off or not, so the cell never changes height.
#[component]
fn Action(
    #[prop(into)] label: String,
    #[prop(into)] title: String,
    #[prop(into)] reason: Signal<Reason>,
    #[prop(optional, into)] primary: bool,
    on_press: Callback<()>,
) -> impl IntoView {
    let runner = use_runner();
    view! {
        <div class="action-cell">
            <button
                class="button"
                class:primary=primary
                type="button"
                title=title
                disabled=move || reason.get().is_some() || runner.running.get().is_some()
                on:click=move |_| on_press.run(())
            >{label}</button>
            <span class="gate">{move || reason.get().unwrap_or_default()}</span>
        </div>
    }
}

#[component]
pub fn HeaderActions(overview: Memo<Overview>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let link = Memo::new(move |_| overview.with(|o| o.link.clone()));
    view! {
        <section class="header-actions" aria-label="Station actions">
            {HEADER
                .into_iter()
                .map(|(action, label, title)| {
                    let reason = Signal::derive(move || quick::header_gate(action, &link.get()));
                    view! {
                        <Action
                            label=label
                            title=title
                            reason=reason
                            on_press=Callback::new(move |()| {
                                runner.run(store, label.to_owned(), vec![quick::plain(action)]);
                            })
                        />
                    }
                })
                .collect_view()}
            <span class="queue-note muted">
                {move || {
                    let queued = overview.with(|o| o.queued);
                    if queued > 0 {
                        format!("{queued} messages wait for a connection.")
                    } else {
                        String::new()
                    }
                }}
            </span>
        </section>
    }
}

/// The connector or EVSE cards of the station.
#[component]
pub fn Units(overview: Memo<Overview>, proto: Memo<Proto>) -> impl IntoView {
    let numbers = Memo::new(move |_| {
        overview.with(|o| o.units.iter().map(|u| u.number).collect::<Vec<u32>>())
    });
    view! {
        <section class="units" aria-label="Connectors">
            <Show when=move || numbers.with(Vec::is_empty)>
                <Empty>"The station reports no connectors yet."</Empty>
            </Show>
            <For
                each=move || numbers.get()
                key=|number| *number
                children=move |number| {
                    let unit = Memo::new(move |_| {
                        overview.with(|o| {
                            o.units
                                .iter()
                                .find(|u| u.number == number)
                                .cloned()
                                .unwrap_or_default()
                        })
                    });
                    view! { <UnitCard number=number unit=unit proto=proto/> }
                }
            />
        </section>
    }
}

/// `-` for a value that is not known.
fn or_dash(text: Option<String>) -> String {
    text.unwrap_or_else(|| "-".to_owned())
}

#[component]
fn UnitCard(number: u32, unit: Memo<Unit>, proto: Memo<Proto>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let word = move || {
        let word = proto.get().unit_word();
        let mut chars = word.chars();
        chars.next().map_or_else(String::new, |first| {
            format!("{}{} {number}", first.to_uppercase(), chars.as_str())
        })
    };
    let tone = move || status_tone(&unit.with(|u| u.status.clone()));
    let gates = Memo::new(move |_| quick::gates(proto.get(), &unit.get()));
    let is_v2 = move || proto.get().is_v2();

    let token = RwSignal::new(
        util::stored(false, TOKEN_KEY)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| DEFAULT_TOKEN.to_owned()),
    );
    let token_type = RwSignal::new(DEFAULT_TOKEN_TYPE.to_owned());
    let wh = RwSignal::new("1000".to_owned());
    let status = RwSignal::new("Available".to_owned());
    let error_code = RwSignal::new("OtherError".to_owned());
    let input_error = RwSignal::new(None::<String>);

    let run_one = move |label: &str, step: serde_json::Value| {
        runner.run(store, label.to_owned(), vec![step]);
    };
    let present = move |()| {
        let text = token.get_untracked();
        let text = text.trim();
        if text.is_empty() {
            input_error.set(Some("Enter a token to present.".to_owned()));
            return;
        }
        input_error.set(None);
        util::store(false, TOKEN_KEY, Some(text));
        let steps = quick::present_token(
            proto.get_untracked(),
            number,
            text,
            &token_type.get_untracked(),
        );
        runner.run(store, "Present token".to_owned(), steps);
    };
    let sample = move |()| {
        let text = wh.get_untracked();
        match text.trim().parse::<u64>() {
            Ok(amount) => {
                input_error.set(None);
                run_one(
                    "Meter sample",
                    quick::meter(proto.get_untracked(), number, amount),
                );
            }
            Err(_) => input_error.set(Some(
                "Energy to add must be a whole number of Wh.".to_owned(),
            )),
        }
    };
    let blocked = move |pick: fn(&quick::Gates) -> Reason| Signal::derive(move || gates.with(pick));
    view! {
        <article class=move || format!("unit tile tile-{}", tone())>
            <header class="unit-head">
                <h3 class="unit-title">{word}</h3>
                <span class=move || format!("chip chip-{}", tone())>{move || unit.with(|u| clean(&u.status))}</span>
            </header>
            // The facts a protocol has are always there, so a value that changes moves nothing.
            <dl class="unit-facts">
                <div class="fact">
                    <dt>"EV"</dt>
                    <dd>{move || if unit.with(|u| u.ev_connected) { "Plugged in" } else { "Not plugged in" }}</dd>
                </div>
                <div class="fact">
                    <dt>"Meter"</dt>
                    <dd>{move || energy(unit.with(|u| u.meter_wh))}</dd>
                </div>
                <div class="fact">
                    <dt>"Transaction"</dt>
                    <dd>
                        {move || unit.with(|u| match &u.tx {
                            Some(tx) => view! {
                                <span class="mono" title=clean(&tx.id)>{short_id(&clean(&tx.id))}</span>
                                <span class="muted">{format!(" · {}", clean(&tx.phase).replace('_', " "))}</span>
                            }
                            .into_any(),
                            None => view! { <span class="muted">"None"</span> }.into_any(),
                        })}
                    </dd>
                </div>
                <div class="fact">
                    <dt>"Token"</dt>
                    <dd>{move || or_dash(unit.with(|u| u.tx.as_ref().and_then(|t| t.token.clone())).map(|t| clean(&t)))}</dd>
                </div>
                <div class="fact">
                    <dt>"Energy"</dt>
                    <dd>{move || or_dash(unit.with(|u| u.tx.as_ref().and_then(|t| t.energy_wh)).map(energy))}</dd>
                </div>
                <div class="fact">
                    <dt>"Battery"</dt>
                    <dd>{move || or_dash(unit.with(|u| u.soc).map(|soc| format!("{soc} %")))}</dd>
                </div>
                <Show
                    when=is_v2
                    fallback=move || view! {
                        <div class="fact">
                            <dt>"Error"</dt>
                            <dd class:bad-text=move || unit.with(|u| u.error_code.is_some())>
                                {move || unit.with(|u| u.error_code.clone().map_or_else(|| "None".to_owned(), |c| clean(&c)))}
                            </dd>
                        </div>
                    }
                >
                    <div class="fact">
                        <dt>"Connectors"</dt>
                        <dd>{move || unit.with(|u| {
                            if u.connectors.is_empty() {
                                "-".to_owned()
                            } else {
                                u.connectors.iter().map(|(id, status)| format!("{id}: {}", clean(status))).collect::<Vec<_>>().join(", ")
                            }
                        })}</dd>
                    </div>
                    <div class="fact">
                        <dt>"Offered power"</dt>
                        <dd>{move || unit.with(|u| u.offered_w.map_or_else(|| "No limit".to_owned(), power))}</dd>
                    </div>
                </Show>
                <div class="fact">
                    <dt>"Reserved for"</dt>
                    <dd>{move || or_dash(unit.with(|u| u.reservation.clone()).map(|r| clean(&r)))}</dd>
                </div>
            </dl>

            <div class="token-row">
                <label class="field-inline grow">
                    <span>{move || if is_v2() { "Token (idToken)" } else { "Token (idTag)" }}</span>
                    <input
                        class="input"
                        type="text"
                        autocomplete="off"
                        spellcheck="false"
                        prop:value=move || token.get()
                        on:input=move |e| token.set(event_target_value(&e))
                        on:keydown=move |e| {
                            if e.key() == "Enter" && blocked(|g| g.token).get_untracked().is_none() {
                                e.prevent_default();
                                present(());
                            }
                        }
                    />
                </label>
                <Show when=is_v2>
                    <label class="field-inline">
                        <span>"Token type"</span>
                        <select
                            class="input"
                            prop:value=move || token_type.get()
                            on:change=move |e| token_type.set(event_target_value(&e))
                        >
                            {TOKEN_TYPES
                                .iter()
                                .map(|t| view! { <option value=*t selected=move || token_type.get() == *t>{*t}</option> })
                                .collect_view()}
                        </select>
                    </label>
                </Show>
                <label class="field-inline wh">
                    <span>"Energy to add (Wh)"</span>
                    <input
                        class="input"
                        type="text"
                        inputmode="numeric"
                        autocomplete="off"
                        prop:value=move || wh.get()
                        on:input=move |e| wh.set(event_target_value(&e))
                    />
                </label>
            </div>
            <p class="field-error" role="alert">{move || input_error.get().unwrap_or_default()}</p>

            <div class="actions-grid">
                <Action
                    label="Plug in"
                    title="The EV plugs in"
                    reason=blocked(|g| g.plug)
                    on_press=Callback::new(move |()| run_one("Plug in", quick::plug(proto.get_untracked(), "plug", number)))
                />
                <Action
                    label="Unplug"
                    title="The EV plugs out"
                    reason=blocked(|g| g.unplug)
                    on_press=Callback::new(move |()| run_one("Unplug", quick::plug(proto.get_untracked(), "unplug", number)))
                />
                <Action
                    label="Present token"
                    title=present_title(proto.get_untracked())
                    primary=true
                    reason=blocked(|g| g.token)
                    on_press=Callback::new(present)
                />
                <Action
                    label="Stop transaction"
                    title="Stop the transaction with the reason Local"
                    reason=blocked(|g| g.stop)
                    on_press=Callback::new(move |()| run_one("Stop transaction", quick::stop(proto.get_untracked(), number)))
                />
                <Action
                    label="Meter sample"
                    title="Advance the meter and send a sample"
                    reason=blocked(|g| g.meter)
                    on_press=Callback::new(sample)
                />
            </div>

            <details class="unit-more">
                <summary>"Status and faults"</summary>
                <div class="more-body">
                    <Show
                        when=move || !is_v2()
                        fallback=move || view! {
                            <div class="action-cell">
                                <button
                                    class="button"
                                    type="button"
                                    title="Send the StatusNotification of the connector again"
                                    disabled=move || runner.running.get().is_some()
                                    on:click=move |_| run_one("Send status again", quick::status(proto.get_untracked(), number, ""))
                                >"Send status again"</button>
                                <span class="gate"></span>
                            </div>
                        }
                    >
                        <div class="pair">
                            <label class="field-inline grow">
                                <span>"Status"</span>
                                <select
                                    class="input"
                                    prop:value=move || status.get()
                                    on:change=move |e| status.set(event_target_value(&e))
                                >
                                    {CONNECTOR_STATUSES
                                        .iter()
                                        .map(|s| view! { <option value=*s selected=move || status.get() == *s>{*s}</option> })
                                        .collect_view()}
                                </select>
                            </label>
                            <button
                                class="button"
                                type="button"
                                title="Set the connector status and send it"
                                disabled=move || runner.running.get().is_some()
                                on:click=move |_| run_one("Set status", quick::status(proto.get_untracked(), number, &status.get_untracked()))
                            >"Set status"</button>
                        </div>
                    </Show>
                    <div class="pair">
                        <Show when=move || !is_v2()>
                            <label class="field-inline grow">
                                <span>"Error code"</span>
                                <select
                                    class="input"
                                    prop:value=move || error_code.get()
                                    on:change=move |e| error_code.set(event_target_value(&e))
                                >
                                    {ERROR_CODES
                                        .iter()
                                        .map(|c| view! { <option value=*c selected=move || error_code.get() == *c>{*c}</option> })
                                        .collect_view()}
                                </select>
                            </label>
                        </Show>
                        <Action
                            label="Inject fault"
                            title="The unit goes Faulted"
                            reason=blocked(|g| g.fault)
                            on_press=Callback::new(move |()| run_one("Inject fault", quick::fault(proto.get_untracked(), number, &error_code.get_untracked())))
                        />
                        <Action
                            label="Clear fault"
                            title="Clear the fault of the unit"
                            reason=blocked(|g| g.clear_fault)
                            on_press=Callback::new(move |()| run_one("Clear fault", quick::clear_fault(proto.get_untracked(), number)))
                        />
                    </div>
                </div>
            </details>
        </article>
    }
}

/// The tooltip of Present token, which differs by protocol.
fn present_title(proto: Proto) -> &'static str {
    if proto.is_v2() {
        "Present the token on the EVSE: it starts a transaction, or stops the running one"
    } else {
        "Send Authorize, then StartTransaction with the token"
    }
}
