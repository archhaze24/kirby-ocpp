//! The Commands tab: the action list of the station's protocol, generated forms and the
//! answers of the calls sent from them. The form rules mirror the terminal UI (see `form`).

mod answers;
mod form;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};

use crate::api::{ActionSpec, ActiveTx, ApiError, FieldSpec, TransactionList, encode};
use crate::store::{use_store, use_tx_fetch};
use crate::ui::{Empty, ErrorLine, Flash, Time, sentence_case};
use crate::util::{clean, focus_form, now_rfc3339, pretty};
use answers::{AnswerView, from_envelope, from_refusal, status_chip};
pub use form::json_object;
use form::{
    ANY, FOLDING_ACTION, build_payload, der_object_for, field_value, foldable, folded_label, folds,
    transaction_label,
};

/// The key of the "custom call" entry of the list.
const CUSTOM: &str = "\u{0}custom";
/// Answers kept in the panel.
const OUTCOME_CAP: usize = 20;
/// Actions whose Send asks for a second click, and the label of that click.
const CONFIRMED: [(&str, &str); 1] = [("Reset", "Confirm reset")];
/// Why Send is off for a station that is not connected.
const OFFLINE: &str = "The station is offline.";

static REQUEST_ID: AtomicU32 = AtomicU32::new(0);

/// A fresh request id for the fields that take one (`remoteStartId`, `requestId`).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn next_request_id() -> u32 {
    // Different on every page load, small enough for a 32-bit signed field.
    let start = (js_sys::Date::now() / 1000.0) as u64 % 1_000_000 + 1;
    let _ = REQUEST_ID.compare_exchange(0, start as u32, Ordering::Relaxed, Ordering::Relaxed);
    REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

/// Normalizes a valid time to UTC whole seconds, like the terminal UI.
fn utc_seconds(text: &str) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(text));
    if date.get_time().is_nan() {
        return text.to_owned();
    }
    let iso = String::from(date.to_iso_string());
    match iso.split_once('.') {
        Some((head, _)) => format!("{head}Z"),
        None => iso,
    }
}

/// What a form field starts with.
fn initial_value(spec: &FieldSpec) -> String {
    match spec.ty.as_str() {
        "choice" | "boolean" => {
            let first = if spec.ty == "boolean" {
                Some("true".to_owned())
            } else {
                spec.choices.first().cloned()
            };
            spec.default
                .clone()
                .or(if spec.required { first } else { None })
                .unwrap_or_else(|| ANY.to_owned())
        }
        "transaction" => String::new(),
        _ => match spec.name.as_str() {
            "remoteStartId" | "requestId" => next_request_id().to_string(),
            "timestamp" if spec.ty == "timestamp" => now_rfc3339(),
            _ => spec.default.clone().unwrap_or_default(),
        },
    }
}

/// One answer shown in the outcome panel.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    seq: u64,
    action: String,
    /// When the answer came, as a timestamp.
    at: String,
    answer: AnswerView,
}

