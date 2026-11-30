//! The header actions of a station and the connector (1.6) or EVSE (2.x) cards with their quick
//! actions. Every action is one scenario step (see `quick`); a button that cannot work now is
//! disabled and names the reason in its tooltip.

use leptos::prelude::*;

use super::model::{Overview, Unit, energy, power, status_tone};
use super::quick::{self, Reason};
use crate::steps::runner::use_runner;
use crate::steps::table::{
    CONNECTOR_STATUSES, DEFAULT_TOKEN_TYPE, ERROR_CODES, Proto, TOKEN_TYPES,
};
use crate::store::use_store;
use crate::ui::{Empty, short_id, unique_id};
use crate::util::{self, clean};

/// The token the card starts with, and where the last one used is kept.
const DEFAULT_TOKEN: &str = "KIRBY-OCPP-TAG";
const TOKEN_KEY: &str = "kirby-ocpp-token-text";

/// The actions of the station besides the connection: reconnect, BootNotification, Heartbeat.
const HEADER: [(&str, &str, &str); 3] = [
    (
        "reconnect",
        "Reconnect",
        "Close the WebSocket and open it again",
    ),
    ("boot", "Send boot", "Send BootNotification"),
    ("heartbeat", "Send heartbeat", "Send Heartbeat"),
];

/// A button that runs an action. When it cannot, it is disabled, and the reason is its tooltip
/// and its accessible description.
#[component]
fn Action(
    #[prop(into)] label: Signal<String>,
    #[prop(into)] title: Signal<String>,
    #[prop(into)] reason: Signal<Reason>,
    #[prop(optional, into)] primary: bool,
    #[prop(optional, into)] class: &'static str,
    on_press: Callback<()>,
) -> impl IntoView {
    let runner = use_runner();
    let why_id = unique_id("why");
    let why = Memo::new(move |_| match reason.get() {
        Some(reason) => Some(reason),
        None if runner.busy.get() => Some("Another action is still running."),
        None => None,
    });
    let described_by = why_id.clone();
    view! {
        <button
            class=format!("button {class}")
            class:primary=primary
            type="button"
            title=move || why.get().map_or_else(|| title.get(), str::to_owned)
            aria-describedby=move || why.get().is_some().then(|| described_by.clone())
            disabled=move || why.get().is_some()
            on:click=move |_| on_press.run(())
        >{move || label.get()}</button>
        <span id=why_id class="visually-hidden">{move || why.get().unwrap_or_default()}</span>
    }
}

