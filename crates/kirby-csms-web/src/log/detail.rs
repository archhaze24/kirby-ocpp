//! The frame detail of the Log tab: a header (action, kind, direction in words, time, message
//! id), the payload and the frame that goes with it (the answer of a CALL, or the CALL of an
//! answer).

use std::collections::VecDeque;

use leptos::prelude::*;
use serde_json::{Value, json};

use crate::api::Frame;
use crate::frames::{LogFrame, related};
use crate::ui::{CopyButton, Glyph, Icon, LongId, sentence_case};
use crate::util::{clean, precise};

/// Who sent a frame, in words.
pub fn direction_title(direction: &str) -> &'static str {
    if direction == "in" {
        "Sent by the station"
    } else {
        "Sent by the CSMS"
    }
}

/// The kind of a frame in words.
pub fn kind_label(kind: &str) -> String {
    match kind {
        "call" => "Call".to_owned(),
        "result" => "Result".to_owned(),
        "error" => "Call error".to_owned(),
        "send" => "Send".to_owned(),
        "result_error" => "Result error".to_owned(),
        other => sentence_case(&clean(&other.replace('_', " "))),
    }
}

/// What the payload block shows: the payload of a CALL or a result, the code, description and
/// details of an error.
pub fn body_text(frame: &Frame) -> String {
    let value = match frame.kind.as_str() {
        "error" | "result_error" => json!({
            "code": frame.code,
            "description": frame.description,
            "details": frame.details,
        }),
        _ => frame
            .payload
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
    };
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// A selected frame and the one that goes with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    pub frame: Frame,
    /// The frame with the same message id that went the other way, and its list number.
    pub paired: Option<(u64, Frame)>,
}

impl Detail {
    /// Looks up the frame `seq` of `station` and its partner; the action of an answer is taken
    /// from the CALL it answers.
    pub fn find(frames: &VecDeque<LogFrame>, station: &str, seq: u64) -> Option<Detail> {
        let rows: Vec<_> = frames
            .iter()
            .filter(|row| row.frame.station == station)
            .collect();
        let index = rows.iter().position(|row| row.seq == seq)?;
        let link = *related(rows.iter().map(|row| &row.frame)).get(index)?;
        let mut frame = rows.get(index)?.frame.clone();
        frame.action = link.action.map(str::to_owned);
        let paired = link
            .partner
            .and_then(|i| rows.get(i))
            .map(|row| (row.seq, row.frame.clone()));
        Some(Detail { frame, paired })
    }
}

/// Direction and kind as two chips.
#[component]
fn Chips(frame: Frame) -> impl IntoView {
    let incoming = frame.direction == "in";
    let kind_chip = match frame.kind.as_str() {
        "error" | "result_error" => "chip chip-bad",
        "result" => "chip chip-ok",
        _ => "chip chip-info",
    };
    view! {
        <span class=kind_chip>{kind_label(&frame.kind)}</span>
        <span
            class=if incoming { "dir dir-in" } else { "dir dir-out" }
            title=direction_title(&frame.direction)
        >{if incoming { "In" } else { "Out" }}</span>
    }
}

/// A payload block: horizontal scroll instead of wrapping, and a copy button.
#[component]
fn Payload(#[prop(into)] title: String, frame: Frame) -> impl IntoView {
    let text = body_text(&frame);
    view! {
        <div class="payload">
            <header class="section-head">
                <h4>{title}</h4>
                <CopyButton text=text.clone() label="Copy" title="Copy the payload"/>
            </header>
            <pre class="json scroll">{text}</pre>
        </div>
    }
}

