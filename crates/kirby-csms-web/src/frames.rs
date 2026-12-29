//! Match calls and replies in the station log and merge live frames with a history page.

use std::collections::{HashMap, VecDeque};

use crate::api::Frame;

/// Frames kept in the browser; older ones are dropped (the history endpoint has more).
pub const FRAME_CAP: usize = 3000;
/// How many recent frames to load when a station log opens.
pub const HISTORY_LIMIT: usize = 300;

/// A frame with a number that never repeats while the page lives (a stable list key).
#[derive(Debug, Clone, PartialEq)]
pub struct LogFrame {
    pub seq: u64,
    pub frame: Frame,
}

impl Frame {
    pub fn is_truncated(&self) -> bool {
        self.payload
            .as_ref()
            .or(self.details.as_ref())
            .is_some_and(|body| {
                body.get("truncated").and_then(serde_json::Value::as_bool) == Some(true)
                    && body
                        .get("originalBytes")
                        .is_some_and(serde_json::Value::is_u64)
            })
    }

    /// The live event can carry a size marker where history has the full body.
    fn matches_history(&self, other: &Self) -> bool {
        self == other
            || (self.ts == other.ts
                && self.station == other.station
                && self.id == other.id
                && self.direction == other.direction
                && self.kind == other.kind
                && self.action == other.action
                && self.code == other.code
                && self.is_truncated())
    }
}

/// One entry per loaded row, before any presentation filters.
#[derive(Debug, Clone, Copy)]
pub struct Related<'a> {
    pub action: Option<&'a str>,
    pub partner: Option<usize>,
}

/// Match each reply once, in wire order. Each sender has its own message IDs.
/// A 2.1 CALLRESULTERROR points back to the result while the result still
/// points to its CALL. SEND is one way.
pub fn related<'a>(rows: impl ExactSizeIterator<Item = &'a Frame>) -> Vec<Related<'a>> {
    enum Previous {
        Call(usize),
        Result(usize),
    }

    let mut pending = HashMap::new();
    let mut links = Vec::with_capacity(rows.len());
    for (index, frame) in rows.enumerate() {
        links.push(Related {
            action: frame.action.as_deref(),
            partner: None,
        });
        let Some(id) = frame.id.as_deref() else {
            continue;
        };
        let incoming = match frame.direction.as_str() {
            "in" => true,
            "out" => false,
            _ => continue,
        };
        let kind = frame.kind.as_str();
        let call_incoming = if matches!(kind, "result" | "error") {
            !incoming
        } else {
            incoming
        };
        let key = (frame.station.as_str(), id, call_incoming);
        match kind {
            "call" => {
                pending.insert(key, Previous::Call(index));
            }
            "result" | "error" => {
                if let Some(Previous::Call(call)) = pending.remove(&key) {
                    links[call].partner = Some(index);
                    links[index].partner = Some(call);
                    links[index].action = links[call].action.or(links[index].action);
                }
                if kind == "result" {
                    pending.insert(key, Previous::Result(index));
                }
            }
            "result_error" => {
                if let Some(Previous::Result(result)) = pending.get(&key) {
                    links[index].partner = Some(*result);
                    links[index].action = links[*result].action.or(links[index].action);
                    pending.remove(&key);
                }
            }
            "send" => {
                pending.remove(&key);
            }
            _ => {}
        }
    }
    links
}

