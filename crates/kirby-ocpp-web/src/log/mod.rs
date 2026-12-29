//! The Log tab: the frames and log lines of one station, live, with filters, pause, follow and a
//! frame detail that shows a CALL beside its answer.

pub mod model;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::store::use_store;
use crate::ui::{CopyButton, Empty, ErrorLine, Glyph, Icon, PreciseTime, count_noun, short_id};
use crate::util::{clean, clean_text, precise, pretty};
use model::{DirFilter, Entry, Filter, Kind, KindFilter, related};

/// Rows drawn at most; older ones stay in memory and in the filter's reach.
const ROW_CAP: usize = 500;

/// One row as the list draws it.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    entry: Entry,
    action: Option<String>,
}

/// The rows a filter lets through, oldest first, each with the action it belongs to.
fn visible(entries: &[&Entry], filter: &Filter, floor: u64, freeze: Option<u64>) -> Vec<Row> {
    entries
        .iter()
        .zip(related(entries))
        .filter(|(e, _)| e.key >= floor && freeze.is_none_or(|next| e.key < next))
        .filter_map(|(e, link)| {
            let action = link.action;
            filter.lets(e, action).then(|| Row {
                entry: (*e).clone(),
                action: action.map(str::to_owned),
            })
        })
        .collect()
}

