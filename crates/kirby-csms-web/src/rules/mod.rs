//! The Rules and faults tab: fixed answers to the station's CALLs and injected faults, through
//! the `/v1/rules`, `/v1/stations/{id}/rules` and `/v1/faults` endpoints.

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::api::{Fault, FaultList, Frame, NewFault};
use crate::commands::{json_object, submit_on_ctrl_enter};
use crate::route::encode_segment as encode;
use crate::store::use_store;
use crate::ui::{ConfirmButton, Empty, ErrorLine, Glyph, Icon, Section};
use crate::util::clean;

const PROTOCOLS: [&str; 3] = ["ocpp1.6", "ocpp2.0.1", "ocpp2.1"];
const FAULT_KINDS: [&str; 5] = [
    "call_error",
    "silence",
    "close",
    "invalid_payload",
    "result",
];

fn needs_payload(kind: &str) -> bool {
    matches!(kind, "invalid_payload" | "result")
}

fn may_consume_fault(frame: &Frame, faults: &[Fault]) -> bool {
    frame.direction == "in"
        && frame.kind == "call"
        && faults.iter().any(|fault| {
            frame.action.as_deref() == Some(&fault.action)
                && fault.station.as_ref().is_none_or(|id| id == &frame.station)
        })
}

/// Validate the same fields as POST /v1/faults. Faults can target unknown actions.
fn fault_body(
    action: &str,
    kind: &str,
    times: &str,
    station: Option<&str>,
    protocol: &str,
    payload: &str,
) -> Result<String, String> {
    let action = action.trim();
    for (field, value) in [("Action", Some(action)), ("Station", station)] {
        if let Some(text) = value
            && (!(1..=128).contains(&text.len()) || text.chars().any(crate::util::is_unsafe_char))
        {
            return Err(format!(
                "{field} must be 1 to 128 bytes without control characters."
            ));
        }
    }
    if !FAULT_KINDS.contains(&kind) {
        return Err("Choose a fault kind.".to_owned());
    }
    if !protocol.is_empty() && !PROTOCOLS.contains(&protocol) {
        return Err("Choose a protocol or Any.".to_owned());
    }
    let times = times
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|t| (1..=1_000_000).contains(t))
        .ok_or("Times must be a whole number from 1 to 1000000.")?;
    let payload = if needs_payload(kind) {
        // The API deserializes a JSON null as an absent payload.
        let value: Value =
            serde_json::from_str(payload).map_err(|e| format!("Invalid JSON. {e}"))?;
        if value.is_null() {
            return Err("Enter a JSON payload other than null.".to_owned());
        }
        if kind == "result" && !value.is_object() {
            return Err(
                "A regular answer needs a JSON object. Choose invalid_payload to send another shape."
                    .to_owned(),
            );
        }
        Some(value)
    } else {
        None
    };
    let fault = NewFault {
        action: action.to_owned(),
        kind: kind.to_owned(),
        times,
        payload,
        station: station.map(str::to_owned),
        protocol: (!protocol.is_empty()).then(|| protocol.to_owned()),
    };
    let body = serde_json::to_string(&fault).map_err(|e| e.to_string())?;
    if body.len() > 1024 * 1024 {
        return Err("The request exceeds 1 MiB.".to_owned());
    }
    Ok(body)
}

#[component]
pub fn RulesTab(id: String) -> impl IntoView {
    view! {
        <div class="rules">
            <p class="muted intro">
                "Rules give a fixed answer to a CALL. Faults override the next matching CALLs. A station rule takes precedence over a global rule."
            </p>
            <RuleSection station=Some(id.clone())/>
            <RuleSection station=None/>
            <FaultSection station=id/>
        </div>
    }
}

/// The button that opens the form of a section; hidden while the form is open (the form has its
/// own `Cancel`).
#[component]
fn AddToggle(open: RwSignal<bool>, label: &'static str) -> impl IntoView {
    view! {
        <button
            class="button small"
            type="button"
            aria-expanded=move || open.get().to_string()
            hidden=move || open.get()
            on:click=move |_| open.set(true)
        >
            <Icon glyph=Glyph::Plus/>
            {label}
        </button>
    }
}

fn protocol_select(value: RwSignal<String>, any_label: &'static str) -> impl IntoView {
    view! {
        <select class="input" prop:value=move || value.get()
            on:change=move |e| value.set(event_target_value(&e))>
            <option value="" selected=move || value.get().is_empty()>{any_label}</option>
            {PROTOCOLS.into_iter().map(|p| view! {
                <option value=p selected=move || value.get() == p>{p}</option>
            }).collect_view()}
        </select>
    }
}

