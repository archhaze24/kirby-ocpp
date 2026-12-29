//! The step runner: a picker over the static step table of the station's protocol, a form
//! generated from the table or a raw JSON editor, and the report of each step run.

pub mod form;
pub mod runner;
pub mod table;

use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;

use crate::store::use_store;
use crate::ui::{Empty, ErrorLine, sentence_case};
use crate::util::pretty;
use form::{build_step, field_value, initial_values, parse_raw, run_label, with_unit};
use runner::{Results, use_runner};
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

/// The steps of `table` that match `needle`, in the order the picker shows them: by group, then
/// as in the table.
fn matching(proto: Proto, needle: &str) -> Vec<Step> {
    let needle = needle.trim().to_lowercase();
    let hits: Vec<Step> = table::table(proto)
        .iter()
        .filter(|step| {
            needle.is_empty()
                || step.name.contains(&needle)
                || step.title.to_lowercase().contains(&needle)
                || step.summary.to_lowercase().contains(&needle)
        })
        .copied()
        .collect();
    table::groups(proto)
        .into_iter()
        .flat_map(|group| hits.iter().filter(move |s| s.group == group).copied())
        .collect()
}

/// The step after (`down`) or before the one named `current` in `list`; the first or the last
/// when `current` is not in it.
fn neighbour(list: &[Step], current: Option<&str>, down: bool) -> Option<&'static str> {
    let end = list.len().checked_sub(1)?;
    let index = match current.and_then(|name| list.iter().position(|s| s.name == name)) {
        Some(i) if down => (i + 1).min(end),
        Some(i) => i.saturating_sub(1),
        None if down => 0,
        None => end,
    };
    list.get(index).map(|step| step.name)
}

/// The DOM id of a step in the list.
fn option_id(name: &str) -> String {
    format!("step-option-{name}")
}

/// Scrolls the list just enough to show the step `name`.
fn reveal(list: NodeRef<leptos::html::Div>, name: &'static str) {
    request_animation_frame(move || {
        let Some(container) = list.get_untracked() else {
            return;
        };
        let Some(item) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(&option_id(name)))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        else {
            return;
        };
        let top = item.offset_top();
        let bottom = top + item.offset_height();
        let view_top = container.scroll_top();
        let view_bottom = view_top + container.client_height();
        if top < view_top {
            container.set_scroll_top(top);
        } else if bottom > view_bottom {
            container.set_scroll_top(bottom - container.client_height());
        }
    });
}

/// Moves the focus to the first field of the form, or to Run step when it has none.
fn focus_form() {
    request_animation_frame(|| {
        if let Some(target) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| {
                d.query_selector(".step-form .field .input, .step-form button[type=submit]")
                    .ok()
                    .flatten()
            })
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = target.focus();
        }
    });
}

/// Scrolls the results into view when they sit under the form (narrow screens), so the answer
/// of a run is not below the fold.
fn reveal_results() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let narrow = window
        .inner_width()
        .ok()
        .and_then(|w| w.as_f64())
        .is_some_and(|w| w <= 860.0);
    if !narrow {
        return;
    }
    if let Some(results) = window
        .document()
        .and_then(|d| d.query_selector(".runner-results").ok().flatten())
    {
        results.scroll_into_view_with_bool(true);
    }
}

