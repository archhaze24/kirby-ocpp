//! What the log shows, read from the events of the API: frames, log lines and notes. The reading,
//! the pairing of a CALL with its answer and the merge of the loaded history with the live
//! stream are pure functions.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

/// The kind of a log row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Call,
    Result,
    Error,
    ResultError,
    Send,
    /// Text that did not parse as an OCPP frame.
    Other,
    /// A line of the station's own log.
    Log,
    /// A note of the UI or the server: events were dropped, the stream restarted.
    Note,
}

impl Kind {
    /// The words of the kind.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Call => "Call",
            Kind::Result => "Result",
            Kind::Error => "Call error",
            Kind::ResultError => "Result error",
            Kind::Send => "Send",
            Kind::Other => "Text",
            Kind::Log => "Log",
            Kind::Note => "Note",
        }
    }

    /// The CSS class suffix.
    pub fn class(self) -> &'static str {
        match self {
            Kind::Call => "call",
            Kind::Result => "result",
            Kind::Error => "error",
            Kind::ResultError => "result-error",
            Kind::Send => "send",
            Kind::Other => "other",
            Kind::Log => "log",
            Kind::Note => "note",
        }
    }

    /// The Calls filter also includes one-way messages.
    fn is_call_or_send(self) -> bool {
        matches!(self, Kind::Call | Kind::Send)
    }

    /// The Answers filter includes errors about results.
    fn is_answer(self) -> bool {
        matches!(self, Kind::Result | Kind::Error | Kind::ResultError)
    }

    pub fn is_failure(self) -> bool {
        matches!(self, Kind::Error | Kind::ResultError)
    }

    pub fn is_frame(self) -> bool {
        !matches!(self, Kind::Log | Kind::Note)
    }
}

/// Which way a frame went, from the station's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Received from the CSMS.
    In,
    /// Sent to the CSMS.
    Out,
}

impl Dir {
    /// The word of the direction chip: `out` for a frame the station sent, `in` for one it got.
    pub fn word(self) -> &'static str {
        match self {
            Dir::In => "In",
            Dir::Out => "Out",
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Dir::In => "in",
            Dir::Out => "out",
        }
    }

    /// Who sent the frame, in words.
    pub fn title(self) -> &'static str {
        match self {
            Dir::In => "Received from the CSMS",
            Dir::Out => "Sent to the CSMS",
        }
    }
}

/// One row of the log.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// A number that never repeats while the page lives (a stable list key); the store sets it.
    pub key: u64,
    /// The id of the event in the server's ring, when it has one.
    pub eid: Option<u64>,
    pub station: String,
    pub ts: String,
    pub kind: Kind,
    pub dir: Option<Dir>,
    pub msg_id: Option<String>,
    pub action: Option<String>,
    /// The payload of a CALL or a result.
    pub payload: Value,
    /// The frame as it crossed the wire (`[2, id, action, payload]`).
    pub frame: Value,
    /// The text of a log line or a note.
    pub text: String,
    /// `info`, `success`, `warn` or `error` for a log line.
    pub level: String,
}

impl Entry {
    fn blank(station: &str, ts: &str, kind: Kind) -> Self {
        Self {
            key: 0,
            eid: None,
            station: station.to_owned(),
            ts: ts.to_owned(),
            kind,
            dir: None,
            msg_id: None,
            action: None,
            payload: Value::Null,
            frame: Value::Null,
            text: String::new(),
            level: String::new(),
        }
    }

    /// A note of the UI itself.
    pub fn note(station: &str, ts: &str, text: &str) -> Self {
        let mut entry = Self::blank(station, ts, Kind::Note);
        text.clone_into(&mut entry.text);
        entry
    }

    /// One line that sums the row up.
    pub fn summary(&self) -> String {
        let compact = |value: &Value| serde_json::to_string(value).unwrap_or_default();
        match self.kind {
            Kind::Error | Kind::ResultError => {
                let code = self.frame[2].as_str().unwrap_or_default();
                let description = self.frame[3].as_str().unwrap_or_default();
                format!("{code} {description}").trim().to_owned()
            }
            Kind::Log | Kind::Note => self.text.clone(),
            Kind::Other => self
                .frame
                .as_str()
                .map_or_else(|| compact(&self.frame), str::to_owned),
            _ => compact(&self.payload),
        }
    }