fn rule_path(station: Option<&str>, action: &str, protocol: &str) -> String {
    let base = match station {
        Some(id) => format!("/v1/stations/{}/rules/{}", encode(id), encode(action)),
        None => format!("/v1/rules/{}", encode(action)),
    };
    if protocol.is_empty() {
        base
    } else {
        format!("{base}?protocol={}", encode(protocol))
    }
}

/// Station rules (`station` set) or global rules (`None`).
#[component]
fn RuleSection(station: Option<String>) -> impl IntoView {
    let store = use_store();
    let scope = station.clone();
    let list_path = {
        let scope = scope.clone();
        move || match &scope {
            Some(id) => format!("/v1/stations/{}/rules", encode(id)),
            None => "/v1/rules".to_owned(),
        }
    };
    let rules = crate::store::use_fetch::<Value>(list_path);
    let action = RwSignal::new(String::new());
    let protocol = RwSignal::new(String::new());
    let payload = RwSignal::new("{}".to_owned());
    let error = RwSignal::new(None::<String>);
    let open = RwSignal::new(false);

    let mutate = Callback::new(
        move |(method, path, body): (&'static str, String, Option<String>)| {
            spawn_local(async move {
                match store.send(method, &path, body.as_deref()).await {
                    Ok(_) => {
                        error.try_set(None);
                        rules.reload();
                        // A rule that was set closes the form and empties it.
                        if method == "PUT" {
                            open.try_set(false);
                            action.try_set(String::new());
                            payload.try_set("{}".to_owned());
                        }
                    }
                    Err(e) => {
                        error.try_set(Some(e.to_string()));
                    }
                }
            });
        },
    );
    let set = Callback::new({
        let scope = scope.clone();
        move |()| {
            let name = action.get_untracked();
            let name = name.trim();
            if name.is_empty() {
                error.set(Some("Enter an action.".to_owned()));
                return;
            }
            match json_object(&payload.get_untracked()) {
                Ok(body) => mutate.run((
                    "PUT",
                    rule_path(scope.as_deref(), name, &protocol.get_untracked()),
                    Some(body.to_string()),
                )),
                Err(e) => error.set(Some(e)),
            }
        }
    });
    let rows = Memo::new(move |_| rules.data.with(|r| r.as_ref().map_or_default(rule_rows)));
    let title = if station.is_some() {
        "Rules of this station"
    } else {
        "Global rules"
    };
    let global = station.is_none();
    let action_ref = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if open.get() {
            request_animation_frame(move || {
                if let Some(input) = action_ref.get() {
                    let _ = input.focus();
                }
            });
        }
    });
    view! {
        <Section title=title actions=move || view! { <AddToggle open=open label="Add rule"/> }>
            <ErrorLine text=rules.error/>
            <Show when=move || rows.with(Vec::is_empty)>
                <Empty>"No rules."</Empty>
            </Show>
            <ul class="rows">
                <For each=move || rows.get() key=Clone::clone children=move |row| {
                    let clear_path = row.clear_path(scope.as_deref());
                    view! {
                        <li class="row">
                            <span class="mono">{clean(&row.action)}</span>
                            <span class="badge">{if row.protocol.is_empty() { "Any protocol".to_owned() } else { row.protocol.clone() }}</span>
                            <code class="row-body">{row.payload}</code>
                            <button class="button" on:click=move |_| mutate.run(("DELETE", clear_path.clone(), None))>"Clear"</button>
                        </li>
                    }
                }/>
            </ul>
            <Show when=move || open.get()>
                <form class="inline-form" on:submit=move |e| { e.prevent_default(); set.run(()); }>
                    <label class="field"><span class="field-label">"Action"</span>
                        <input class="input" type="text" placeholder="e.g. Heartbeat" autocomplete="off" node_ref=action_ref
                            prop:value=move || action.get() on:input=move |e| action.set(event_target_value(&e))/>
                    </label>
                    <label class="field"><span class="field-label">"Protocol"</span>{protocol_select(protocol, "Any")}</label>
                    <label class="field wide"><span class="field-label">"Answer payload (JSON object)"</span>
                        <textarea class="input mono" rows="3" spellcheck="false"
                            prop:value=move || payload.get() on:input=move |e| payload.set(event_target_value(&e))
                            on:keydown=move |e| submit_on_ctrl_enter(&e, || set.run(()))></textarea>
                    </label>
                    <div class="form-actions">
                        <button class="button primary" type="submit">"Set rule"</button>
                        <button class="button" type="button" on:click=move |_| { open.set(false); error.set(None); }>"Cancel"</button>
                    </div>
                </form>
            </Show>
            <ErrorLine text=error/>
            {global.then(|| view! { <p class="hint">"A global rule applies to every station that has no rule of its own for the action."</p> })}
        </Section>
    }
}

