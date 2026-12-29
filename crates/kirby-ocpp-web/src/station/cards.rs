//! The header actions of a station and the connector (1.6) or EVSE (2.x) cards with their quick
//! actions. Every action is one scenario step (see `quick`); a button that cannot work now is
//! disabled and names the reason in its tooltip.

use leptos::prelude::*;

use super::model::{
    Overview, Unit, battery_text, energy, energy_parts, flow, idle_hint, meter_in_meta, money,
    needs_meter_sample, needs_tone, power, present_leads, shows_power, signed_power, state_word,
    status_tone,
};
use super::quick::{self, Reason};
use crate::steps::form::master_pass_label;
use crate::steps::runner::use_runner;
use crate::steps::table::{CONNECTOR_STATUSES, DEFAULT_TOKEN_TYPE, ERROR_CODES, Proto};
use crate::store::use_store;
use crate::ui::{CopyButton, Empty, Time, short_id, unique_id};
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
    #[prop(optional, into)] primary: MaybeProp<bool>,
    #[prop(optional, into)] class: &'static str,
    on_press: Callback<()>,
) -> impl IntoView {
    let primary = move || primary.get().unwrap_or(false);
    let runner = use_runner();
    let why_id = unique_id("why");
    let why = Memo::new(move |_| match reason.get() {
        Some(reason) => Some(reason),
        None if runner.running.with(Option::is_some) => Some("Another action is still running."),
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
    let off = Memo::new(move |_| overview.with(|o| o.powered_off));
    let connection = Memo::new(move |_| quick::connection(&link.get(), off.get()));
    view! {
        <section class="header-actions" aria-label="Station actions">
            <Action
                label=Signal::derive(move || connection.get().1.to_owned())
                title=Signal::derive(move || connection.get().2.to_owned())
                reason=Signal::derive(|| None)
                primary=Signal::derive(move || off.get())
                class="conn-toggle"
                on_press=Callback::new(move |()| {
                    let (action, label, _) = connection.get_untracked();
                    runner.run(store, label.to_owned(), vec![quick::plain(action)]);
                })
            />
            {HEADER
                .into_iter()
                .map(|(action, label, title)| {
                    let reason = Signal::derive(move || quick::header_gate(action, &link.get(), off.get()));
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
        </section>
    }
}

/// The selection applies to the whole station, even if the card was read on one EVSE.
#[component]
fn MasterPassActions(evses: Vec<u32>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    // The card or step that opened this selection can be several screens below it.
    let panel = NodeRef::<leptos::html::Div>::new();
    request_animation_frame(move || {
        if let Some(target) = panel.get_untracked() {
            let _ = target.focus();
        }
    });
    let choose = move |evse: Option<u32>| {
        let step = evse.map_or_else(
            || quick::plain("select_master_pass"),
            |evse| serde_json::json!({"action": "select_master_pass", "evse": evse}),
        );
        runner.run(store, master_pass_label(evse.map(u64::from)), vec![step]);
    };
    let all = evses.len() > 1;
    view! {
        <div class="master-pass-actions" role="region" aria-label="Master pass" tabindex="-1" node_ref=panel>
            <strong role="status">"Master pass accepted. Choose a transaction to stop within 60 seconds."</strong>
            <div class="header-actions">
                {evses.into_iter().map(|evse| view! {
                    <Action
                        label=format!("Stop EVSE {evse}")
                        title=format!("End the transaction on EVSE {evse}")
                        reason=Signal::derive(|| None)
                        on_press=Callback::new(move |()| choose(Some(evse)))
                    />
                }).collect_view()}
                {all.then(|| view! {
                    <Action
                        label="Stop all".to_owned()
                        title="End all displayed transactions".to_owned()
                        class="danger"
                        reason=Signal::derive(|| None)
                        on_press=Callback::new(move |()| choose(Some(0)))
                    />
                })}
                <Action
                    label="Cancel".to_owned()
                    title="Close the selection and keep charging".to_owned()
                    reason=Signal::derive(|| None)
                    on_press=Callback::new(move |()| choose(None))
                />
            </div>
        </div>
    }
}

/// The connector or EVSE cards of the station.
#[component]
pub fn Units(overview: Memo<Overview>, proto: Memo<Proto>) -> impl IntoView {
    let numbers = Memo::new(move |_| {
        overview.with(|o| o.units.iter().map(|u| u.number).collect::<Vec<u32>>())
    });
    let choices = Memo::new(move |_| overview.with(|o| o.master_pass_evses.clone()));
    let master_pass = Memo::new(move |_| {
        overview.with(|o| o.master_pass_enabled && o.units.iter().any(|u| u.tx.is_some()))
    });
    view! {
        {move || {
            let evses = choices.get();
            (!evses.is_empty()).then(|| view! { <MasterPassActions evses=evses/> })
        }}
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
                    view! { <UnitCard number=number unit=unit proto=proto master_pass=master_pass/> }
                }
            />
        </section>
    }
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
fn UnitCard(
    number: u32,
    unit: Memo<Unit>,
    proto: Memo<Proto>,
    master_pass: Memo<bool>,
) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let tone = move || status_tone(&unit.with(|u| u.status.clone()));
    let gates = Memo::new(move |_| quick::gates(proto.get(), &unit.get()));
    let cable = Memo::new(move |_| unit.with(quick::cable));
    let readiness = Memo::new(move |_| unit.with(quick::readiness));
    let socket = Memo::new(move |_| unit.with(quick::socket));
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
        <article class="unit" class:unit-alert=move || tone() == "bad">
            <header class="unit-head">
                <h3 class="unit-title">{move || unit_name(proto.get(), number)}</h3>
                <span
                    class=move || format!("chip chip-{}", tone())
                    title=move || format!("Status sent to the CSMS: {}", unit.with(|u| clean(&u.status)))
                >{move || unit.with(|u| clean(&u.status))}</span>
                <span class="spacer"></span>
                <span class="unit-cable" class:on=move || unit.with(|u| u.ev_connected)>
                    {move || if unit.with(|u| u.ev_connected) { "EV plugged in" } else { "No EV" }}
                </span>
            </header>

            // While a transaction runs, it leads the card: its id and token, what it does when
            // the status chip does not say it, then the energy and the battery, large.
            {move || match unit.with(|u| u.tx.clone()) {
                Some(tx) => {
                    let state = unit.with(|u| state_word(proto.get(), u));
                    let (value, suffix) = energy_parts(tx.energy_wh.unwrap_or(0));
                    let waiting = unit.with(needs_meter_sample);
                    let soc = unit.with(|u| u.soc);
                    let power_w = unit.with(|u| shows_power(u).then_some(u.power_w));
                    let id = clean(&tx.id);
                    view! {
                        <div class="hero">
                            <div class="hero-head">
                                <span class="hero-tx">
                                    "Transaction "
                                    <span class="mono" title=id.clone()>{short_id(&id)}</span>
                                </span>
                                {tx.token.as_deref().map(|token| view! {
                                    <span class="sep" aria-hidden="true">"·"</span>
                                    <span class="mono hero-token" title="Token">{clean(token)}</span>
                                })}
                                <span class="spacer"></span>
                                {state.map(|(words, tone)| view! {
                                    <span class=format!("hero-state tone-{tone}") title="Charging state of the transaction">{words}</span>
                                })}
                                {tx.started_at.clone().map(|ts| view! {
                                    <span class="hero-since">"since " <Time ts=ts/></span>
                                })}
                            </div>
                            <div class="metrics">
                                <div class="metric">
                                    <span class="metric-label">"Energy"</span>
                                    <span class="metric-value">{value}<small>{suffix}</small></span>
                                    {waiting.then(|| view! {
                                        <span
                                            class="metric-hint"
                                            title="This station runs without an EV battery model (--ev-battery-wh), so its meter stands still. Each meter sample adds the energy you enter."
                                        >"No EV model: rises with each meter sample"</span>
                                    })}
                                </div>
                                {soc.map(|soc| view! {
                                    <div class="metric">
                                        <span class="metric-label">"Battery"</span>
                                        <span class="metric-value">{soc}<small>"%"</small></span>
                                        <span class="soc-bar" role="img" aria-label=format!("State of charge {soc} %")>
                                            // Set through the CSSOM: the page's CSP refuses style attributes.
                                            <span class="soc-fill" style:width=format!("{}%", soc.min(100))></span>
                                        </span>
                                    </div>
                                })}
                                {power_w.map(|w| {
                                    let (words, tone) = flow(w);
                                    view! {
                                        <div class="metric">
                                            <span class="metric-label">"Power"</span>
                                            <span class="metric-value">{signed_power(w)}</span>
                                            <span class=format!("metric-hint tone-{tone}")>{words}</span>
                                        </div>
                                    }
                                })}
                            </div>
                        </div>
                    }
                    .into_any()
                }
                None => view! {
                    {move || unit.with(|u| u.authorization.clone().map(|auth| (auth, u.connect_by.clone()))).map(|(auth, deadline)| view! {
                        <p class="hero-token">
                            {clean(&auth)}
                            {deadline.map(|ts| view! { <span class="tone-busy">" · Connect by " <Time ts=ts/></span> })}
                        </p>
                    })}
                    <p class="hero-idle">{move || unit.with(idle_hint)}</p>
                }
                .into_any(),
            }}

            // The rest of the facts in one small line; an error code or a reservation joins it
            // only while there is one.
            <dl class="unit-meta">
                <Show when=move || unit.with(meter_in_meta)>
                    <div>
                        <dt>"Meter"</dt>
                        <dd>{move || energy(unit.with(|u| u.meter_wh))}</dd>
                    </div>
                </Show>
                <Show
                    when=is_v2
                    fallback=move || view! {
                        {move || unit.with(|u| u.error_code.clone()).map(|code| view! {
                            <div>
                                <dt>"Error code"</dt>
                                <dd class="bad-text">{clean(&code)}</dd>
                            </div>
                        })}
                    }
                >
                    <div>
                        <dt>"Offered power"</dt>
                        <dd>{move || unit.with(|u| u.offered_w.map_or_else(|| "No limit".to_owned(), power))}</dd>
                    </div>
                    <Show when=move || unit.with(|u| u.connectors.len() > 1)>
                        <div>
                            <dt>"Connectors"</dt>
                            <dd>{move || unit.with(|u| {
                                u.connectors.iter().map(|(id, status)| format!("{id} {}", clean(status))).collect::<Vec<_>>().join(", ")
                            })}</dd>
                        </div>
                    </Show>
                </Show>
                {move || unit.with(|u| u.reservation.clone()).map(|token| view! {
                    <div>
                        <dt>"Reserved for"</dt>
                        <dd>{clean(&token)}</dd>
                    </div>
                })}
                {move || unit.with(|u| u.operation_mode.clone()).map(|mode| view! {
                    <div title="Operation mode of the transaction (V2X)">
                        <dt>"Mode"</dt>
                        <dd>{clean(&mode)}</dd>
                    </div>
                })}
                {move || unit.with(|u| u.total_cost.map(|cost| money(cost, u.currency.as_deref()))).map(|cost| view! {
                    <div><dt>"Total cost"</dt><dd>{clean(&cost)}</dd></div>
                })}
                {move || unit.with(|u| u.final_cost.clone()).map(|cost| view! {
                    <div><dt>"Final cost"</dt><dd>{clean(&cost)}</dd></div>
                })}
                {move || unit.with(|u| u.tariff_id.clone()).map(|id| view! {
                    <div><dt>"Tariff"</dt><dd>{clean(&id)}</dd></div>
                })}
                {move || unit.with(|u| u.transaction_limits.clone()).map(|limits| view! {
                    <div><dt>"Transaction limits"</dt><dd>{clean(&limits)}</dd></div>
                })}
                {move || unit.with(|u| u.limit_reached.clone()).map(|reason| view! {
                    <div><dt>"Limit reached"</dt><dd class="tone-busy">{clean(&reason)}</dd></div>
                })}
                {move || unit.with(|u| (u.export_wh > 0).then_some(u.export_wh)).map(|wh| view! {
                    <div title="Export register: the energy EVs gave back">
                        <dt>"Exported"</dt>
                        <dd>{energy(wh)}</dd>
                    </div>
                })}
                {move || unit.with(|u| u.ev_needs.clone()).map(|status| {
                    let tone = needs_tone(&status);
                    view! {
                        <div title="Answer of the CSMS to the ISO 15118 charging needs of the EV">
                            <dt>"EV charging needs"</dt>
                            <dd class=format!("tone-{tone}")>{clean(&status)}</dd>
                        </div>
                    }
                })}
                {move || unit.with(|u| u.battery.clone()).map(|battery| view! {
                    <div>
                        <dt>"Battery"</dt>
                        <dd>
                            {clean(&battery_text(&battery))}
                            {battery.ready.then(|| view! { <span class="tone-ok">" · ready"</span> })}
                        </dd>
                    </div>
                })}
                {move || unit.with(|u| u.card.clone().map(|card| (card, u.currency.clone()))).map(|(card, currency)| view! {
                    <div title=if card.by_csms { "Card payment, authorized by the CSMS" } else { "Card payment, authorized by the terminal" }>
                        <dt>"Card payment"</dt>
                        <dd>
                            <span class="mono">{clean(&card.psp_ref)}</span>
                            {format!(" · {} reserved", money(card.amount, currency.as_deref().map(clean).as_deref()))}
                        </dd>
                    </div>
                })}
                {move || unit.with(|u| u.web_payment.as_ref().and_then(|w| w.held_until.clone())).map(|ts| view! {
                    <div title="NotifyWebPaymentStarted holds local starts on this EVSE">
                        <dt>"Web payment"</dt>
                        <dd class="tone-busy">"Held until " <Time ts=ts/></dd>
                    </div>
                })}
            </dl>
            {move || unit.with(|u| u.web_payment.clone()).and_then(|w| w.url.map(|url| (url, w.url_valid_until))).map(|(url, until)| {
                let url = clean(&url);
                let copy = url.clone();
                view! {
                    <div class="unit-url">
                        <span class="unit-url-label">"QR code URL"</span>
                        <span class="mono unit-url-text">{url}</span>
                        <CopyButton text=Signal::derive(move || copy.clone()) title="Copy the QR code URL"/>
                        {until.map(|ts| view! { <span class="unit-url-until">"Limits kept until " <Time ts=ts/></span> })}
                    </div>
                }
            })}

            // The controls, one row per task: the cable, the token, the transaction.
            <div class="unit-controls">
                <div class="ctl">
                    <span class="ctl-label">"Cable"</span>
                    <div class="ctl-body ev-body">
                        <Action
                            label=Signal::derive(move || cable.get().1.to_owned())
                            title=Signal::derive(move || cable.get().2.to_owned())
                            reason=Signal::derive(move || gates.get().cable)
                            primary=Signal::derive(move || unit.with(|u| u.authorization.is_some() && !u.ev_connected))
                            class="cable-toggle"
                            on_press=Callback::new(move |()| {
                                let (action, label, _) = cable.get_untracked();
                                run_one(label, quick::plug(proto.get_untracked(), action, number));
                            })
                        />
                        {move || readiness.get().map(|ev| view! {
                            <Action
                                label=ev.label.to_owned()
                                title="Change whether the EV accepts power now or when plugged in. Unplugging resets this setting.".to_owned()
                                reason=Signal::derive(move || gates.get().cable)
                                on_press=Callback::new(move |()| run_one(ev.label, ev.step(number)))
                            />
                            <Show when=move || gates.get().cable.is_none()>
                                <span class="unit-cable">{ev.state}</span>
                            </Show>
                        })}
                    </div>
                </div>
                {move || socket.get().map(|plug| view! {
                    <div class="ctl">
                        <span class="ctl-label">"Socket"</span>
                        <div class="ctl-body cable-body">
                            <span>{plug.state}</span>
                            <Action
                                label=plug.label.to_owned()
                                title=if plug.action == "plug_loose" {
                                    "Connect the EV with a plug that cannot lock".to_owned()
                                } else {
                                    "Remove the plug from the station socket".to_owned()
                                }
                                reason=Signal::derive(move || gates.get().cable.or(plug.reason))
                                on_press=Callback::new(move |()| {
                                    run_one(plug.label, quick::plug(proto.get_untracked(), plug.action, number));
                                })
                            />
                        </div>
                    </div>
                })}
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
                                    && !master_pass.get_untracked()
                                    && blocked(|g| g.token).get_untracked().is_none()
                                    && runner.running.with_untracked(Option::is_none)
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
                                {proto.get_untracked().token_types()
                                    .iter()
                                    .map(|t| view! { <option value=*t selected=move || token_type.get() == *t>{*t}</option> })
                                    .collect_view()}
                            </select>
                        </Show>
                        <Action
                            label="Present token".to_owned()
                            title=present_title(proto.get_untracked()).to_owned()
                            primary=Signal::derive(move || unit.with(present_leads))
                            reason=blocked(|g| g.token)
                            on_press=Callback::new(present)
                        />
                        <Show when=move || master_pass.get()>
                            <Action
                                label="Use as master pass".to_owned()
                                title="Choose one transaction or all of them after authorization".to_owned()
                                reason=Signal::derive(move || token.with(|t| t.trim().is_empty())
                                    .then_some("Enter a master pass token first."))
                                on_press=Callback::new(move |()| {
                                    runner.run(store, "Present master pass".to_owned(), vec![serde_json::json!({
                                        "action":"present_master_pass", "id_token":token.get_untracked().trim(),
                                        "type": token_type.get_untracked()
                                    })]);
                                })
                            />
                            <span class="hint">"Present token stops all transactions for a master pass. Use as master pass lets you choose."</span>
                        </Show>
                    </div>
                </div>
                <div class="ctl">
                    <span class="ctl-label">"Transaction"</span>
                    <div class="ctl-body tx-body">
                        <Action
                            label="Stop transaction".to_owned()
                            title="Stop the transaction with the reason Local".to_owned()
                            class="stop-button"
                            // The likely next step while a transaction runs.
                            primary=Signal::derive(move || unit.with(|u| u.tx.is_some()))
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
                                            && runner.running.with_untracked(Option::is_none)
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
                                class="sample-button"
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