#[component]
pub fn CommandsTab(id: String) -> impl IntoView {
    let store = use_store();
    let station = {
        let id = id.clone();
        Memo::new(move |_| store.station(&id))
    };
    let online = Signal::derive(move || station.get().is_some_and(|s| s.connected));
    let protocol = Memo::new(move |_| {
        station
            .get()
            .and_then(|s| s.protocol)
            .unwrap_or_else(|| "ocpp1.6".to_owned())
    });
    // The action table is shared with the overview: read once per protocol.
    let table = Memo::new(move |_| {
        store
            .actions
            .with(|tables| tables.get(&protocol.get()).cloned())
    });
    let table_error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let protocol = protocol.get();
        store.need_token.track();
        spawn_local(async move {
            let result = store.ensure_actions(&protocol).await;
            table_error.try_set(result.err().map(|e| e.to_string()));
        });
    });

    // A shortcut of the overview leaves its command here: take it once.
    let prefill = store.prefill.get_untracked().filter(|p| p.station == id);
    if prefill.is_some() {
        store.prefill.set(None);
    }
    let preset = RwSignal::new(prefill.as_ref().map_or_else(Vec::new, |p| p.values.clone()));
    let selected = RwSignal::new(prefill.map(|p| p.action));
    let pick = move |name: String| {
        preset.set(Vec::new());
        selected.set(Some(name));
    };

    let search = RwSignal::new(String::new());
    let outcomes = RwSignal::new(Vec::<Outcome>::new());
    let seq = StoredValue::new(0_u64);

    let groups = Memo::new(move |_| {
        let needle = search.get().trim().to_lowercase();
        let Some(list) = table.get() else {
            return Vec::new();
        };
        let mut groups: Vec<(String, Vec<ActionSpec>)> = Vec::new();
        for action in list.actions {
            let hit = needle.is_empty()
                || action.name.to_lowercase().contains(&needle)
                || action.title.to_lowercase().contains(&needle)
                || action.summary.to_lowercase().contains(&needle);
            if !hit {
                continue;
            }
            match groups.iter_mut().find(|(group, _)| *group == action.group) {
                Some((_, items)) => items.push(action),
                None => groups.push((action.group.clone(), vec![action])),
            }
        }
        groups
    });

    // The call itself: sends, then records the answer for the panel.
    let send = {
        let id = id.clone();
        Callback::new(move |(action, payload): (String, Value)| {
            let id = id.clone();
            let path = format!("/v1/stations/{}/calls", encode(&id));
            let body = json!({"action": action, "payload": payload}).to_string();
            spawn_local(async move {
                let result = store.send("POST", &path, Some(&body)).await;
                let answer = match result {
                    Ok(text) => from_envelope(&text),
                    Err(ApiError::Http { code, message, .. }) => from_refusal(&code, &message),
                    Err(e) => from_refusal("", &e.to_string()),
                };
                let Some(n) = seq.try_update_value(|n| {
                    *n += 1;
                    *n - 1
                }) else {
                    return;
                };
                outcomes.try_update(|list| {
                    list.insert(
                        0,
                        Outcome {
                            seq: n,
                            action,
                            at: now_rfc3339(),
                            answer,
                        },
                    );
                    list.truncate(OUTCOME_CAP);
                });
            });
        })
    };

    let form_station = id.clone();
    view! {
        <div class="commands">
            <ErrorLine text=table_error/>
            <aside class="action-list" aria-label="Actions">
                <input class="input" type="search" placeholder="Search actions" aria-label="Search actions"
                    autocomplete="off"
                    prop:value=move || search.get()
                    on:input=move |e| search.set(event_target_value(&e))
                    on:keydown=move |e| {
                        // Enter takes the only action that is left.
                        if e.key() == "Enter" {
                            let only = groups.with(|groups| {
                                let mut all = groups.iter().flat_map(|(_, items)| items);
                                match (all.next(), all.next()) {
                                    (Some(one), None) => Some(one.name.clone()),
                                    _ => None,
                                }
                            });
                            if let Some(name) = only {
                                e.prevent_default();
                                pick(name);
                            }
                        }
                    }/>
                <div class="action-scroll">
                    <button
                        class="action"
                        class:selected=move || selected.get().as_deref() == Some(CUSTOM)
                        on:click=move |_| pick(CUSTOM.to_owned())
                    >
                        <span class="action-title">"Custom call"</span>
                        <span class="action-summary">"Any action name with a JSON payload"</span>
                    </button>
                    <Show when=move || groups.with(Vec::is_empty) && table.get().is_some()>
                        <Empty>"No action matches."</Empty>
                    </Show>
                    <For each=move || groups.get() key=|(group, items)| (group.clone(), items.len()) children=move |(group, items)| {
                        view! {
                            <h4 class="action-group">{if group == "security" { "Security" } else { "Core" }}</h4>
                            {items.into_iter().map(|action| {
                                let name = action.name.clone();
                                let choice = action.name.clone();
                                view! {
                                    <button
                                        class="action"
                                        class:selected=move || selected.get().as_deref() == Some(name.as_str())
                                        on:click=move |_| pick(choice.clone())
                                    >
                                        <span class="action-title">{sentence_case(&action.title)}</span>
                                        {(!same_words(&action.title, &action.name)).then(|| view! {
                                            <span class="action-name">{action.name.clone()}</span>
                                        })}
                                    </button>
                                }
                            }).collect_view()}
                        }
                    }/>
                </div>
            </aside>
            <div class="action-panel">
                {move || {
                    let station_id = form_station.clone();
                    match selected.get() {
                        None => view! {
                            <div class="action-form action-empty">
                                <Empty>"Pick an action at the left to build a request. Nothing is sent before Send."</Empty>
                            </div>
                        }.into_any(),
                        Some(name) if name == CUSTOM => view! {
                            <CustomForm send=send online=online/>
                        }.into_any(),
                        Some(name) => match table.get() {
                            None => view! { <Empty>"Loading actions…"</Empty> }.into_any(),
                            Some(list) => match list.actions.into_iter().find(|a| a.name == name) {
                                Some(spec) => view! {
                                    <ActionForm station=station_id spec=spec send=send online=online preset=preset.get_untracked()/>
                                }.into_any(),
                                None => view! { <Empty>"This action is not in the table of the station's protocol."</Empty> }.into_any(),
                            },
                        },
                    }
                }}
                <Outcomes outcomes=outcomes/>
            </div>
        </div>
    }
}