/// Only use timestamps to break ties between the two sources. Neither
/// source can be sorted by time, since the clock can move backward.
fn live_first(live: &Frame, loaded: &Frame) -> bool {
    if live.ts == loaded.ts
        && live.station == loaded.station
        && live.id == loaded.id
        && live.direction != loaded.direction
    {
        return matches!(
            (live.kind.as_str(), loaded.kind.as_str()),
            ("call", "result" | "error") | ("result", "result_error")
        );
    }
    live.ts < loaded.ts
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Take {
    Live,
    History,
    Both,
}

/// Align the two streams of one station by longest common subsequence.
/// Identical CALLs or replies can repeat within one millisecond. Among
/// equally long matches prefer the one that keeps both halves together.
/// Keep one row of scores and a byte per decision (at most 300 x 3000).
fn alignment(live: &[&Frame], history: &[Frame]) -> Vec<Vec<Take>> {
    let events = related(live.iter().copied());
    let saved = related(history.iter());
    let mut scores = vec![(0u16, 0u16); live.len() + 1];
    let mut plan = vec![vec![Take::History; live.len()]; history.len()];
    for (h, older) in history.iter().enumerate().rev() {
        let mut diagonal = (0, 0);
        for (f, event) in live.iter().enumerate().rev() {
            let after_history = scores[f];
            let after_live = scores[f + 1];
            let (mut best, mut take) = if after_live > after_history
                || (after_live == after_history && live_first(event, older))
            {
                (after_live, Take::Live)
            } else {
                (after_history, Take::History)
            };
            if event.matches_history(older) {
                let paired = events[f]
                    .partner
                    .zip(saved[h].partner)
                    .is_some_and(|(a, b)| live[a].matches_history(&history[b]));
                let both = (diagonal.0 + 1, diagonal.1 + u16::from(paired));
                if both >= best {
                    best = both;
                    take = Take::Both;
                }
            }
            diagonal = after_history;
            scores[f] = best;
            plan[h][f] = take;
        }
    }
    plan
}

/// Keep the order of both sources and the selection key of each live
/// row. Other stations stay in the ring but cannot change a match.
pub fn merge_frames(
    frames: &mut VecDeque<LogFrame>,
    station: &str,
    loaded: Vec<Frame>,
    next: &mut u64,
) {
    let skip = loaded.len().saturating_sub(HISTORY_LIMIT);
    let history: Vec<_> = loaded
        .into_iter()
        .skip(skip)
        .filter(|frame| frame.station == station)
        .collect();
    if history.is_empty() {
        return;
    }
    let live: Vec<_> = frames
        .iter()
        .map(|row| &row.frame)
        .filter(|frame| frame.station == station)
        .collect();
    let plan = alignment(&live, &history);
    let mut merged = VecDeque::with_capacity(frames.len() + history.len());
    let mut f = 0;
    for (frame, decisions) in history.into_iter().zip(plan) {
        let mut matched = None;
        while let Some(row) = frames.front() {
            let take = decisions.get(f).copied().unwrap_or(Take::History);
            if row.frame.station != station {
                if take == Take::History && row.frame.ts >= frame.ts {
                    break;
                }
                merged.extend(frames.pop_front());
                continue;
            }
            match take {
                Take::History => break,
                Take::Both => {
                    matched = frames.pop_front().map(|row| row.seq);
                    f += 1;
                    break;
                }
                Take::Live => {
                    merged.extend(frames.pop_front());
                    f += 1;
                }
            }
        }
        let seq = matched.unwrap_or_else(|| {
            let seq = *next;
            *next += 1;
            seq
        });
        merged.push_back(LogFrame { seq, frame });
    }
    merged.append(frames);
    merged.drain(..merged.len().saturating_sub(FRAME_CAP));
    *frames = merged;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(action: &str) -> [Frame; 2] {
        let call = Frame {
            ts: "2026-02-01T10:00:00.431Z".into(),
            direction: "in".into(),
            kind: "call".into(),
            id: Some("7".into()),
            station: "CP-1".into(),
            action: Some(action.into()),
            ..Frame::default()
        };
        let reply = Frame {
            direction: "out".into(),
            kind: "result".into(),
            action: None,
            ..call.clone()
        };
        [call, reply]
    }

    #[test]
    fn history_does_not_move_a_live_reply_to_an_earlier_identical_exchange() {
        let [first, answer] = exchange("StatusNotification");
        let [second, reply] = exchange("MeterValues");
        let mut frames = VecDeque::from([
            LogFrame {
                seq: 5,
                frame: second.clone(),
            },
            LogFrame {
                seq: 6,
                frame: reply.clone(),
            },
        ]);
        let mut next = 7;
        let history = vec![first, answer, second, reply];
        for _ in 0..2 {
            merge_frames(&mut frames, "CP-1", history.clone(), &mut next);
            assert_eq!(frames.len(), 4);
            assert!(frames.iter().map(|row| &row.frame).eq(&history));
            assert_eq!(frames[2].seq, 5);
            assert_eq!(frames[3].seq, 6);
            assert_eq!(next, 9);
        }
    }

    #[test]
    fn a_single_loaded_reply_follows_the_live_call_in_the_same_millisecond() {
        let [call, reply] = exchange("Heartbeat");
        let mut frames = VecDeque::from([LogFrame {
            seq: 5,
            frame: call.clone(),
        }]);
        let mut next = 6;
        merge_frames(&mut frames, "CP-1", vec![reply.clone()], &mut next);
        assert!(frames.iter().map(|row| &row.frame).eq([&call, &reply]));
    }

    #[test]
    fn history_keeps_a_selected_call_with_its_distinct_reply() {
        let [call, mut first] = exchange("StartTransaction");
        first.payload = Some(serde_json::json!({"transactionId": 1}));
        let mut second = first.clone();
        second.payload = Some(serde_json::json!({"transactionId": 2}));
        let history = vec![call.clone(), first, call.clone(), second.clone()];
        let mut frames = VecDeque::from([
            LogFrame {
                seq: 5,
                frame: call,
            },
            LogFrame {
                seq: 6,
                frame: second,
            },
        ]);
        let mut next = 7;
        merge_frames(&mut frames, "CP-1", history.clone(), &mut next);
        assert!(frames.iter().map(|row| &row.frame).eq(&history));
        assert_eq!(frames[2].seq, 5);
        assert_eq!(frames[3].seq, 6);
    }

    #[test]
    fn another_station_cannot_reorder_a_call_and_reply_with_the_same_time() {
        let [call, reply] = exchange("Heartbeat");
        let mut other = call.clone();
        other.station = "CP-2".into();
        let mut frames = VecDeque::from([
            LogFrame {
                seq: 4,
                frame: other,
            },
            LogFrame {
                seq: 5,
                frame: call.clone(),
            },
        ]);
        let mut next = 6;
        merge_frames(&mut frames, "CP-1", vec![reply.clone()], &mut next);
        let mine = frames
            .iter()
            .map(|row| &row.frame)
            .filter(|frame| frame.station == "CP-1");
        assert!(mine.eq([&call, &reply]));
        assert_eq!(frames.len(), 3);
    }

    #[test]
    fn history_keeps_recording_order_after_a_clock_adjustment() {
        let [call, mut reply] = exchange("Heartbeat");
        reply.ts = "2026-02-01T10:00:00.430Z".into();
        let mut frames = VecDeque::new();
        let mut next = 0;
        for _ in 0..2 {
            merge_frames(
                &mut frames,
                "CP-1",
                vec![call.clone(), reply.clone()],
                &mut next,
            );
            assert!(frames.iter().map(|row| &row.frame).eq([&call, &reply]));
            assert_eq!(next, 2);
        }
    }

    #[test]
    fn a_partial_live_stream_merges_once_into_an_ordered_history() {
        let history: Vec<_> = ["StatusNotification", "MeterValues", "Heartbeat"]
            .into_iter()
            .flat_map(exchange)
            .collect();
        // Keep each possible subset of calls and identical replies.
        for mask in 0..(1_u32 << history.len()) {
            let mut rows: VecDeque<_> = history
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(index, frame)| LogFrame {
                    seq: index as u64,
                    frame: frame.clone(),
                })
                .collect();
            let live = rows.clone();
            let mut next = history.len() as u64;
            merge_frames(&mut rows, "CP-1", history.clone(), &mut next);
            assert!(
                rows.iter().map(|row| &row.frame).eq(&history),
                "subset {mask}"
            );
            assert!(live.iter().all(|row| rows.contains(row)), "subset {mask}");
            let merged = rows.clone();
            merge_frames(&mut rows, "CP-1", history.clone(), &mut next);
            assert_eq!(rows, merged);
        }
    }

    #[test]
    fn history_replaces_the_live_size_marker_and_keeps_repeated_frames() {
        let marker = Frame {
            ts: "2026-02-01T10:00:00.431Z".into(),
            direction: "in".into(),
            kind: "call".into(),
            id: Some("1".into()),
            station: "CP-1".into(),
            action: Some("NotifyReport".into()),
            payload: Some(serde_json::json!({"truncated": true, "originalBytes": 70000})),
            ..Frame::default()
        };
        let report = Frame {
            payload: Some(serde_json::json!({"requestId": 4, "reportData": []})),
            ..marker.clone()
        };
        let mut frames = VecDeque::from([LogFrame {
            seq: 5,
            frame: marker,
        }]);
        let mut next = 6;
        let mut other = report.clone();
        other.station = "CP-2".into();
        for _ in 0..2 {
            merge_frames(
                &mut frames,
                "CP-1",
                vec![report.clone(), report.clone(), other.clone()],
                &mut next,
            );
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[0].seq, 5);
            assert_eq!(frames[1].seq, 6);
            assert!(frames.iter().all(|row| row.frame == report));
            assert_eq!(next, 7);
        }
    }

    #[test]
    fn merging_at_capacity_keeps_only_the_newest_bounded_page() {
        let [mut old, mut recent] = exchange("Heartbeat");
        old.ts = "2026-02-01T10:00:00.101Z".into();
        recent.ts = "2026-02-01T10:00:00.999Z".into();
        let mut frames: VecDeque<_> = (0..FRAME_CAP)
            .map(|seq| LogFrame {
                seq: seq as u64,
                frame: old.clone(),
            })
            .collect();
        let mut next = FRAME_CAP as u64;
        merge_frames(
            &mut frames,
            "CP-1",
            vec![recent.clone(); HISTORY_LIMIT + 1],
            &mut next,
        );
        assert_eq!(frames.len(), FRAME_CAP);
        assert_eq!(frames.front().unwrap().seq, HISTORY_LIMIT as u64);
        assert_eq!(frames.back().unwrap().frame, recent);
        assert_eq!(next, (FRAME_CAP + HISTORY_LIMIT) as u64);
    }

    #[test]
    fn history_recovers_a_call_before_a_live_reply_in_the_same_millisecond() {
        let [call, reply] = exchange("Heartbeat");
        let mut frames = VecDeque::from([LogFrame {
            seq: 5,
            frame: reply.clone(),
        }]);
        let mut next = 6;
        for _ in 0..2 {
            merge_frames(
                &mut frames,
                "CP-1",
                vec![call.clone(), reply.clone()],
                &mut next,
            );
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[0].frame, call);
            assert_eq!(frames[1].frame, reply);
            assert_eq!(frames[1].seq, 5, "keep the open frame selected");
            assert_eq!(next, 7);
        }
    }
}