    /// Whether the row is a log line that only repeats the answer of a frame, such as
    /// `StatusNotification accepted`: the list shows it dimmed.
    pub fn is_echo(&self) -> bool {
        if self.kind != Kind::Log || self.level == "error" || self.level == "warn" {
            return false;
        }
        let Some((action, rest)) = self.text.split_once(' ') else {
            return false;
        };
        rest == "accepted"
            && action.starts_with(|c: char| c.is_ascii_uppercase())
            && action.chars().all(|c| c.is_ascii_alphanumeric())
    }

    /// What the payload block of the detail shows: the payload of a CALL or a result, the
    /// code, description and details of an error, the text of a line.
    pub fn body(&self) -> Value {
        match self.kind {
            Kind::Error | Kind::ResultError => json!({
                "code": self.frame[2],
                "description": self.frame[3],
                "details": self.frame[4],
            }),
            Kind::Log | Kind::Note => Value::String(self.text.clone()),
            Kind::Other => self.frame.clone(),
            _ => {
                if self.payload.is_null() {
                    json!({})
                } else {
                    self.payload.clone()
                }
            }
        }
    }
}

fn kind_of(frame: &Value) -> Kind {
    match frame.get(0).and_then(Value::as_u64) {
        Some(2) => Kind::Call,
        Some(3) => Kind::Result,
        Some(4) => Kind::Error,
        Some(5) => Kind::ResultError,
        Some(6) => Kind::Send,
        _ => Kind::Other,
    }
}

/// The payload of a CALL, SEND or CALLRESULT frame; null for the others.
fn frame_payload(frame: &Value) -> Value {
    let index = match frame.get(0).and_then(Value::as_u64) {
        Some(2 | 6) => 3,
        Some(3) => 2,
        _ => return Value::Null,
    };
    frame.get(index).cloned().unwrap_or(Value::Null)
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// The id of an entry as a number; ids are decimal digits.
pub fn parse_eid(id: &str) -> Option<u64> {
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.parse().ok())
        .flatten()
}

/// The row of an event: `frame`, `log` and `note` become rows, every other event is not shown.
/// `data` is the event object (it carries the station), `id` the id of the event in the ring.
pub fn from_event(event: &str, data: &Value, id: Option<&str>) -> Option<Entry> {
    let station = data["station"].as_str()?;
    let ts = data["ts"].as_str().unwrap_or_default();
    let mut entry = match event {
        "frame" => {
            let frame = data["frame"].clone();
            let mut entry = Entry::blank(station, ts, kind_of(&frame));
            entry.dir = match data["direction"].as_str() {
                Some("in") => Some(Dir::In),
                Some("out") => Some(Dir::Out),
                _ => None,
            };
            entry.msg_id = text_of(&data["msg_id"]);
            entry.action = text_of(&data["action"]);
            entry.payload = match &data["payload"] {
                // An older server leaves the payload of a SEND frame out.
                Value::Null => frame_payload(&frame),
                payload => payload.clone(),
            };
            entry.frame = frame;
            entry
        }
        "log" => {
            let mut entry = Entry::blank(station, ts, Kind::Log);
            entry.text = text_of(&data["text"]).unwrap_or_default();
            entry.level = text_of(&data["level"]).unwrap_or_default();
            entry
        }
        "note" => {
            let mut entry = Entry::blank(station, ts, Kind::Note);
            entry.text = text_of(&data["text"]).unwrap_or_default();
            entry
        }
        _ => return None,
    };
    entry.eid = id.and_then(parse_eid);
    Some(entry)
}

/// One entry per loaded row, before any presentation filters.
#[derive(Debug, Clone, Copy)]
pub(super) struct Related<'a> {
    pub action: Option<&'a str>,
    pub partner: Option<usize>,
}