#[component]
fn Outcomes(outcomes: RwSignal<Vec<Outcome>>) -> impl IntoView {
    view! {
        <section class="outcomes" aria-label="Results" aria-live="polite">
            <header class="section-head">
                <h3>"Results"</h3>
                <button class="button small" on:click=move |_| outcomes.set(Vec::new())
                    disabled=move || outcomes.with(Vec::is_empty)>"Clear"</button>
            </header>
            <Show when=move || outcomes.with(Vec::is_empty)>
                <Empty>"Calls you send report here, newest first, each with the answer of the station."</Empty>
            </Show>
            <For each=move || outcomes.get() key=|o| o.seq children=move |o| view! { <OutcomeItem outcome=o/> }/>
        </section>
    }
}

#[component]
fn OutcomeItem(outcome: Outcome) -> impl IntoView {
    let raw = RwSignal::new(false);
    let Outcome {
        action, at, answer, ..
    } = outcome;
    let AnswerView {
        kind,
        status,
        headline,
        payload,
        raw: envelope,
    } = answer;
    let friendly = move || {
        view! {
            {headline.clone().map(|h| view! { <p class="outcome-line">{clean(&h)}</p> })}
            {payload.clone().map(|p| view! { <pre class="json scroll">{p}</pre> })}
        }
    };
    let raw_view = move || view! { <pre class="json scroll">{envelope.clone()}</pre> };
    view! {
        <article class="outcome">
            <header>
                <span class=format!("chip {}", kind.chip())>{kind.label()}</span>
                {status.map(|s| view! { <span class=format!("chip {}", status_chip(&s))>{clean(&s)}</span> })}
                <strong>{clean(&action)}</strong>
                <span class="muted"><Time ts=at/></span>
                <span class="spacer"></span>
                <button class="button small" type="button"
                    aria-pressed=move || raw.get().to_string()
                    on:click=move |_| raw.update(|on| *on = !*on)>"Raw"</button>
            </header>
            {move || if raw.get() { raw_view().into_any() } else { friendly().into_any() }}
        </article>
    }
}

/// Fires `submit` on Ctrl+Enter or Cmd+Enter inside a textarea (Enter alone adds a line).
fn submit_on_ctrl_enter(event: &leptos::ev::KeyboardEvent, submit: impl Fn()) {
    if event.key() == "Enter" && (event.ctrl_key() || event.meta_key()) {
        event.prevent_default();
        submit();
    }
}