/// Suggest a free connector or EVSE when a form opens. Transaction limits
/// apply to a running transaction, so prefer that EVSE for this step.
#[component]
pub fn StepRunner(
    proto: Proto,
    #[prop(into)] unit: Signal<Option<u32>>,
    #[prop(into)] running: Signal<Option<u32>>,
) -> impl IntoView {
    let selected = RwSignal::new(
        table::find(proto, FIRST_STEP)
            .or_else(|| table::table(proto).first())
            .map(|step| step.name),
    );
    let search = RwSignal::new(String::new());
    let matches = Memo::new(move |_| matching(proto, &search.get()));
    let list_ref = NodeRef::<leptos::html::Div>::new();
    let units_known = Memo::new(move |_| unit.get().is_some());
    // A search that hides the open step opens the first one it shows.
    Effect::new(move |_| {
        let first = matches.with(|list| {
            let open = selected.get_untracked();
            if list.iter().any(|s| Some(s.name) == open) {
                None
            } else {
                list.first().map(|s| s.name)
            }
        });
        if let Some(name) = first {
            selected.set(Some(name));
            reveal(list_ref, name);
        }
    });
    let step_to = move |down: bool| {
        let next = matches.with(|list| neighbour(list, selected.get_untracked(), down));
        if let Some(name) = next {
            selected.set(Some(name));
            reveal(list_ref, name);
        }
    };
    // Arrow keys move through the list, Enter goes on to the form.
    let on_key = move |e: leptos::ev::KeyboardEvent| match e.key().as_str() {
        "ArrowDown" => {
            e.prevent_default();
            step_to(true);
        }
        "ArrowUp" => {
            e.prevent_default();
            step_to(false);
        }
        "Enter" if selected.get_untracked().is_some() => {
            e.prevent_default();
            focus_form();
        }
        _ => {}
    };
    view! {
        <section class="runner" aria-label="Step runner">
            <header class="section-head">
                <h3>"Run a step"</h3>
                <span class="muted runner-note">{format!("Any scenario step of OCPP {}, one at a time", proto.label())}</span>
            </header>
            <div class="runner-body">
                <aside class="step-list">
                    // Narrow screens pick the step from one select instead of a scrolling list.
                    <select
                        class="input step-select"
                        aria-label="Step"
                        on:change=move |e| {
                            let name = event_target_value(&e);
                            if let Some(step) = table::find(proto, &name) {
                                selected.set(Some(step.name));
                            }
                        }
                    >
                        {table::groups(proto)
                            .into_iter()
                            .map(|group| view! {
                                <optgroup label=group>
                                    {table::table(proto)
                                        .iter()
                                        .filter(|s| s.group == group)
                                        .map(|step| view! {
                                            <option value=step.name selected=move || selected.get() == Some(step.name)>{step.title}</option>
                                        })
                                        .collect_view()}
                                </optgroup>
                            })
                            .collect_view()}
                    </select>
                    <input
                        class="input step-search"
                        type="search"
                        placeholder="Search steps"
                        aria-label="Search steps"
                        title="Up and down pick a step, Enter goes to its form"
                        role="combobox"
                        aria-expanded="true"
                        aria-controls="step-options"
                        aria-autocomplete="list"
                        aria-activedescendant=move || selected.get().map(option_id)
                        autocomplete="off"
                        prop:value=move || search.get()
                        on:input=move |e| search.set(event_target_value(&e))
                        on:keydown=on_key
                    />
                    <div
                        class="step-scroll"
                        id="step-options"
                        role="listbox"
                        aria-label="Steps"
                        node_ref=list_ref
                        on:keydown=on_key
                    >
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
                                    <div role="group" aria-label=group>
                                        <div class="step-group" aria-hidden="true">{group}</div>
                                        {items
                                            .into_iter()
                                            .map(|step| view! {
                                                <div
                                                    class="step-item"
                                                    role="option"
                                                    id=option_id(step.name)
                                                    tabindex="-1"
                                                    title=sentence_case(step.summary)
                                                    class:selected=move || selected.get() == Some(step.name)
                                                    aria-selected=move || (selected.get() == Some(step.name)).to_string()
                                                    on:click=move |_| selected.set(Some(step.name))
                                                >
                                                    <span class="step-title">{step.title}</span>
                                                </div>
                                            })
                                            .collect_view()}
                                    </div>
                                })
                                .collect_view()
                        }}
                    </div>
                </aside>
                <div class="step-panel">
                    // The form is built again once the units are known (the state loads after
                    // the page), not on every later change of the units, which would reset it.
                    {move || {
                        let _ = units_known.get();
                        match selected.get().and_then(|name| table::find(proto, name)) {
                            Some(step) => {
                                let suggested = if step.name == "set_transaction_limit" {
                                    running.get_untracked().or_else(|| unit.get_untracked())
                                } else {
                                    unit.get_untracked()
                                };
                                view! { <StepForm step=*step proto=proto unit=suggested/> }.into_any()
                            }
                            None => view! { <Empty>"Pick a step to build a request."</Empty> }.into_any(),
                        }
                    }}
                </div>
                <div class="runner-results">
                    <Results/>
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
fn StepForm(step: Step, proto: Proto, unit: Option<u32>) -> impl IntoView {
    let store = use_store();
    let runner = use_runner();
    let mode = RwSignal::new(Mode::Form);
    let fields: Vec<FieldState> = step
        .fields
        .iter()
        .zip(with_unit(&step, proto, initial_values(&step), unit))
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
            if runner.running.with_untracked(Option::is_some) {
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
                    let label = run_label(step.title, &json, proto);
                    runner.run(store, label, vec![json]);
                    reveal_results();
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
            <header class="step-head">
                <h3>{step.title}</h3>
                <code class="step-code" title="The action name in scenario files">{step.name}</code>
            </header>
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
                    disabled=move || runner.running.with(Option::is_some)
                >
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
        Kind::Integer { .. } | Kind::Decimal { .. } | Kind::Seconds { .. } | Kind::Text => view! {
            <input
                class="input"
                type="text"
                autocomplete="off"
                spellcheck="false"
                inputmode=match field.kind {
                    Kind::Integer { .. } | Kind::Seconds { .. } => "numeric",
                    Kind::Decimal { .. } => "decimal",
                    _ => "text",
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[Step]) -> Vec<&'static str> {
        list.iter().map(|s| s.name).collect()
    }

    #[test]
    fn the_picker_lists_matches_by_group() {
        let all = matching(Proto::V16, "");
        assert_eq!(all.len(), table::table(Proto::V16).len());
        assert_eq!(all.first().map(|s| s.name), Some("connect"));
        let hits = names(&matching(Proto::V16, " Fault "));
        assert!(hits.contains(&"fault") && hits.contains(&"clear_fault"));
        assert_eq!(matching(Proto::V16, "no such step"), []);
    }

    #[test]
    fn arrows_stop_at_the_ends_of_the_list() {
        let list = matching(Proto::V16, "connect");
        let names = names(&list);
        let first = names[0];
        let end = names[names.len() - 1];
        assert_eq!(neighbour(&list, None, true), Some(first));
        assert_eq!(neighbour(&list, None, false), Some(end));
        assert_eq!(neighbour(&list, Some(first), false), Some(first));
        assert_eq!(neighbour(&list, Some(end), true), Some(end));
        assert_eq!(
            neighbour(&list, Some(first), true),
            names.get(1).copied().or(Some(first))
        );
        assert_eq!(neighbour(&[], Some("plug"), true), None);
    }
}