/// Match each reply once, in wire order. Each sender has its own message IDs.
/// A 2.1 CALLRESULTERROR points back to the result while the result still
/// points to its CALL. SEND is one way.
pub(super) fn related<'a>(rows: &[&'a Entry]) -> Vec<Related<'a>> {
    enum Previous {
        Call(usize),
        Result(usize),
    }

    let mut pending = HashMap::new();
    let mut links = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let frame = *row;
        links.push(Related {
            action: frame.action.as_deref(),
            partner: None,
        });
        let Some(id) = frame.msg_id.as_deref() else {
            continue;
        };
        let incoming = match frame.dir {
            Some(Dir::In) => true,
            Some(Dir::Out) => false,
            None => continue,
        };
        let kind = frame.kind;
        let call_incoming = if matches!(kind, Kind::Result | Kind::Error) {
            !incoming
        } else {
            incoming
        };
        let key = (frame.station.as_str(), id, call_incoming);
        match kind {
            Kind::Call => {
                pending.insert(key, Previous::Call(index));
            }
            Kind::Result | Kind::Error => {
                if let Some(Previous::Call(call)) = pending.remove(&key) {
                    links[call].partner = Some(index);
                    links[index].partner = Some(call);
                    links[index].action = links[call].action.or(links[index].action);
                }
                if kind == Kind::Result {
                    pending.insert(key, Previous::Result(index));
                }
            }
            Kind::ResultError => {
                if let Some(Previous::Result(result)) = pending.get(&key) {
                    links[index].partner = Some(*result);
                    links[index].action = links[*result].action.or(links[index].action);
                    pending.remove(&key);
                }
            }
            Kind::Send => {
                pending.remove(&key);
            }
            Kind::Log | Kind::Note | Kind::Other => {}
        }
    }
    links
}

/// Adds the `loaded` entries that `entries` does not hold yet (an entry is known by its id in the
/// ring and its event kind), keeping the order of the ids. `next_key` numbers the new rows. At
/// most `cap` rows are kept, the oldest go first.
pub fn merge(
    entries: &mut VecDeque<Entry>,
    mut loaded: Vec<Entry>,
    next_key: &mut u64,
    cap: usize,
) {
    let known = |entries: &VecDeque<Entry>, entry: &Entry| {
        entry.eid.is_some_and(|eid| {
            entries
                .iter()
                .any(|held| held.eid == Some(eid) && held.kind == entry.kind)
        })
    };
    loaded.retain(|entry| !known(entries, entry));
    if loaded.is_empty() {
        return;
    }
    loaded.sort_by_key(|entry| entry.eid.unwrap_or(0));
    for entry in &mut loaded {
        entry.key = *next_key;
        *next_key += 1;
    }
    // Both sides are in id order; a row without an id keeps its place after the row before it.
    let mut merged = Vec::with_capacity(entries.len() + loaded.len());
    let mut older = std::mem::take(entries).into_iter().peekable();
    let mut newer = loaded.into_iter().peekable();
    let mut last = 0_u64;
    loop {
        let take_older = match (older.peek(), newer.peek()) {
            (Some(a), Some(b)) => a.eid.unwrap_or(last) <= b.eid.unwrap_or(0),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let next = if take_older {
            older.next()
        } else {
            newer.next()
        };
        if let Some(entry) = next {
            last = entry.eid.unwrap_or(last);
            merged.push(entry);
        }
    }
    let skip = merged.len().saturating_sub(cap);
    entries.extend(merged.into_iter().skip(skip));
}

/// Which rows a filter lets through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub text: String,
    pub kind: KindFilter,
    pub dir: DirFilter,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KindFilter {
    #[default]
    All,
    Calls,
    Answers,
    Failures,
    Lines,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DirFilter {
    #[default]
    All,
    In,
    Out,
}

impl KindFilter {
    pub const ALL: [KindFilter; 5] = [
        KindFilter::All,
        KindFilter::Calls,
        KindFilter::Answers,
        KindFilter::Failures,
        KindFilter::Lines,
    ];

    pub fn value(self) -> &'static str {
        match self {
            KindFilter::All => "all",
            KindFilter::Calls => "calls",
            KindFilter::Answers => "answers",
            KindFilter::Failures => "failures",
            KindFilter::Lines => "lines",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            KindFilter::All => "All",
            KindFilter::Calls => "Calls",
            KindFilter::Answers => "Answers",
            KindFilter::Failures => "Errors",
            KindFilter::Lines => "Log lines and notes",
        }
    }

    pub fn from_value(value: &str) -> KindFilter {
        KindFilter::ALL
            .into_iter()
            .find(|kind| kind.value() == value)
            .unwrap_or_default()
    }

    fn lets(self, kind: Kind) -> bool {
        match self {
            KindFilter::All => true,
            KindFilter::Calls => kind.is_call_or_send(),
            KindFilter::Answers => kind.is_answer(),
            KindFilter::Failures => kind.is_failure(),
            KindFilter::Lines => !kind.is_frame(),
        }
    }
}

impl DirFilter {
    pub const ALL: [DirFilter; 3] = [DirFilter::All, DirFilter::In, DirFilter::Out];

    pub fn value(self) -> &'static str {
        match self {
            DirFilter::All => "all",
            DirFilter::In => "in",
            DirFilter::Out => "out",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DirFilter::All => "Both",
            DirFilter::In => "Received from the CSMS (in)",
            DirFilter::Out => "Sent to the CSMS (out)",
        }
    }

    pub fn from_value(value: &str) -> DirFilter {
        DirFilter::ALL
            .into_iter()
            .find(|dir| dir.value() == value)
            .unwrap_or_default()
    }
}