#[component]
pub fn LogTab(id: String) -> impl IntoView {
    let store = use_store();
    let error = RwSignal::new(None::<String>);
    // Earlier rows come from the server's ring (again after events were lost); live ones are
    // already in the page.
    {
        let id = id.clone();
        Effect::new(move |_| {
            store.resync.track();
            store.need_token.track();
            let id = id.clone();
            spawn_local(async move {
                match store.load_history(&id).await {
                    Ok(()) => {
                        error.try_set(None);
                    }
                    Err(e) => {
                        error.try_set(Some(format!("The log could not be read. {e}")));
                    }
                }
            });
        });
    }

    let text = RwSignal::new(String::new());
    let kind = RwSignal::new(KindFilter::All);
    let dir = RwSignal::new(DirFilter::All);
    let paused = RwSignal::new(None::<u64>);
    let cleared = RwSignal::new(0_u64);
    let follow = RwSignal::new(true);
    let selected = RwSignal::new(None::<u64>);
    let list_ref = NodeRef::<html::Div>::new();

    let station_id = id.clone();
    let matching = Memo::new(move |_| {
        let filter = Filter {
            text: text.get(),
            kind: kind.get(),
            dir: dir.get(),
        };
        let floor = cleared.get();
        let freeze = paused.get();
        store.logs.with(|logs| {
            logs.get(&station_id).map_or_else(Vec::new, |ring| {
                let all: Vec<&Entry> = ring.iter().collect();
                visible(&all, &filter, floor, freeze)
            })
        })
    });
    let rows = Memo::new(move |_| {
        matching.with(|all| {
            let skip = all.len().saturating_sub(ROW_CAP);
            all[skip..].to_vec()
        })
    });
    let station_for_detail = id.clone();
    let detail = Memo::new(move |_| {
        let key = selected.get()?;
        store.logs.with(|logs| {
            let ring = logs.get(&station_for_detail)?;
            let all: Vec<&Entry> = ring.iter().collect();
            let index = all.iter().position(|e| e.key == key)?;
            let link = *related(&all).get(index)?;
            let other = link
                .partner
                .and_then(|i| all.get(i))
                .map(|row| (*row).clone());
            let mut selected = all.get(index).copied()?.clone();
            selected.action = link.action.map(str::to_owned);
            Some((selected, other))
        })
    });

    // Follow: keep the newest row in view after the list changed.
    Effect::new(move |_| {
        rows.track();
        if follow.get_untracked() {
            request_animation_frame(move || {
                if let Some(list) = list_ref.get() {
                    list.set_scroll_top(list.scroll_height());
                }
            });
        }
    });
    window_event_listener(ev::keydown, move |event| {
        if event.key() == "Escape" && selected.get_untracked().is_some() {
            selected.set(None);
        }
    });

    let toggle_pause = move |_| {
        if paused.get_untracked().is_some() {
            paused.set(None);
        } else {
            paused.set(Some(store.next_log_key()));
        }
    };
    let clear = move |_| {
        cleared.set(store.next_log_key());
        selected.set(None);
    };

    view! {
        <div class="log">
            <div class="toolbar">
                <label class="field-inline grow">
                    <span>"Filter"</span>
                    <input
                        class="input"
                        type="search"
                        placeholder="Action, message id or text, e.g. MeterValues"
                        autocomplete="off"
                        prop:value=move || text.get()
                        on:input=move |e| text.set(event_target_value(&e))
                    />
                </label>
                <label class="field-inline">
                    <span>"Kind"</span>
                    <select
                        class="input"
                        prop:value=move || kind.get().value()
                        on:change=move |e| kind.set(KindFilter::from_value(&event_target_value(&e)))
                    >
                        {KindFilter::ALL
                            .into_iter()
                            .map(|k| view! { <option value=k.value() selected=move || kind.get() == k>{k.label()}</option> })
                            .collect_view()}
                    </select>
                </label>
                <label class="field-inline">
                    <span>"Direction"</span>
                    <select
                        class="input"
                        prop:value=move || dir.get().value()
                        on:change=move |e| dir.set(DirFilter::from_value(&event_target_value(&e)))
                    >
                        {DirFilter::ALL
                            .into_iter()
                            .map(|d| view! { <option value=d.value() selected=move || dir.get() == d>{d.label()}</option> })
                            .collect_view()}
                    </select>
                </label>
                <button
                    class="button"
                    type="button"
                    title="Stop the list where it is; frames keep arriving in the background"
                    aria-pressed=move || paused.get().is_some().to_string()
                    on:click=toggle_pause
                >
                    {move || if paused.get().is_some() { "Resume" } else { "Pause" }}
                </button>
                <label class="check" title="Keep the newest row in view">
                    <input
                        type="checkbox"
                        prop:checked=move || follow.get()
                        on:change=move |e| follow.set(event_target_checked(&e))
                    />
                    <span>"Follow"</span>
                </label>
                <button class="button" type="button" title="Hide the rows shown so far" on:click=clear>"Clear"</button>
                <span class="muted count-note" role="status">
                    {move || {
                        let total = matching.with(Vec::len);
                        let held = if paused.get().is_some() { " (paused)" } else { "" };
                        if total > ROW_CAP {
                            format!("Last {ROW_CAP} of {total}{held}")
                        } else {
                            format!("{}{held}", count_noun(total, "row", "rows"))
                        }
                    }}
                </span>
            </div>
            <ErrorLine text=error/>
            <div class="log-body" class:with-detail=move || detail.get().is_some()>
                <div class="log-list" node_ref=list_ref role="log" aria-label="Frames and log lines">
                    <Show when=move || rows.with(Vec::is_empty)>
                        <Empty>"Nothing to show. Frames and log lines of this station appear here as they happen."</Empty>
                    </Show>
                    <For
                        each=move || rows.get()
                        key=|row| (row.entry.key, row.action.clone())
                        children=move |row| {
                            let key = row.entry.key;
                            let entry = row.entry.clone();
                            let class = format!(
                                "frame frame-{}{}{}",
                                entry.kind.class(),
                                if entry.kind.is_failure() || entry.level == "error" { " frame-failure" } else { "" },
                                if entry.is_echo() { " frame-echo" } else { "" }
                            );
                            let action = row.action.clone().unwrap_or_default();
                            view! {
                                <button
                                    class=class
                                    type="button"
                                    class:selected=move || selected.get() == Some(key)
                                    on:click=move |_| selected.set(Some(key))
                                >
                                    <span class="frame-time"><PreciseTime ts=entry.ts.clone()/></span>
                                    {match entry.dir {
                                        Some(d) => view! {
                                            <span class=format!("dir dir-{}", d.class()) title=d.title()>{d.word()}</span>
                                        }.into_any(),
                                        None => view! { <span class="dir dir-none"></span> }.into_any(),
                                    }}
                                    <span class=format!("kind kind-{}", entry.kind.class())>{entry.kind.label()}</span>
                                    <span class="frame-action">{clean(&action)}</span>
                                    <span class="frame-summary">{clean(&entry.summary())}</span>
                                </button>
                            }
                        }
                    />
                </div>
                <Show when=move || detail.get().is_some()>
                    <FrameDetail detail=detail selected=selected/>
                </Show>
            </div>
        </div>
    }
}

