//! The step runner: a picker over the static step table of the station's protocol, a form
//! generated from the table or a raw JSON editor, and the report of each step run.

pub mod form;
pub mod runner;
pub mod table;

use leptos::prelude::*;
use serde_json::Value;

use crate::store::use_store;
use crate::ui::{Empty, ErrorLine, Glyph, Icon, sentence_case};
use crate::util::pretty;
use form::{build_step, field_value, initial_values, parse_raw};
use runner::use_runner;
use table::{Field, Kind, Proto, Step};

/// The step the picker starts on.
const FIRST_STEP: &str = "plug";

/// Which editor the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Form,
    Raw,
}

/// Fires `submit` on Ctrl+Enter or Cmd+Enter inside a textarea (Enter alone adds a line).
fn submit_on_ctrl_enter(event: &leptos::ev::KeyboardEvent, submit: impl Fn()) {
    if event.key() == "Enter" && (event.ctrl_key() || event.meta_key()) {
        event.prevent_default();
        submit();
    }
}

#[component]
pub fn StepRunner(proto: Proto) -> impl IntoView {
    let selected = RwSignal::new(
        table::find(proto, FIRST_STEP)
            .or_else(|| table::table(proto).first())
            .map(|step| step.name),
    );
    let search = RwSignal::new(String::new());
    let matches = Memo::new(move |_| {
        let needle = search.get().trim().to_lowercase();
        table::table(proto)
            .iter()
            .filter(|step| {
                needle.is_empty()
                    || step.name.contains(&needle)
                    || step.title.to_lowercase().contains(&needle)
                    || step.summary.to_lowercase().contains(&needle)
            })
            .copied()
            .collect::<Vec<Step>>()
    });
    view! {
        <section class="runner" aria-label="Step runner">
            <header class="section-head">
                <h3>"Run a step"</h3>
                <span class="muted">{format!("OCPP {} steps", proto.label())}</span>
            </header>
            <div class="runner-body">
                <aside class="step-list" aria-label="Steps">
                    <input
                        class="input"
                        type="search"
                        placeholder="Search steps"
                        aria-label="Search steps"
                        autocomplete="off"
                        prop:value=move || search.get()
                        on:input=move |e| search.set(event_target_value(&e))
                        on:keydown=move |e| {
                            // Enter takes the only step that is left.
                            if e.key() == "Enter" {
                                let only = matches.with(|list| match list.as_slice() {
                                    [one] => Some(one.name),
                                    _ => None,
                                });
                                if only.is_some() {
                                    e.prevent_default();
                                    selected.set(only);
                                }
                            }
                        }
                    />
                    <div class="step-scroll">
                        <Show when=move || matches.with(Vec::is_empty)>
                            <Empty>"No step matches."</Empty>
                        </Show>
                        {move || {
                            let list = matches.get();
                            table::groups(proto)
                                .into_iter()
                                .filter_map(|group| {
                                    let items: Vec<Step> =
                                        list.iter().filter(|s| s.group == group).copied().collect();
                                    (!items.is_empty()).then_some((group, items))
                                })
                                .map(|(group, items)| view! {
                                    <h4 class="step-group">{group}</h4>
                                    {items
                                        .into_iter()
                                        .map(|step| view! {
                                            <button
                                                class="step-item"
                                                type="button"
                                                class:selected=move || selected.get() == Some(step.name)
                                                aria-pressed=move || (selected.get() == Some(step.name)).to_string()
                                                on:click=move |_| selected.set(Some(step.name))
                                            >
                                                <span class="step-title">{step.title}</span>
                                                <span class="step-name">{step.name}</span>
                                            </button>
                                        })
                                        .collect_view()}
                                })
                                .collect_view()
                        }}
                    </div>
                </aside>
                <div class="step-panel">
                    {move || match selected.get().and_then(|name| table::find(proto, name)) {
                        Some(step) => view! { <StepForm step=*step/> }.into_any(),
                        None => view! { <Empty>"Pick a step to build a request."</Empty> }.into_any(),
                    }}
                </div>
            </div>
        </section>
    }
}

/// One field of a form: the label, the control for its kind, its hint and its problem.
#[derive(Clone)]
struct FieldState {
    field: Field,
    value: RwSignal<String>,
    touched: RwSignal<bool>,
}