impl Filter {
    /// Whether `entry` passes. `action` is its action, which for an answer without one of its
    /// own comes from its CALL. Text matches the action, the message id and the summary.
    pub fn lets(&self, entry: &Entry, action: Option<&str>) -> bool {
        if !self.kind.lets(entry.kind) {
            return false;
        }
        match (self.dir, entry.dir) {
            (DirFilter::All, _)
            | (DirFilter::In, Some(Dir::In))
            | (DirFilter::Out, Some(Dir::Out)) => {}
            // Lines and notes belong to no direction: a direction filter hides them.
            _ => return false,
        }
        let needle = self.text.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        action.is_some_and(|a| a.to_lowercase().contains(&needle))
            || entry
                .msg_id
                .as_deref()
                .is_some_and(|id| id.to_lowercase().contains(&needle))
            || entry.summary().to_lowercase().contains(&needle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_event(dir: &str, frame: &Value, action: Option<&str>) -> Value {
        json!({
            "type": "frame",
            "station": "CP-1",
            "ts": "2026-11-29T10:00:00.000Z",
            "direction": dir,
            "msg_id": frame[1],
            "action": action,
            "frame": frame,
            "payload": match frame[0].as_u64() {
                Some(2) => frame[3].clone(),
                Some(3) => frame[2].clone(),
                _ => Value::Null,
            },
        })
    }

    fn entry(event: &str, data: &Value, eid: u64) -> Entry {
        from_event(event, data, Some(&eid.to_string())).unwrap()
    }

    #[test]
    fn only_bare_accepted_lines_are_echoes() {
        let line = |text: &str, level: &str| {
            entry(
                "log",
                &json!({"station": "CP-1", "ts": "t", "text": text, "level": level}),
                1,
            )
        };
        assert!(line("StatusNotification accepted", "info").is_echo());
        assert!(line("Authorize accepted", "success").is_echo());
        assert!(!line("BootNotification accepted; heartbeat every 300s", "info").is_echo());
        assert!(!line("Authorize accepted", "error").is_echo());
        assert!(!line("connected", "info").is_echo());
        assert!(!line("station CP-1 accepted", "info").is_echo());
        assert!(!line("Authorize rejected", "warn").is_echo());
    }

    fn call(eid: u64, id: &str, dir: &str) -> Entry {
        entry(
            "frame",
            &frame_event(dir, &json!([2, id, "Heartbeat", {}]), Some("Heartbeat")),
            eid,
        )
    }

    fn result(eid: u64, id: &str, dir: &str) -> Entry {
        entry(
            "frame",
            &frame_event(
                dir,
                &json!([3, id, {"currentTime": "x"}]),
                Some("Heartbeat"),
            ),
            eid,
        )
    }

    #[test]
    fn frames_are_read_with_kind_direction_and_message_id() {
        let call = call(7, "m1", "out");
        assert_eq!(call.kind, Kind::Call);
        assert_eq!(call.dir, Some(Dir::Out));
        assert_eq!(call.msg_id.as_deref(), Some("m1"));
        assert_eq!(call.action.as_deref(), Some("Heartbeat"));
        assert_eq!(call.eid, Some(7));
        assert_eq!(call.summary(), "{}");
        let result = result(8, "m1", "in");
        assert_eq!(result.kind, Kind::Result);
        assert_eq!(result.dir, Some(Dir::In));
        assert_eq!(result.summary(), "{\"currentTime\":\"x\"}");
    }

    #[test]
    fn the_five_frame_types_have_their_kinds() {
        for (frame, kind) in [
            (json!([2, "1", "A", {}]), Kind::Call),
            (json!([3, "1", {}]), Kind::Result),
            (json!([4, "1", "NotImplemented", "no", {}]), Kind::Error),
            (
                json!([5, "1", "FormatViolation", "bad", {}]),
                Kind::ResultError,
            ),
            (json!([6, "1", "A", {}]), Kind::Send),
            (json!("not a frame"), Kind::Other),
        ] {
            assert_eq!(kind_of(&frame), kind, "{frame}");
        }
    }

    #[test]
    fn a_send_frame_shows_its_payload() {
        let stream = json!({"id": 1, "pending": 0, "data": [{"t": 0, "v": "7.2"}]});
        let frame = json!([6, "5", "NotifyPeriodicEventStream", stream]);
        let mut data = frame_event("out", &frame, Some("NotifyPeriodicEventStream"));
        data["payload"] = stream.clone();
        let send = from_event("frame", &data, Some("4")).unwrap();
        assert_eq!(send.kind, Kind::Send);
        assert_eq!(send.body(), stream);
        // A server that leaves the payload out: it is read from the frame.
        data["payload"] = Value::Null;
        let older = from_event("frame", &data, Some("5")).unwrap();
        assert_eq!(older.body(), stream);
    }

    #[test]
    fn an_error_shows_its_code_description_and_details() {
        let data = frame_event(
            "in",
            &json!([4, "9", "NotImplemented", "no such action", {"a": 1}]),
            Some("Foo"),
        );
        let error = from_event("frame", &data, Some("3")).unwrap();
        assert_eq!(error.summary(), "NotImplemented no such action");
        assert_eq!(
            error.body(),
            json!({"code": "NotImplemented", "description": "no such action", "details": {"a": 1}})
        );
        assert!(error.kind.is_failure());
    }

    #[test]
    fn unparsed_text_is_shown_as_the_text_it_is() {
        let data = json!({"type": "frame", "station": "CP-1", "ts": "t", "direction": "in",
                          "msg_id": null, "action": null, "frame": "[2, oops", "payload": null});
        let entry = from_event("frame", &data, Some("1")).unwrap();
        assert_eq!(entry.kind, Kind::Other);
        assert_eq!(entry.summary(), "[2, oops");
        assert_eq!(entry.body(), json!("[2, oops"));
        assert_eq!(entry.msg_id, None);
    }

    #[test]
    fn log_lines_and_notes_are_rows_and_other_events_are_not() {
        let line = from_event(
            "log",
            &json!({"station": "CP-1", "ts": "t", "level": "warn", "text": "link lost"}),
            Some("5"),
        )
        .unwrap();
        assert_eq!(line.kind, Kind::Log);
        assert_eq!(line.summary(), "link lost");
        assert_eq!(line.level, "warn");
        let note = from_event(
            "note",
            &json!({"station": "CP-1", "text": "3 events were dropped"}),
            None,
        )
        .unwrap();
        assert_eq!(note.kind, Kind::Note);
        assert!(from_event("state_changed", &json!({"station": "CP-1"}), Some("6")).is_none());
        assert!(from_event("frame", &json!({}), Some("6")).is_none());
    }

    #[test]
    fn event_ids_are_digits() {
        assert_eq!(parse_eid("1794161964006231"), Some(1_794_161_964_006_231));
        for bad in ["", "-1", "1x", " 1", "0x10"] {
            assert_eq!(parse_eid(bad), None, "{bad:?}");
        }
    }

    fn partner(entries: &[&Entry], index: usize) -> Option<usize> {
        related(entries).get(index)?.partner
    }

    #[test]
    fn a_call_finds_its_answer_and_the_answer_its_call() {
        let rows = [
            call(1, "m1", "out"),
            call(2, "m2", "in"),
            result(3, "m1", "in"),
            result(4, "m2", "out"),
            call(5, "m3", "out"),
        ];
        let refs: Vec<&Entry> = rows.iter().collect();
        assert_eq!(partner(&refs, 0), Some(2));
        assert_eq!(partner(&refs, 2), Some(0));
        assert_eq!(partner(&refs, 1), Some(3));
        assert_eq!(partner(&refs, 3), Some(1));
        assert_eq!(partner(&refs, 4), None);
    }

    #[test]
    fn the_same_id_in_the_same_direction_is_not_a_partner() {
        // The CSMS and the station number their CALLs on their own: one id can open two exchanges.
        let rows = [
            call(1, "7", "out"),
            call(2, "7", "in"),
            result(3, "7", "out"),
            result(4, "7", "in"),
        ];
        let refs: Vec<&Entry> = rows.iter().collect();
        assert_eq!(partner(&refs, 0), Some(3));
        assert_eq!(partner(&refs, 1), Some(2));
    }

    #[test]
    fn send_has_no_reply_and_result_error_refers_to_the_result() {
        let mut send = call(1, "7", "in");
        send.kind = Kind::Send;
        let mut error = call(6, "8", "out");
        error.kind = Kind::ResultError;
        let rows = [
            send,
            result(2, "7", "out"),
            call(3, "8", "in"),
            call(4, "8", "out"),
            result(5, "8", "in"),
            error,
        ];
        let refs: Vec<_> = rows.iter().collect();
        assert_eq!(partner(&refs, 0), None);
        assert_eq!(partner(&refs, 1), None);
        assert_eq!(partner(&refs, 2), None);
        assert_eq!(partner(&refs, 3), Some(4));
        assert_eq!(partner(&refs, 4), Some(3));
        assert_eq!(partner(&refs, 5), Some(4));
    }

    #[test]
    fn a_reused_id_cannot_claim_a_previous_or_future_answer() {
        let rows = [
            result(1, "1", "in"),
            call(2, "1", "out"),
            call(3, "1", "out"),
            result(4, "1", "in"),
            result(5, "1", "in"),
        ];
        let refs: Vec<_> = rows.iter().collect();
        assert_eq!(partner(&refs, 0), None);
        assert_eq!(partner(&refs, 1), None);
        assert_eq!(partner(&refs, 3), Some(2));
        assert_eq!(partner(&refs, 4), None);
    }

    #[test]
    fn merging_keeps_id_order_and_drops_what_is_known() {
        let mut entries: VecDeque<Entry> = VecDeque::new();
        let mut key = 0;
        merge(
            &mut entries,
            vec![call(5, "a", "out"), call(6, "b", "out")],
            &mut key,
            100,
        );
        // The live stream added a row, the history comes later with older rows and a repeat.
        merge(&mut entries, vec![call(7, "c", "out")], &mut key, 100);
        merge(
            &mut entries,
            vec![
                call(3, "x", "out"),
                call(6, "b", "out"),
                call(4, "y", "out"),
            ],
            &mut key,
            100,
        );
        let ids: Vec<_> = entries.iter().map(|e| e.eid.unwrap()).collect();
        assert_eq!(ids, [3, 4, 5, 6, 7]);
        let mut keys: Vec<_> = entries.iter().map(|e| e.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 5);
    }

    #[test]
    fn a_frame_and_a_log_line_with_one_id_are_two_rows() {
        let mut entries = VecDeque::new();
        let mut key = 0;
        let line = entry(
            "log",
            &json!({"station": "CP-1", "ts": "t", "text": "x"}),
            9,
        );
        merge(&mut entries, vec![call(9, "a", "out"), line], &mut key, 100);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn rows_without_an_id_keep_their_place() {
        let mut entries = VecDeque::new();
        let mut key = 0;
        merge(&mut entries, vec![call(5, "a", "out")], &mut key, 100);
        let mut note = Entry::note("CP-1", "t", "events were missed");
        note.key = 100;
        entries.push_back(note);
        merge(
            &mut entries,
            vec![call(8, "b", "out"), call(4, "z", "out")],
            &mut key,
            100,
        );
        let order: Vec<_> = entries.iter().map(|e| (e.eid, e.kind)).collect();
        assert_eq!(
            order,
            [
                (Some(4), Kind::Call),
                (Some(5), Kind::Call),
                (None, Kind::Note),
                (Some(8), Kind::Call),
            ]
        );
    }

    #[test]
    fn the_oldest_rows_go_first_at_the_cap() {
        let mut entries = VecDeque::new();
        let mut key = 0;
        let rows: Vec<Entry> = (1..=10).map(|n| call(n, "a", "out")).collect();
        merge(&mut entries, rows, &mut key, 4);
        let ids: Vec<_> = entries.iter().map(|e| e.eid.unwrap()).collect();
        assert_eq!(ids, [7, 8, 9, 10]);
    }

    #[test]
    fn filters_by_kind_direction_and_text() {
        let heartbeat = call(1, "m1", "out");
        let answer = result(2, "m1", "in");
        let line = entry(
            "log",
            &json!({"station": "CP-1", "ts": "t", "text": "link lost"}),
            3,
        );
        let all = Filter::default();
        assert!(all.lets(&heartbeat, Some("Heartbeat")));
        let calls = Filter {
            kind: KindFilter::Calls,
            ..Filter::default()
        };
        assert!(
            calls.lets(&heartbeat, None) && !calls.lets(&answer, None) && !calls.lets(&line, None)
        );
        let lines = Filter {
            kind: KindFilter::Lines,
            ..Filter::default()
        };
        assert!(lines.lets(&line, None) && !lines.lets(&heartbeat, None));
        let from_csms = Filter {
            dir: DirFilter::In,
            ..Filter::default()
        };
        assert!(from_csms.lets(&answer, None));
        assert!(!from_csms.lets(&heartbeat, None));
        assert!(!from_csms.lets(&line, None));
        let text = Filter {
            text: " HEART ".to_owned(),
            ..Filter::default()
        };
        assert!(text.lets(&heartbeat, Some("Heartbeat")));
        assert!(text.lets(&answer, Some("Heartbeat")));
        assert!(!text.lets(&line, None));
        let by_id = Filter {
            text: "m1".to_owned(),
            ..Filter::default()
        };
        assert!(by_id.lets(&heartbeat, None));
        let by_text = Filter {
            text: "lost".to_owned(),
            ..Filter::default()
        };
        assert!(by_text.lets(&line, None));
    }

    #[test]
    fn filter_values_round_trip() {
        for kind in KindFilter::ALL {
            assert_eq!(KindFilter::from_value(kind.value()), kind);
        }
        for dir in DirFilter::ALL {
            assert_eq!(DirFilter::from_value(dir.value()), dir);
        }
        assert_eq!(KindFilter::from_value("zzz"), KindFilter::All);
    }
}