/// A payload block: horizontal scroll instead of wrapping, and a copy button.
#[component]
fn Payload(#[prop(into)] title: String, entry: Entry) -> impl IntoView {
    let body = entry.body();
    let text = match &body {
        Value::String(text) => text.clone(),
        other => pretty(other),
    };
    view! {
        <div class="payload">
            <header class="section-head">
                <h4>{title}</h4>
                <CopyButton text=text.clone() label="Copy" title="Copy the payload"/>
            </header>
            <pre class="json scroll">{clean_text(&text)}</pre>
        </div>
    }
}

#[component]
fn FrameDetail(
    detail: Memo<Option<(Entry, Option<Entry>)>>,
    selected: RwSignal<Option<u64>>,
) -> impl IntoView {
    view! {
        <aside class="log-detail" aria-label="Frame detail">
            {move || detail.get().map(|(entry, other)| {
                let title = match entry.action.clone().or_else(|| other.as_ref().and_then(|o| o.action.clone())) {
                    Some(action) => clean(&action),
                    None => entry.kind.label().to_owned(),
                };
                let payload_title = if entry.kind.is_failure() {
                    "Error"
                } else if entry.kind.is_frame() {
                    "Payload"
                } else {
                    "Text"
                };
                let (partner_title, missing) = match entry.kind {
                    Kind::Call => ("Answer", "No answer in this view. The reply may still be pending."),
                    Kind::ResultError => ("Rejected result", "Rejected result not loaded. Look in the file saved with --record for the last earlier result with this message ID in the opposite direction."),
                    Kind::Result | Kind::Error => ("Request", "Request not loaded. Look in the file saved with --record for the last earlier CALL with this message ID in the opposite direction."),
                    _ => ("", ""),
                };
                let has_id = entry.msg_id.is_some();
                let chip_class = |kind: Kind| match kind {
                    Kind::Error | Kind::ResultError => "chip chip-bad",
                    Kind::Result => "chip chip-ok",
                    Kind::Log | Kind::Note | Kind::Other => "chip",
                    _ => "chip chip-info",
                };
                let raw_frame = entry.kind.is_frame().then(|| pretty(&entry.frame));
                view! {
                    <header class="detail-head">
                        <h3 class="detail-title">{title}</h3>
                        // A log line or a note is titled by its kind already.
                        {entry.kind.is_frame().then(|| view! {
                            <span class=chip_class(entry.kind)>{entry.kind.label()}</span>
                        })}
                        {entry.dir.map(|d| view! {
                            <span class=format!("dir dir-{}", d.class()) title=d.title()>{d.word()}</span>
                        })}
                        <span class="spacer"></span>
                        <button class="button small" type="button" on:click=move |_| selected.set(None)>
                            <Icon glyph=Glyph::Close/>
                            "Close"
                        </button>
                    </header>
                    <dl class="facts detail-facts">
                        <dt>"Time"</dt><dd>{if entry.ts.is_empty() { "-".to_owned() } else { precise(&entry.ts) }}</dd>
                        {entry.dir.map(|d| view! { <dt>"Direction"</dt><dd>{d.title()}</dd> })}
                        {entry.msg_id.clone().map(|id| {
                            let id = clean(&id);
                            view! {
                                <dt>"Message id"</dt>
                                <dd>
                                    <span class="long-id">
                                        <span class="mono" title=id.clone()>{short_id(&id)}</span>
                                        <CopyButton text=id.clone() title="Copy the message id"/>
                                    </span>
                                </dd>
                            }
                        })}
                    </dl>
                    {match entry.body() {
                        // Short text reads as text, not as a code block.
                        Value::String(text) if !entry.kind.is_frame() && !text.contains('\n') => {
                            view! { <p class="detail-text">{clean(&text)}</p> }.into_any()
                        }
                        _ => view! { <Payload title=payload_title entry=entry.clone()/> }.into_any(),
                    }}
                    {match other {
                        Some(other) => {
                            let other_for_select = other.key;
                            view! {
                                <section class="paired">
                                    <header class="section-head">
                                        <h4>{partner_title}</h4>
                                        <span class=chip_class(other.kind)>{other.kind.label()}</span>
                                        <span class="spacer"></span>
                                        <button class="button small" type="button" on:click=move |_| selected.set(Some(other_for_select))>
                                            "Show row"
                                        </button>
                                    </header>
                                    <p class="muted paired-time">{precise(&other.ts)}</p>
                                    <Payload title="Payload" entry=other/>
                                </section>
                            }
                            .into_any()
                        }
                        None if has_id && !missing.is_empty() => view! { <p class="muted">{missing}</p> }.into_any(),
                        None => ().into_any(),
                    }}
                    {raw_frame.map(|text| view! {
                        <details class="raw-frame">
                            <summary>"Frame as sent"</summary>
                            <pre class="json scroll">{clean_text(&text)}</pre>
                        </details>
                    })}
                }
            })}
        </aside>
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(key: u64, kind: Kind, dir: model::Dir, id: &str, action: Option<&str>) -> Entry {
        let frame = match kind {
            Kind::Call => json!([2, id, action.unwrap_or("X"), {}]),
            _ => json!([3, id, {}]),
        };
        let data = json!({
            "station": "CP-1", "ts": "t",
            "direction": dir.class(), "msg_id": id,
            "action": action, "frame": frame, "payload": {},
        });
        let mut entry = model::from_event("frame", &data, Some(&key.to_string())).unwrap();
        entry.key = key;
        entry
    }

    #[test]
    fn an_answer_without_an_action_takes_the_one_of_its_call() {
        let rows = [
            entry(1, Kind::Call, model::Dir::Out, "a", Some("Heartbeat")),
            entry(2, Kind::Result, model::Dir::In, "a", None),
        ];
        let refs: Vec<&Entry> = rows.iter().collect();
        let shown = visible(&refs, &Filter::default(), 0, None);
        assert_eq!(shown[1].action.as_deref(), Some("Heartbeat"));
        let by_action = Filter {
            text: "heartbeat".to_owned(),
            ..Filter::default()
        };
        assert_eq!(visible(&refs, &by_action, 0, None).len(), 2);
    }

    #[test]
    fn the_action_follows_the_original_direction_and_time_of_the_call() {
        let rows = [
            entry(1, Kind::Result, model::Dir::In, "a", None),
            entry(2, Kind::Call, model::Dir::Out, "a", Some("Heartbeat")),
            entry(3, Kind::Call, model::Dir::In, "a", Some("Reset")),
            entry(4, Kind::Result, model::Dir::In, "a", None),
            entry(5, Kind::Result, model::Dir::Out, "a", None),
            entry(6, Kind::Call, model::Dir::Out, "a", Some("Authorize")),
        ];
        let refs: Vec<_> = rows.iter().collect();
        let shown = visible(&refs, &Filter::default(), 0, None);
        assert_eq!(shown[0].action, None);
        assert_eq!(shown[3].action.as_deref(), Some("Heartbeat"));
        assert_eq!(shown[4].action.as_deref(), Some("Reset"));
        let filter = Filter {
            text: "reset".to_owned(),
            ..Filter::default()
        };
        assert_eq!(visible(&refs, &filter, 0, None).len(), 2);
    }

    #[test]
    fn pausing_an_empty_log_hides_the_first_live_entry() {
        let first = entry(0, Kind::Call, model::Dir::Out, "1", Some("Heartbeat"));
        assert!(visible(&[&first], &Filter::default(), 0, Some(0)).is_empty());
    }

    #[test]
    fn clear_and_pause_hide_rows_by_their_numbers() {
        let rows: Vec<Entry> = (1..=5)
            .map(|n| entry(n, Kind::Call, model::Dir::Out, &n.to_string(), Some("A")))
            .collect();
        let refs: Vec<&Entry> = rows.iter().collect();
        assert_eq!(visible(&refs, &Filter::default(), 3, None).len(), 3);
        assert_eq!(visible(&refs, &Filter::default(), 0, Some(3)).len(), 2);
        assert_eq!(visible(&refs, &Filter::default(), 3, Some(5)).len(), 2);
    }
}