#[component]
fn StepForm(step: Step) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let mode = RwSignal::new(Mode::Form);
    let fields: Vec<FieldState> = step
        .fields
        .iter()
        .zip(initial_values(&step))
        .map(|(field, value)| FieldState {
            field: *field,
            value: RwSignal::new(value),
            touched: RwSignal::new(false),
        })
        .collect();
    let raw_text = RwSignal::new(pretty(&serde_json::json!({ "action": step.name })));
    let error = RwSignal::new(None::<String>);

    let form_json = {
        let fields = fields.clone();
        move || -> Result<Value, String> {
            let values: Vec<String> = fields.iter().map(|f| f.value.get_untracked()).collect();
            build_step(&step, &values)
        }
    };
    let submit = {
        let fields = fields.clone();
        let form_json = form_json.clone();
        move || {
            if runner.running.get_untracked().is_some() {
                return;
            }
            let built = if mode.get_untracked() == Mode::Raw {
                parse_raw(&raw_text.get_untracked())
            } else {
                for field in &fields {
                    field.touched.set(true);
                }
                form_json()
            };
            match built {
                Ok(json) => {
                    error.set(None);
                    runner.run(store, step.title.to_owned(), vec![json]);
                }
                Err(message) => error.set(Some(message)),
            }
        }
    };
    let submit_key = submit.clone();
    let to_raw = {
        let form_json = form_json.clone();
        move |_| {
            // The editor starts with what the form says; a form that is not valid yet gives
            // the bare step.
            let json = form_json().unwrap_or_else(|_| serde_json::json!({ "action": step.name }));
            raw_text.set(pretty(&json));
            error.set(None);
            mode.set(Mode::Raw);
        }
    };
    view! {
        <form
            class="step-form"
            on:submit=move |e| {
                e.prevent_default();
                submit();
            }
        >
            <h3>{step.title}</h3>
            <p class="muted">{sentence_case(step.summary)}</p>
            <div class="mode-tabs" role="tablist" aria-label="Editor">
                <button
                    class="mode-tab"
                    type="button"
                    role="tab"
                    class:active=move || mode.get() == Mode::Form
                    aria-selected=move || (mode.get() == Mode::Form).to_string()
                    on:click=move |_| {
                        error.set(None);
                        mode.set(Mode::Form);
                    }
                >"Form"</button>
                <button
                    class="mode-tab"
                    type="button"
                    role="tab"
                    class:active=move || mode.get() == Mode::Raw
                    aria-selected=move || (mode.get() == Mode::Raw).to_string()
                    on:click=to_raw
                >"Raw JSON"</button>
            </div>
            {move || if mode.get() == Mode::Raw {
                let submit_key = submit_key.clone();
                view! {
                    <label class="field">
                        <span class="field-label">"Step (JSON)"</span>
                        <textarea
                            class="input mono"
                            rows="10"
                            spellcheck="false"
                            prop:value=move || raw_text.get()
                            on:input=move |e| raw_text.set(event_target_value(&e))
                            on:keydown=move |e| submit_on_ctrl_enter(&e, submit_key.clone())
                        ></textarea>
                        <span class="hint">
                            "One step as a JSON object with an \"action\". It is sent as written; changes here do not return to the form. Ctrl+Enter runs it."
                        </span>
                    </label>
                }
                .into_any()
            } else if fields.is_empty() {
                view! { <p class="muted">"This step takes no input."</p> }.into_any()
            } else {
                fields
                    .iter()
                    .cloned()
                    .map(|field| view! { <FieldInput state=field/> })
                    .collect_view()
                    .into_any()
            }}
            <ErrorLine text=error/>
            <div class="form-actions">
                <button
                    class="button primary"
                    type="submit"
                    disabled=move || runner.running.get().is_some()
                >
                    <Icon glyph=Glyph::Play/>
                    "Run step"
                </button>
                <span class="run-note muted" role="status">
                    {move || runner.running.get().map_or_else(
                        String::new,
                        |label| format!("Waiting for {label} to finish."),
                    )}
                </span>
            </div>
        </form>
    }
}

#[component]
fn FieldInput(state: FieldState) -> impl IntoView {
    let FieldState {
        field,
        value,
        touched,
    } = state;
    let problem = Memo::new(move |_| {
        let text = value.get();
        if !touched.get() {
            return None;
        }
        field_value(&field, &text).err()
    });
    let mark = move || touched.set(true);
    let optional_blank = (!field.required).then(|| {
        view! { <option value="" selected=move || value.get().is_empty()>"(not set)"</option> }
    });
    let control = match field.kind {
        Kind::Choice(choices) => view! {
            <select
                class="input"
                prop:value=move || value.get()
                on:change=move |e| {
                    value.set(event_target_value(&e));
                    mark();
                }
            >
                {optional_blank}
                {choices
                    .iter()
                    .map(|choice| {
                        let choice = *choice;
                        view! { <option value=choice selected=move || value.get() == choice>{choice}</option> }
                    })
                    .collect_view()}
            </select>
        }
        .into_any(),
        Kind::Bool => view! {
            <select
                class="input"
                prop:value=move || value.get()
                on:change=move |e| {
                    value.set(event_target_value(&e));
                    mark();
                }
            >
                {["true", "false"]
                    .into_iter()
                    .map(|choice| view! { <option value=choice selected=move || value.get() == choice>{choice}</option> })
                    .collect_view()}
            </select>
        }
        .into_any(),
        Kind::Value | Kind::Object => view! {
            <textarea
                class="input mono"
                rows="4"
                spellcheck="false"
                prop:value=move || value.get()
                on:input=move |e| {
                    value.set(event_target_value(&e));
                    mark();
                }
            ></textarea>
        }
        .into_any(),
        Kind::Integer { .. } | Kind::Text => view! {
            <input
                class="input"
                type="text"
                autocomplete="off"
                spellcheck="false"
                inputmode=if matches!(field.kind, Kind::Integer { .. }) { "numeric" } else { "text" }
                prop:value=move || value.get()
                on:input=move |e| {
                    value.set(event_target_value(&e));
                    mark();
                }
            />
        }
        .into_any(),
    };
    view! {
        <label class="field">
            <span class="field-label">
                {field.label}
                {field.required.then(|| view! { <span class="req" title="required">" *"</span> })}
            </span>
            {control}
            {(!field.hint.is_empty()).then(|| view! { <span class="hint">{field.hint}</span> })}
            <span class="field-error" role="alert">{move || problem.get().map_or_default(|p| format!("{} {p}.", field.label))}</span>
        </label>
    }
}