/// The Send button of a form: off while the station is offline, with the reason next to it.
#[component]
fn SendRow(
    online: Signal<bool>,
    /// What else keeps Send off.
    #[prop(into)]
    blocked: Signal<bool>,
    #[prop(into)] label: Signal<String>,
    #[prop(into)] armed: Signal<bool>,
) -> impl IntoView {
    view! {
        <div class="form-actions">
            <button
                class="button primary"
                class:armed=move || armed.get()
                type="submit"
                title=move || if online.get() { "" } else { OFFLINE }
                disabled=move || !online.get() || blocked.get()
            >{move || label.get()}</button>
            <Show when=move || !online.get()>
                <span class="hint offline-note" role="status">{OFFLINE}</span>
            </Show>
        </div>
    }
}

#[component]
fn CustomForm(send: Callback<(String, Value)>, online: Signal<bool>) -> impl IntoView {
    let action = RwSignal::new(String::new());
    let payload = RwSignal::new("{}".to_owned());
    let error = RwSignal::new(None::<String>);
    let form_ref = NodeRef::<html::Form>::new();
    Effect::new(move |_| {
        if let Some(form) = form_ref.get() {
            request_animation_frame(move || focus_form(&form));
        }
    });
    let submit = move || {
        if !online.get_untracked() {
            return;
        }
        let name = action.get_untracked();
        let name = name.trim();
        if name.is_empty() {
            error.set(Some("the action name is required".to_owned()));
            return;
        }
        match json_object(&payload.get_untracked()) {
            Ok(value) => {
                error.set(None);
                send.run((name.to_owned(), value));
            }
            Err(e) => error.set(Some(e)),
        }
    };
    view! {
        <form class="action-form" node_ref=form_ref on:submit=move |e| { e.prevent_default(); submit(); }>
            <h3>"Custom call"</h3>
            <p class="muted">"Sends any action with the payload as written. The station answers with a CALLERROR when it does not know the action."</p>
            <label class="field">
                <span class="field-label">"Action"</span>
                <input class="input" type="text" autocomplete="off" placeholder="e.g. GetConfiguration"
                    prop:value=move || action.get()
                    on:input=move |e| action.set(event_target_value(&e))/>
            </label>
            <label class="field">
                <span class="field-label">"Payload (JSON)"</span>
                <textarea class="input mono" rows="8" spellcheck="false"
                    prop:value=move || payload.get()
                    on:input=move |e| payload.set(event_target_value(&e))
                    on:keydown=move |e| submit_on_ctrl_enter(&e, submit)></textarea>
                <span class="hint">"Empty sends {}. Ctrl+Enter sends."</span>
            </label>
            <ErrorLine text=error/>
            <SendRow online=online blocked=false label="Send".to_owned() armed=false/>
        </form>
    }
}

/// One field of a generated form.
#[derive(Clone)]
struct FieldState {
    spec: FieldSpec,
    value: RwSignal<String>,
    touched: RwSignal<bool>,
}

/// Whether a title only repeats the action name ("Reset" and `Reset`): then the name is not shown twice.
fn same_words(title: &str, name: &str) -> bool {
    let letters = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    letters(title) == letters(name)
}