#[component]
pub fn HeaderActions(overview: Memo<Overview>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let link = Memo::new(move |_| overview.with(|o| o.link.clone()));
    let connection = Memo::new(move |_| quick::connection(&link.get()));
    view! {
        <section class="header-actions" aria-label="Station actions">
            <Action
                label=Signal::derive(move || connection.get().1.to_owned())
                title=Signal::derive(move || connection.get().2.to_owned())
                reason=Signal::derive(|| None)
                class="conn-toggle"
                on_press=Callback::new(move |()| {
                    let (action, label, _) = connection.get_untracked();
                    runner.run(store, label.to_owned(), vec![quick::plain(action)]);
                })
            />
            {HEADER
                .into_iter()
                .map(|(action, label, title)| {
                    let reason = Signal::derive(move || quick::header_gate(action, &link.get()));
                    view! {
                        <Action
                            label=label.to_owned()
                            title=title.to_owned()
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

/// `Connector 1`, `EVSE 2`.
fn unit_name(proto: Proto, number: u32) -> String {
    let word = proto.unit_word();
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{} {number}", first.to_uppercase(), chars.as_str())
    })
}

/// The label of an action on a unit, as the toast and the results show it:
/// `Plug in on connector 1`, `Present token on EVSE 2`.
fn on_unit(action: &str, proto: Proto, number: u32) -> String {
    format!("{action} on {} {number}", proto.unit_word())
}

#[component]
fn UnitCard(number: u32, unit: Memo<Unit>, proto: Memo<Proto>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let tone = move || status_tone(&unit.with(|u| u.status.clone()));
    let gates = Memo::new(move |_| quick::gates(proto.get(), &unit.get()));
    let cable = Memo::new(move |_| unit.with(quick::cable));
    let is_v2 = move || proto.get().is_v2();
    let token_input_id = unique_id("token");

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

    let run_one = move |action: &str, step: serde_json::Value| {
        runner.run(
            store,
            on_unit(action, proto.get_untracked(), number),
            vec![step],
        );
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
        runner.run(
            store,
            on_unit("Present token", proto.get_untracked(), number),
            steps,
        );
    };
    let sample = move |()| {
        let text = wh.get_untracked();
        match text.trim().parse::<u64>() {
            Ok(amount) => {
                input_error.set(None);
                run_one(
                    &format!("Meter sample (+{amount} Wh)"),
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
                <h3 class="unit-title">{move || unit_name(proto.get(), number)}</h3>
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

            // The controls, one row per task: the cable, the token, the transaction.
            <div class="unit-controls">
                <div class="ctl">
                    <span class="ctl-label">"Cable"</span>
                    <div class="ctl-body">
                        <Action
                            label=Signal::derive(move || cable.get().1.to_owned())
                            title=Signal::derive(move || cable.get().2.to_owned())
                            reason=Signal::derive(|| None)
                            class="cable-toggle"
                            on_press=Callback::new(move |()| {
                                let (action, label, _) = cable.get_untracked();
                                run_one(label, quick::plug(proto.get_untracked(), action, number));
                            })
                        />
                    </div>
                </div>
                <div class="ctl">
                    <label class="ctl-label" for=token_input_id.clone()>
                        {move || if is_v2() { "Token" } else { "Token (idTag)" }}
                    </label>
                    <div class="ctl-body token-body">
                        <input
                            id=token_input_id
                            class="input token-input"
                            type="text"
                            autocomplete="off"
                            spellcheck="false"
                            title=move || if is_v2() { "The idToken to present" } else { "The idTag to present" }
                            prop:value=move || token.get()
                            on:input=move |e| token.set(event_target_value(&e))
                            on:keydown=move |e| {
                                if e.key() == "Enter"
                                    && blocked(|g| g.token).get_untracked().is_none()
                                    && !runner.busy.get_untracked()
                                {
                                    e.prevent_default();
                                    present(());
                                }
                            }
                        />
                        <Show when=is_v2>
                            <select
                                class="input token-type"
                                aria-label="Token type"
                                title="Token type"
                                prop:value=move || token_type.get()
                                on:change=move |e| token_type.set(event_target_value(&e))
                            >
                                {TOKEN_TYPES
                                    .iter()
                                    .map(|t| view! { <option value=*t selected=move || token_type.get() == *t>{*t}</option> })
                                    .collect_view()}
                            </select>
                        </Show>
                        <Action
                            label="Present token".to_owned()
                            title=present_title(proto.get_untracked()).to_owned()
                            primary=true
                            reason=blocked(|g| g.token)
                            on_press=Callback::new(present)
                        />
                    </div>
                </div>
                <div class="ctl">
                    <span class="ctl-label">"Transaction"</span>
                    <div class="ctl-body">
                        <Action
                            label="Stop transaction".to_owned()
                            title="Stop the transaction with the reason Local".to_owned()
                            reason=blocked(|g| g.stop)
                            on_press=Callback::new(move |()| run_one("Stop transaction", quick::stop(proto.get_untracked(), number)))
                        />
                        <span class="meter-group">
                            <span class="input-unit">
                                <input
                                    class="input"
                                    type="text"
                                    inputmode="numeric"
                                    autocomplete="off"
                                    aria-label="Energy to add (Wh)"
                                    title="Energy the next meter sample adds"
                                    prop:value=move || wh.get()
                                    on:input=move |e| wh.set(event_target_value(&e))
                                    on:keydown=move |e| {
                                        if e.key() == "Enter"
                                            && blocked(|g| g.meter).get_untracked().is_none()
                                            && !runner.busy.get_untracked()
                                        {
                                            e.prevent_default();
                                            sample(());
                                        }
                                    }
                                />
                                <span class="unit-suffix" aria-hidden="true">"Wh"</span>
                            </span>
                            <Action
                                label="Meter sample".to_owned()
                                title="Advance the meter by this energy and send a sample".to_owned()
                                reason=blocked(|g| g.meter)
                                on_press=Callback::new(sample)
                            />
                        </span>
                    </div>
                </div>
                <p class="field-error" role="alert">{move || input_error.get().unwrap_or_default()}</p>
            </div>

            <details class="unit-more">
                <summary>"Status and faults"</summary>
                <div class="more-body">
                    <Show
                        when=move || !is_v2()
                        fallback=move || view! {
                            <div class="pair">
                                <Action
                                    label="Send status again".to_owned()
                                    title="Send the StatusNotification of the connector again".to_owned()
                                    reason=Signal::derive(|| None)
                                    on_press=Callback::new(move |()| run_one("Send status", quick::status(proto.get_untracked(), number, "")))
                                />
                            </div>
                        }
                    >
                        <div class="pair">
                            <select
                                class="input pair-select"
                                aria-label="Status"
                                title="Status"
                                prop:value=move || status.get()
                                on:change=move |e| status.set(event_target_value(&e))
                            >
                                {CONNECTOR_STATUSES
                                    .iter()
                                    .map(|s| view! { <option value=*s selected=move || status.get() == *s>{*s}</option> })
                                    .collect_view()}
                            </select>
                            <Action
                                label="Set status".to_owned()
                                title="Set the connector status and send it".to_owned()
                                reason=Signal::derive(|| None)
                                on_press=Callback::new(move |()| {
                                    let chosen = status.get_untracked();
                                    run_one(&format!("Set status {chosen}"), quick::status(proto.get_untracked(), number, &chosen));
                                })
                            />
                        </div>
                    </Show>
                    <div class="pair">
                        <Show when=move || !is_v2()>
                            <select
                                class="input pair-select"
                                aria-label="Error code"
                                title="Error code"
                                prop:value=move || error_code.get()
                                on:change=move |e| error_code.set(event_target_value(&e))
                            >
                                {ERROR_CODES
                                    .iter()
                                    .map(|c| view! { <option value=*c selected=move || error_code.get() == *c>{*c}</option> })
                                    .collect_view()}
                            </select>
                        </Show>
                        <Action
                            label="Inject fault".to_owned()
                            title="The unit goes Faulted".to_owned()
                            reason=blocked(|g| g.fault)
                            on_press=Callback::new(move |()| run_one("Inject fault", quick::fault(proto.get_untracked(), number, &error_code.get_untracked())))
                        />
                        <Action
                            label="Clear fault".to_owned()
                            title="Clear the fault of the unit".to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_name_the_unit_the_way_the_protocol_does() {
        assert_eq!(unit_name(Proto::V16, 2), "Connector 2");
        assert_eq!(unit_name(Proto::V21, 1), "EVSE 1");
        assert_eq!(on_unit("Plug in", Proto::V16, 1), "Plug in on connector 1");
        assert_eq!(
            on_unit("Present token", Proto::V201, 2),
            "Present token on EVSE 2"
        );
    }
}