/// One rule row of either list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RuleRow {
    action: String,
    /// Empty when the rule applies to every protocol.
    protocol: String,
    payload: Option<String>,
}

impl RuleRow {
    fn clear_path(&self, station: Option<&str>) -> String {
        // A station has only one rule per action. Its DELETE accepts no query.
        let protocol = if station.is_some() {
            ""
        } else {
            &self.protocol
        };
        rule_path(station, &self.action, protocol)
    }
}

#[component]
fn FaultSection(station: String) -> impl IntoView {
    let store = use_store();
    let faults = crate::store::use_fetch::<FaultList>(|| "/v1/faults".to_owned());
    let action = RwSignal::new(String::new());
    let kind = RwSignal::new("call_error".to_owned());
    let times = RwSignal::new("1".to_owned());
    let this_station = RwSignal::new(true);
    let sending = RwSignal::new(false);
    let protocol = RwSignal::new(String::new());
    let payload = RwSignal::new("{}".to_owned());
    let error = RwSignal::new(None::<String>);
    let open = RwSignal::new(false);
    let action_ref = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if open.get() {
            request_animation_frame(move || {
                if let Some(input) = action_ref.get() {
                    let _ = input.focus();
                }
            });
        }
    });
    let mutate = Callback::new(
        move |(method, path, body): (&'static str, String, Option<String>)| {
            spawn_local(async move {
                let result = store.send(method, &path, body.as_deref()).await;
                if method == "POST" {
                    sending.try_set(false);
                }
                match result {
                    Ok(_) => {
                        error.try_set(None);
                        faults.reload();
                        // A fault that was injected closes the form and empties it.
                        if method == "POST" {
                            open.try_set(false);
                            action.try_set(String::new());
                            payload.try_set("{}".to_owned());
                        }
                    }
                    Err(e) => {
                        error.try_set(Some(e.to_string()));
                    }
                }
            });
        },
    );
    let scope_station = station.clone();
    let inject = Callback::new(move |()| {
        if sending.get_untracked() {
            return;
        }
        match fault_body(
            &action.get_untracked(),
            &kind.get_untracked(),
            &times.get_untracked(),
            this_station
                .get_untracked()
                .then_some(scope_station.as_str()),
            &protocol.get_untracked(),
            &payload.get_untracked(),
        ) {
            Ok(text) => {
                error.set(None);
                sending.set(true);
                mutate.run(("POST", "/v1/faults".to_owned(), Some(text)));
            }
            Err(e) => error.set(Some(e)),
        }
    });
    let rows = Memo::new(move |_| {
        faults
            .data
            .with(|f| f.as_ref().map_or_default(|f| f.faults.clone()))
    });
    // A matched CALL can consume a fault without emitting a state event. Check
    // every frame in the latest batch, including CALLs from other stations.
    Effect::new(move |next: Option<u64>| {
        store.frames.with(|frames| {
            if let Some(next) = next
                && rows.with_untracked(|faults| {
                    !faults.is_empty()
                        && frames
                            .iter()
                            .rev()
                            .take_while(|entry| entry.seq >= next)
                            .any(|entry| may_consume_fault(&entry.frame, faults))
                })
            {
                store.bump_soon();
            }
            frames.back().map_or(0, |entry| entry.seq + 1)
        })
    });
    let mine = station.clone();
    view! {
        <Section title="Faults" actions=move || view! { <AddToggle open=open label="Add fault"/> }>
            <ErrorLine text=faults.error/>
            <Show when=move || rows.with(Vec::is_empty)>
                <Empty>"No fault is waiting."</Empty>
            </Show>
            <ul class="rows">
                <For each=move || rows.get() key=|f| (f.id.clone(), f.remaining) children=move |fault| {
                    let remove = format!("/v1/faults/{}", encode(&fault.id));
                    let here = fault.station.as_deref() == Some(mine.as_str());
                    view! {
                        <li class="row">
                            <span class="mono">{clean(&fault.action)}</span>
                            <span class="badge">{fault.kind.clone()}</span>
                            <span class="badge">{match &fault.station {
                                Some(_) if here => "this station".to_owned(),
                                Some(other) => format!("station {}", clean(other)),
                                None => "all stations".to_owned(),
                            }}</span>
                            {fault.protocol.map(|p| view! { <span class="badge">{clean(&p)}</span> })}
                            <span class="row-body muted">{format!("{} left", fault.remaining)}</span>
                            <button class="button" on:click=move |_| mutate.run(("DELETE", remove.clone(), None))>"Remove"</button>
                        </li>
                    }
                }/>
            </ul>
            <Show when=move || open.get()>
            <form class="inline-form" on:submit=move |e| { e.prevent_default(); inject.run(()); }>
                <label class="field"><span class="field-label">"Action"</span>
                    <input class="input" type="text" placeholder="e.g. Heartbeat" autocomplete="off" node_ref=action_ref
                        prop:value=move || action.get() on:input=move |e| action.set(event_target_value(&e))/>
                </label>
                <label class="field"><span class="field-label">"Kind"</span>
                    <select class="input" prop:value=move || kind.get() on:change=move |e| { kind.set(event_target_value(&e)); error.set(None); }>
                        {FAULT_KINDS.into_iter().map(|k| view! { <option value=k selected=move || kind.get() == k>{k}</option> }).collect_view()}
                    </select>
                </label>
                <label class="field"><span class="field-label">"Times"</span>
                    <input class="input" type="text" inputmode="numeric" autocomplete="off"
                        prop:value=move || times.get() on:input=move |e| times.set(event_target_value(&e))/>
                </label>
                <label class="field"><span class="field-label">"Scope"</span>
                    <select class="input" prop:value=move || if this_station.get() { "this" } else { "all" }
                        on:change=move |e| this_station.set(event_target_value(&e) == "this")>
                        <option value="this" selected=move || this_station.get()>"this station"</option>
                        <option value="all" selected=move || !this_station.get()>"all stations"</option>
                    </select>
                </label>
                <label class="field"><span class="field-label">"Protocol"</span>{protocol_select(protocol, "Any")}</label>
                <Show when=move || needs_payload(&kind.get())>
                    <label class="field wide"><span class="field-label">"CALLRESULT payload (JSON)"</span>
                        <textarea class="input mono" rows="3" spellcheck="false"
                            prop:value=move || payload.get() on:input=move |e| payload.set(event_target_value(&e))
                            on:keydown=move |e| submit_on_ctrl_enter(&e, || inject.run(()))></textarea>
                        <span class="hint">{move || if kind.get() == "result" {
                            "Enter a JSON object for a regular answer. The form does not check the response schema."
                        } else {
                            "Enter any JSON value except null to test an invalid reply."
                        }}</span>
                    </label>
                </Show>
                <div class="form-actions">
                    <button class="button primary" type="submit" disabled=move || sending.get()>"Inject fault"</button>
                    <button class="button" type="button" disabled=move || sending.get()
                        on:click=move |_| { open.set(false); error.set(None); }>"Cancel"</button>
                </div>
            </form>
            </Show>
            <Show when=move || !rows.with(Vec::is_empty)>
                <div class="form-actions">
                    <ConfirmButton
                        label="Clear all faults"
                        confirm_label="Confirm clear"
                        class="danger"
                        on_confirm=Callback::new(move |()| mutate.run(("DELETE", "/v1/faults".to_owned(), None)))
                    />
                </div>
            </Show>
            <ErrorLine text=error/>
        </Section>
    }
}