#[component]
fn ActionForm(
    station: String,
    spec: ActionSpec,
    send: Callback<(String, Value)>,
    online: Signal<bool>,
    preset: Vec<(String, String)>,
) -> impl IntoView {
    let store = use_store();
    let txs = {
        let station = station.clone();
        Memo::new(move |_| {
            store
                .station(&station)
                .map_or_default(|s| s.active_transactions)
        })
    };
    // The picker of running transactions also shows each one's token, which the station object
    // does not carry.
    let wants_transactions = spec.fields.iter().any(|f| f.ty == "transaction");
    let tokens = {
        let listed = wants_transactions.then(|| {
            let station = station.clone();
            use_tx_fetch::<TransactionList>(move || {
                format!("/v1/transactions?station={}&state=active", encode(&station))
            })
        });
        Memo::new(move |_| -> HashMap<String, String> {
            listed.map_or_default(|fetched| {
                fetched.data.with(|d| {
                    d.as_ref().map_or_default(|list| {
                        list.transactions
                            .iter()
                            .filter_map(|t| Some((t.id.clone(), t.id_tag.clone()?)))
                            .collect()
                    })
                })
            })
        })
    };
    let raw = spec.input == "raw";
    let template = if raw {
        spec.template
            .as_ref()
            .map_or_else(|| "{}".to_owned(), pretty)
    } else {
        String::new()
    };
    let raw_text = RwSignal::new(template);
    let fields: Vec<FieldState> = spec
        .fields
        .iter()
        .map(|field| FieldState {
            spec: field.clone(),
            value: RwSignal::new(
                preset
                    .iter()
                    .find(|(name, _)| *name == field.name)
                    .map_or_else(|| initial_value(field), |(_, value)| value.clone()),
            ),
            touched: RwSignal::new(false),
        })
        .collect();
    let form_error = RwSignal::new(None::<String>);
    let name = spec.name.clone();
    let confirm_label = CONFIRMED
        .iter()
        .find(|(action, _)| *action == name)
        .map(|(_, label)| *label);
    let armed = Flash::new();
    let form_ref = NodeRef::<html::Form>::new();
    Effect::new(move |_| {
        if let Some(form) = form_ref.get() {
            request_animation_frame(move || focus_form(&form));
        }
    });

    let submit = {
        let fields = fields.clone();
        let name = name.clone();
        move || {
            if !online.get_untracked() {
                return;
            }
            let payload = if raw {
                json_object(&raw_text.get_untracked())
            } else {
                for field in &fields {
                    field.touched.set(true);
                }
                let entries: Vec<(FieldSpec, String)> = fields
                    .iter()
                    .map(|f| (f.spec.clone(), f.value.get_untracked()))
                    .collect();
                build_payload(&entries, &utc_seconds)
            };
            match payload {
                Ok(payload) => {
                    form_error.set(None);
                    // A form that needs it sends on the second press.
                    if confirm_label.is_some() && !armed.is_on() {
                        armed.trigger(4000);
                        return;
                    }
                    armed.off();
                    send.run((name.clone(), payload));
                }
                Err(e) => {
                    armed.off();
                    form_error.set(Some(e));
                }
            }
        }
    };
    let submit_key = submit.clone();
    let blocked = {
        let fields = fields.clone();
        Signal::derive(move || {
            fields
                .iter()
                .any(|f| f.spec.ty == "transaction" && f.spec.required && txs.with(Vec::is_empty))
        })
    };
    let label = Signal::derive(move || {
        match (armed.is_on(), confirm_label) {
            (true, Some(confirm)) => confirm,
            _ => "Send",
        }
        .to_owned()
    });
    view! {
        <form class="action-form" node_ref=form_ref on:submit=move |e| { e.prevent_default(); submit(); }>
            <h3>{sentence_case(&spec.title)}</h3>
            <p class="muted">{sentence_case(&spec.summary)}</p>
            {(!same_words(&spec.title, &spec.name)).then(|| view! {
                <p class="mono action-code">{clean(&spec.name)}</p>
            })}
            {if spec.input == "none" {
                view! { <p class="muted">"This action takes no input."</p> }.into_any()
            } else if raw {
                view! {
                    <label class="field">
                        <span class="field-label">"Payload (JSON)"</span>
                        <textarea class="input mono" rows="12" spellcheck="false"
                            prop:value=move || raw_text.get()
                            on:input=move |e| raw_text.set(event_target_value(&e))
                            on:keydown=move |e| submit_on_ctrl_enter(&e, submit_key.clone())></textarea>
                        <span class="hint">"Empty sends {}. Ctrl+Enter sends."</span>
                    </label>
                }.into_any()
            } else {
                view! { <FormFields action=spec.name.clone() fields=fields.clone() txs=txs tokens=tokens/> }.into_any()
            }}
            <ErrorLine text=form_error/>
            <SendRow online=online blocked=blocked label=label armed=Signal::derive(move || armed.is_on())/>
        </form>
    }
}