#[component]
pub fn FrameDetail(detail: Memo<Option<Detail>>, selected: RwSignal<Option<u64>>) -> impl IntoView {
    view! {
        <aside class="log-detail" aria-label="Frame detail">
            {move || detail.get().map(|d| {
                let frame = d.frame;
                let title = match frame.action.as_deref() {
                    Some(action) => clean(action),
                    None => "Frame".to_owned(),
                };
                let payload_title = if frame.kind == "error" || frame.kind == "result_error" { "Error" } else { "Payload" };
                let (paired_title, missing) = match frame.kind.as_str() {
                    "call" => ("Answer", "No answer in this view. The reply may still be pending."),
                    "result_error" => ("Rejected result", "Rejected result not loaded. Run kirby-csms ctl history ID with your station ID. Look for the last result in the other direction with this message ID before the error. Stop at a new CALL with that ID."),
                    "result" | "error" => ("Request", "Request not loaded. Run kirby-csms ctl history ID with your station ID. Find the last preceding CALL with this message ID in the opposite direction."),
                    _ => ("", ""),
                };
                let has_id = frame.id.is_some();
                let paired = d.paired;
                view! {
                    <header class="detail-head">
                        <h3 class="detail-title">{title}</h3>
                        <Chips frame=frame.clone()/>
                        <span class="spacer"></span>
                        <button class="button small" type="button" on:click=move |_| selected.set(None)>
                            <Icon glyph=Glyph::Close/>
                            "Close"
                        </button>
                    </header>
                    <dl class="facts detail-facts">
                        <dt>"Time"</dt><dd>{precise(&frame.ts)}</dd>
                        <dt>"Direction"</dt><dd>{direction_title(&frame.direction)}</dd>
                        {frame.id.clone().map(|id| view! {
                            <dt>"Message id"</dt><dd><LongId id=id/></dd>
                        })}
                    </dl>
                    <Payload title=payload_title frame=frame.clone()/>
                    {match paired {
                        Some((seq, other)) => view! {
                            <section class="paired">
                                <header class="section-head">
                                    <h4>{paired_title}</h4>
                                    <Chips frame=other.clone()/>
                                    <span class="spacer"></span>
                                    <button class="button small" type="button" on:click=move |_| selected.set(Some(seq))>
                                        "Show frame"
                                    </button>
                                </header>
                                <p class="muted paired-time">{precise(&other.ts)}</p>
                                <Payload title="Payload" frame=other/>
                            </section>
                        }.into_any(),
                        None if has_id && !missing.is_empty() => view! { <p class="muted">{missing}</p> }.into_any(),
                        None => ().into_any(),
                    }}
                }
            })}
        </aside>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(direction: &str, kind: &str, id: &str, action: Option<&str>) -> Frame {
        Frame {
            ts: "2026-11-28T10:00:00.000Z".to_owned(),
            station: "CP-1".to_owned(),
            direction: direction.to_owned(),
            kind: kind.to_owned(),
            id: Some(id.to_owned()),
            action: action.map(str::to_owned),
            ..Frame::default()
        }
    }

    fn ring(frames: Vec<Frame>) -> VecDeque<LogFrame> {
        frames
            .into_iter()
            .enumerate()
            .map(|(i, frame)| LogFrame {
                seq: i as u64,
                frame,
            })
            .collect()
    }

    #[test]
    fn words_for_direction_and_kind() {
        assert_eq!(direction_title("in"), "Sent by the station");
        assert_eq!(direction_title("out"), "Sent by the CSMS");
        assert_eq!(kind_label("error"), "Call error");
        assert_eq!(kind_label("result_error"), "Result error");
        assert_eq!(kind_label("weird_kind"), "Weird kind");
    }

    #[test]
    fn a_call_finds_its_answer_and_the_answer_its_call() {
        let frames = ring(vec![
            frame("in", "call", "7", Some("Heartbeat")),
            frame("out", "result", "7", None),
            frame("in", "call", "8", Some("Authorize")),
        ]);
        let call = Detail::find(&frames, "CP-1", 0).expect("call");
        assert_eq!(call.paired.as_ref().map(|p| p.0), Some(1));
        let answer = Detail::find(&frames, "CP-1", 1).expect("answer");
        assert_eq!(answer.frame.action.as_deref(), Some("Heartbeat"));
        assert_eq!(answer.paired.as_ref().map(|p| p.0), Some(0));
        let lonely = Detail::find(&frames, "CP-1", 2).expect("call");
        assert_eq!(lonely.paired, None);
    }

    #[test]
    fn repeated_ids_in_both_directions_keep_their_own_actions() {
        let frames = ring(vec![
            frame("out", "result", "7", None),
            frame("in", "call", "7", Some("Heartbeat")),
            frame("out", "call", "7", Some("Reset")),
            frame("in", "error", "7", None),
            frame("out", "result", "7", None),
            frame("in", "result_error", "7", None),
            frame("in", "call", "7", Some("Authorize")),
        ]);
        let detail = |seq| Detail::find(&frames, "CP-1", seq).unwrap();
        assert_eq!(detail(0).paired, None);
        assert_eq!(detail(1).paired.unwrap().0, 4);
        assert_eq!(detail(2).paired.unwrap().0, 3);
        assert_eq!(detail(3).frame.action.as_deref(), Some("Reset"));
        assert_eq!(detail(4).frame.action.as_deref(), Some("Heartbeat"));
        assert_eq!(detail(5).frame.action.as_deref(), Some("Heartbeat"));
        assert_eq!(detail(5).paired.unwrap().0, 4);
        assert_eq!(detail(6).paired, None);
    }

    #[test]
    fn a_send_is_never_paired_and_the_selected_station_must_match() {
        let frames = ring(vec![
            frame("in", "send", "7", Some("NotifyPeriodicEventStream")),
            frame("out", "result", "7", None),
        ]);
        assert_eq!(Detail::find(&frames, "CP-1", 0).unwrap().paired, None);
        assert_eq!(Detail::find(&frames, "CP-1", 1).unwrap().frame.action, None);
        assert_eq!(Detail::find(&frames, "CP-2", 0), None);
    }

    #[test]
    fn frames_of_other_stations_do_not_pair() {
        let mut other = frame("out", "result", "7", None);
        other.station = "CP-2".to_owned();
        let frames = ring(vec![frame("in", "call", "7", Some("Heartbeat")), other]);
        assert_eq!(Detail::find(&frames, "CP-1", 0).expect("call").paired, None);
    }

    #[test]
    fn the_body_of_an_error_is_code_description_and_details() {
        let mut error = frame("in", "error", "7", None);
        error.code = Some("NotImplemented".to_owned());
        error.description = Some("no such action".to_owned());
        let text = body_text(&error);
        assert!(text.contains("\"code\": \"NotImplemented\""));
        assert!(text.contains("\"description\": \"no such action\""));
        assert!(!text.contains("\"station\""));
        let mut call = frame("in", "call", "8", Some("Heartbeat"));
        call.payload = Some(json!({"a": 1}));
        assert_eq!(body_text(&call), "{\n  \"a\": 1\n}");
        assert_eq!(body_text(&frame("in", "call", "9", None)), "{}");
    }
}