/// The rows of either list answer: `{"rules":["Heartbeat"],"protocol_rules":[{action,
/// protocol}]}` for the global list, `{"station":..,"rules":[{action,protocol,payload}]}` for
/// one station.
fn rule_rows(list: &Value) -> Vec<RuleRow> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let mut rows = Vec::new();
    for rule in list["rules"].as_array().into_iter().flatten() {
        rows.push(match rule {
            Value::String(action) => RuleRow {
                action: action.clone(),
                protocol: String::new(),
                payload: None,
            },
            other => RuleRow {
                action: text(&other["action"]),
                protocol: text(&other["protocol"]),
                payload: Some(clean(&other["payload"].to_string())),
            },
        });
    }
    for rule in list["protocol_rules"].as_array().into_iter().flatten() {
        rows.push(RuleRow {
            action: text(&rule["action"]),
            protocol: text(&rule["protocol"]),
            payload: None,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_global_rule_needs_its_protocol_to_clear_it() {
        let rule = RuleRow {
            action: "Authorize".into(),
            protocol: "ocpp2.1".into(),
            payload: None,
        };
        assert_eq!(
            rule_path(Some("CP/1"), &rule.action, &rule.protocol),
            "/v1/stations/CP%2F1/rules/Authorize?protocol=ocpp2.1"
        );
        assert_eq!(
            rule.clear_path(Some("CP/1")),
            "/v1/stations/CP%2F1/rules/Authorize"
        );
        assert_eq!(
            rule.clear_path(None),
            "/v1/rules/Authorize?protocol=ocpp2.1"
        );
    }

    #[test]
    fn a_matching_call_can_consume_a_result_even_without_a_state_event() {
        let mut frame = Frame {
            station: "CP-1".into(),
            direction: "in".into(),
            kind: "call".into(),
            action: Some("Heartbeat".into()),
            ..Default::default()
        };
        let mut faults = [Fault {
            action: "Heartbeat".into(),
            kind: "result".into(),
            station: Some("CP-1".into()),
            remaining: 1,
            ..Default::default()
        }];
        assert!(may_consume_fault(&frame, &faults));
        frame.station = "CP-2".into();
        assert!(!may_consume_fault(&frame, &faults));
        faults[0].station = None;
        assert!(may_consume_fault(&frame, &faults));
        frame.direction = "out".into();
        assert!(!may_consume_fault(&frame, &faults));
        frame.direction = "in".into();
        frame.kind = "call_result".into();
        assert!(!may_consume_fault(&frame, &faults));
        frame.kind = "call".into();
        frame.action = Some("Authorize".into());
        assert!(!may_consume_fault(&frame, &faults));
    }

    #[test]
    fn replacing_an_answer_updates_the_station_rule_row() {
        let list = |status| {
            rule_rows(&json!({"rules": [{
                "action": "Authorize", "protocol": "ocpp1.6",
                "payload": {"idTagInfo": {"status": status}}
            }]}))
        };
        assert_ne!(list("Accepted"), list("Blocked"));
        assert_eq!(
            list("Blocked").first().unwrap().payload.as_deref(),
            Some(r#"{"idTagInfo":{"status":"Blocked"}}"#)
        );
    }

    #[test]
    fn result_fault_keeps_the_payload_and_scope() {
        let body = fault_body(
            "BootNotification",
            "result",
            "1",
            Some("CP-1"),
            "ocpp2.1",
            r#"{"status":"Pending","interval":5,"currentTime":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({
                "action": "BootNotification", "kind": "result", "times": 1,
                "station": "CP-1", "protocol": "ocpp2.1",
                "payload": {"status": "Pending", "interval": 5, "currentTime":"2026-01-01T00:00:00Z"}
            })
        );
        let body = fault_body("Other", "silence", "1000000", None, "", "stale").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"action": "Other", "kind": "silence", "times": 1_000_000})
        );
    }

    #[test]
    fn fault_form_checks_action_scope_count_and_payload() {
        for kind in ["result", "invalid_payload"] {
            for bad in ["", "null", "no", "{"] {
                assert!(fault_body("BootNotification", kind, "1", None, "", bad).is_err());
            }
        }
        for value in ["[]", "false", "42"] {
            assert!(fault_body("A", "result", "1", None, "", value).is_err());
            assert!(fault_body("A", "invalid_payload", "1", None, "", value).is_ok());
        }
        for bad in ["0", "-1", "1.5", "1000001"] {
            assert!(fault_body("Heartbeat", "result", bad, None, "", "{}").is_err());
        }
        for bad in ["", "H\u{200b}B", "H\u{202e}B", &"é".repeat(65)] {
            assert!(fault_body(bad, "result", "1", None, "", "{}").is_err());
            assert!(fault_body("A", "result", "1", Some(bad), "", "{}").is_err());
        }
        assert!(fault_body("A", "result", "1", None, "unknown", "{}").is_err());
        assert!(fault_body("A", "unknown", "1", None, "", "{}").is_err());
        let huge = json!({"data": "a".repeat(1024 * 1024)}).to_string();
        assert!(fault_body("A", "result", "1", None, "", &huge).is_err());
    }
}