/// The fields of a form. The `SetDERControl` form lists its optional control objects last,
/// each as a closed line with its hint; the one the chosen DER control type needs opens by
/// itself.
#[component]
fn FormFields(
    action: String,
    fields: Vec<FieldState>,
    txs: Memo<Vec<ActiveTx>>,
    tokens: Memo<HashMap<String, String>>,
) -> impl IntoView {
    let specs: Vec<FieldSpec> = fields.iter().map(|f| f.spec.clone()).collect();
    let fold = folds(&action, &specs);
    let control_type = (action == FOLDING_ACTION)
        .then(|| {
            fields
                .iter()
                .find(|f| f.spec.name == "controlType")
                .map(|f| f.value)
        })
        .flatten();
    let (folded, plain): (Vec<FieldState>, Vec<FieldState>) =
        fields.into_iter().partition(|f| fold && foldable(&f.spec));
    view! {
        {plain.into_iter().map(|field| view! { <FieldInput field=field txs=txs tokens=tokens/> }).collect_view()}
        {(!folded.is_empty()).then(|| view! {
            <fieldset class="folds">
                <legend class="field-label">"Optional JSON fields"</legend>
                <p class="hint">"Open a field to fill it in; an empty one is left out."</p>
                {folded.into_iter().map(|field| {
                    let name = field.spec.name.clone();
                    let needed = Memo::new(move |_| {
                        let chosen = control_type?.get();
                        (der_object_for(&chosen) == Some(name.as_str())).then_some(chosen)
                    });
                    view! { <FoldedField field=field needed=needed/> }
                }).collect_view()}
            </fieldset>
        })}
    }
}

/// An optional JSON field as one closed line: its name and hint, the editor when opened. It
/// opens for a value, for a problem and while the chosen control type needs it.
#[component]
fn FoldedField(field: FieldState, needed: Memo<Option<String>>) -> impl IntoView {
    let FieldState {
        spec,
        value,
        touched,
    } = field;
    let problem = {
        let spec = spec.clone();
        Memo::new(move |_| {
            let text = value.get();
            if !touched.get() {
                return None;
            }
            field_value(&spec, &text, &|t| t.to_owned()).err()
        })
    };
    let open = RwSignal::new(!value.get_untracked().trim().is_empty());
    Effect::new(move |_| {
        if needed.with(Option::is_some) {
            open.set(true);
        } else if value.get_untracked().trim().is_empty() {
            open.set(false);
        }
    });
    Effect::new(move |_| {
        if problem.with(Option::is_some) {
            open.set(true);
        }
    });
    // The label is the JSON key (`curve`, `freqDroop`): shown as the payload spells it.
    let label = clean(folded_label(&spec.label));
    let hint = sentence_case(&spec.hint);
    view! {
        <details
            class="fold"
            prop:open=move || open.get()
            on:toggle=move |e| open.set(event_target::<web_sys::Element>(&e).has_attribute("open"))
        >
            <summary class="fold-head">
                <span class="fold-label">{label.clone()}</span>
                {move || needed.get().map(|chosen| view! {
                    <span class="badge active">{format!("Needed for {}", clean(&chosen))}</span>
                })}
                {move || (!open.get() && !value.with(|v| v.trim().is_empty())).then(|| view! {
                    <span class="badge">"Filled in"</span>
                })}
                {(!hint.is_empty()).then(|| view! { <span class="hint fold-hint">{hint}</span> })}
            </summary>
            <div class="fold-body">
                <textarea class="input mono" rows="4" spellcheck="false" aria-label=label
                    prop:value=move || value.get()
                    on:input=move |e| { value.set(event_target_value(&e)); touched.set(true); }></textarea>
                <span class="field-error" role="alert">{move || problem.get().unwrap_or_default()}</span>
            </div>
        </details>
    }
}

#[component]
fn FieldInput(
    field: FieldState,
    txs: Memo<Vec<ActiveTx>>,
    tokens: Memo<HashMap<String, String>>,
) -> impl IntoView {
    let FieldState {
        spec,
        value,
        touched,
    } = field;
    // A transaction field starts on the first running transaction and follows the list.
    if spec.ty == "transaction" {
        Effect::new(move |_| {
            let list = txs.get();
            let current = value.get_untracked();
            if !list.iter().any(|t| t.id == current) {
                value.set(if spec.required {
                    list.first().map_or_default(|t| t.id.clone())
                } else {
                    String::new()
                });
            }
        });
    }
    let problem = {
        let spec = spec.clone();
        Memo::new(move |_| {
            let text = value.get();
            if !touched.get() {
                return None;
            }
            field_value(&spec, &text, &|t| t.to_owned()).err()
        })
    };
    let mark = move || touched.set(true);
    let optional_any = (!spec.required).then(
        || view! { <option value="" selected=move || value.get().is_empty()>"(any)"</option> },
    );
    let control = match spec.ty.as_str() {
        "choice" | "boolean" => {
            let choices: Vec<String> = if spec.ty == "boolean" {
                vec!["true".to_owned(), "false".to_owned()]
            } else {
                spec.choices.clone()
            };
            view! {
                <select class="input" prop:value=move || value.get()
                    on:change=move |e| { value.set(event_target_value(&e)); mark(); }>
                    {optional_any}
                    {choices.into_iter().map(|c| {
                        let current = c.clone();
                        let label = c.clone();
                        view! { <option value=c selected=move || value.get() == current>{label}</option> }
                    }).collect_view()}
                </select>
            }.into_any()
        }
        "transaction" => view! {
            <select class="input" prop:value=move || value.get() disabled=move || txs.with(Vec::is_empty)
                on:change=move |e| { value.set(event_target_value(&e)); mark(); }>
                {optional_any}
                {move || {
                    let list = txs.get();
                    if list.is_empty() {
                        view! { <option value="">"No active transaction"</option> }.into_any()
                    } else {
                        let tokens = tokens.get();
                        list.into_iter().map(|tx| {
                            let id = tx.id.clone();
                            let text = transaction_label(&tx.id, tx.evse, tx.connector, tokens.get(&tx.id).map(String::as_str));
                            view! { <option value=tx.id.clone() selected=move || value.get() == id>{text}</option> }
                        }).collect_view().into_any()
                    }
                }}
            </select>
        }.into_any(),
        "json" | "pem" => view! {
            <textarea class="input mono" rows="4" spellcheck="false"
                prop:value=move || value.get()
                on:input=move |e| { value.set(event_target_value(&e)); mark(); }></textarea>
        }.into_any(),
        other => {
            let numeric = other == "integer";
            view! {
                <input class="input" type="text" autocomplete="off" spellcheck="false"
                    inputmode=if numeric { "numeric" } else { "text" }
                    prop:value=move || value.get()
                    on:input=move |e| { value.set(event_target_value(&e)); mark(); }/>
            }.into_any()
        }
    };
    view! {
        <label class="field">
            <span class="field-label">
                {sentence_case(&spec.label)}
                {spec.required.then(|| view! { <span class="req" title="required">" *"</span> })}
            </span>
            {control}
            {(!spec.hint.is_empty()).then(|| view! { <span class="hint">{sentence_case(&spec.hint)}</span> })}
            <span class="field-error" role="alert">{move || problem.get().unwrap_or_default()}</span>
        </label>
    }
}
