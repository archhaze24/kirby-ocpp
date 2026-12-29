use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::matcher::json_subset;
use super::model::Action;
use super::vars::{clip_json, clip_text};
use super::{Scenario, redacted};
use crate::ocpp::{Protocol, schema::SchemaRegistry};
use crate::station::{Direction, FrameRecord};

#[derive(Default)]
pub(super) struct Replies {
    /// Ordinal in the same event stream as the CALL queue.
    pub(super) position: u64,
    last_call: Option<(u64, String)>,
    pub(super) matched_through: Option<u64>,
    wanted: HashMap<String, Wanted>,
    track_boot: bool,
    answered_boot: Option<Arc<str>>,
    pending: VecDeque<Sent>,
    pending_bytes: usize,
    answers: VecDeque<(Answer, usize)>,
    bytes: usize,
    loss_at: Option<usize>,
    lost: u64,
}

#[derive(Default)]
struct Wanted {
    command: bool,
    request: bool,
    result: bool,
}

struct Sent {
    position: u64,
    direction: Direction,
    id: String,
    boot: Option<Arc<str>>,
    call: String,
    at: DateTime<Utc>,
    request: Option<Value>,
    request_bytes: usize,
}

struct Answer {
    request_position: u64,
    position: u64,
    direction: Direction,
    call: String,
    boot: Option<Arc<str>>,
    elapsed: Duration,
    request: Option<Value>,
    body: Body,
}

enum Body {
    Result {
        payload: Option<Value>,
        summary: String,
        actual: String,
        schema_error: Option<String>,
    },
    Error {
        code: String,
        description: String,
    },
}

impl Replies {
    pub(super) fn new(scenario: &Scenario) -> Self {
        let mut replies = Self::default();
        for flat in scenario.expanded_steps() {
            replies.track_boot |= flat.step.action.selects_current_boot();
            if let Action::ExpectReply {
                call,
                request,
                matches,
                for_last_call,
                ..
            } = &flat.step.action
            {
                let wanted = replies.wanted.entry(call.clone()).or_default();
                wanted.command |= *for_last_call;
                wanted.request |= request.is_some();
                wanted.result |= matches.is_some();
            }
        }
        replies
    }

    pub(super) fn remember_call(&mut self, position: u64, record: &FrameRecord) {
        self.last_call = match (
            record.frame.get(0).and_then(Value::as_u64),
            record.frame.get(2).and_then(Value::as_str),
        ) {
            (Some(2), Some(call)) => Some((position, call.to_owned())),
            _ => None,
        };
    }

    pub(super) fn record(&mut self, frame: &FrameRecord, protocol: Protocol) {
        self.position = self.position.saturating_add(1);
        if self.wanted.is_empty() {
            return;
        }
        let Some(id) = frame.msg_id.as_deref() else {
            return;
        };
        let kind = frame.frame.get(0).and_then(Value::as_u64);
        match kind {
            Some(2) => {
                if let Some(call) = frame.frame.get(2).and_then(Value::as_str)
                    && let Some(wanted) = self.wanted.get(call)
                    && (frame.direction == Direction::Out || wanted.command)
                {
                    let request = if wanted.request {
                        frame.frame.get(3).cloned()
                    } else {
                        None
                    };
                    let request_bytes = request.as_ref().map_or(0, |p| p.to_string().len());
                    self.pending_bytes += request_bytes;
                    // Tag the request at send time. An earlier status can arrive late.
                    let boot = if self.track_boot && call == "BootNotification" {
                        Some(Arc::from(id))
                    } else {
                        self.answered_boot.clone()
                    };
                    self.pending.push_back(Sent {
                        position: self.position,
                        direction: frame.direction,
                        id: id.to_owned(),
                        boot,
                        call: call.to_owned(),
                        at: frame.ts,
                        request,
                        request_bytes,
                    });
                    while self.pending.len() > 1
                        && (self.pending.len() > super::runner::FRAME_CAP
                            || self.pending_bytes > super::runner::FRAME_BYTES)
                        && let Some(dropped) = self.pending.pop_front()
                    {
                        self.pending_bytes -= dropped.request_bytes;
                        self.note_lost(1);
                    }
                }
            }
            Some(3 | 4) => {
                if frame.direction == Direction::In
                    && self.track_boot
                    && frame.action.as_deref() == Some("BootNotification")
                {
                    self.answered_boot = Some(Arc::from(id));
                }
                self.record_answer(frame, protocol, id, kind == Some(3));
            }
            _ => {}
        }
    }

    fn record_answer(&mut self, frame: &FrameRecord, protocol: Protocol, id: &str, result: bool) {
        let Some(index) = self
            .pending
            .iter()
            .rposition(|sent| sent.id == id && sent.direction != frame.direction)
        else {
            return;
        };
        let Some(sent) = self.pending.remove(index) else {
            return;
        };
        self.pending_bytes -= sent.request_bytes;
        let body = if result {
            let Some(payload) = frame.frame.get(2) else {
                return;
            };
            let schema_error = match SchemaRegistry::for_protocol(protocol) {
                Ok(registry) => registry
                    .validate_response(&sent.call, payload)
                    .err()
                    .and_then(|violation| violation.issues.first().map(ToString::to_string)),
                Err(error) => Some(error.to_string()),
            };
            let summary = redacted(payload).to_string();
            let actual = clip_text(&format!(r#"{{"result":{summary}}}"#));
            let summary = match summary.char_indices().nth(200) {
                Some((end, _)) => format!("{}...", &summary[..end]),
                None => summary,
            };
            Body::Result {
                payload: self
                    .wanted
                    .get(&sent.call)
                    .is_some_and(|wanted| wanted.result)
                    .then(|| payload.clone()),
                summary,
                actual,
                schema_error,
            }
        } else {
            let Some(code) = frame.frame.get(2).and_then(Value::as_str) else {
                return;
            };
            Body::Error {
                code: code.to_owned(),
                description: frame
                    .frame
                    .get(3)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }
        };
        let answer = Answer {
            position: self.position,
            request_position: sent.position,
            direction: sent.direction,
            call: sent.call,
            boot: sent.boot,
            elapsed: (frame.ts - sent.at).to_std().unwrap_or_default(),
            request: sent.request,
            body,
        };
        let bytes = answer.size() + sent.request_bytes;
        self.bytes += bytes;
        self.answers.push_back((answer, bytes));
        while self.answers.len() > 1
            && (self.answers.len() > super::runner::FRAME_CAP
                || self.bytes > super::runner::FRAME_BYTES)
        {
            self.consume(1);
            self.lost = self.lost.saturating_add(1);
            self.loss_at = Some(0);
        }
    }

    pub(super) fn note_lost(&mut self, missed: u64) {
        self.lost = self.lost.saturating_add(missed);
        self.loss_at.get_or_insert(self.answers.len());
    }

    fn consume(&mut self, count: usize) {
        for (_, bytes) in self.answers.drain(..count) {
            self.bytes -= bytes;
        }
        self.loss_at = self.loss_at.map(|at| at.saturating_sub(count));
    }

    fn consume_matching_requests(&mut self, through: usize, call: &str, request: &Value) {
        let mut index = 0;
        let mut consumed = 0;
        self.answers.retain(|(answer, bytes)| {
            let remove = index <= through
                && answer.direction == Direction::Out
                && answer.call == call
                && answer.matches_request(request);
            index += 1;
            if remove {
                self.bytes -= bytes;
                consumed += 1;
            }
            !remove
        });
        self.loss_at = self.loss_at.map(|at| at.saturating_sub(consumed));
    }

    fn consume_one(&mut self, index: usize) {
        if let Some((answer, size)) = self.answers.remove(index) {
            self.last_call = None;
            self.matched_through = Some(answer.position);
            self.bytes -= size;
            self.loss_at = self.loss_at.map(|at| at.saturating_sub(1));
        }
    }

    /// Returns a verdict when the first match, a gap in observations, or the deadline
    /// determines the result. Evidence is collected only for a failure.
    pub(super) fn verdict(
        &mut self,
        step: &Action,
        boot: Option<&str>,
        expired: bool,
        evidence: &mut super::runner::Evidence,
    ) -> Option<Result<(), String>> {
        let Action::ExpectReply {
            call,
            for_last_call,
            request,
            matches,
            error,
            error_code,
            within_ms,
            timeout_ms,
        } = step
        else {
            return None;
        };
        let selected = if *for_last_call {
            let Some((position, name)) = self.last_call.as_ref() else {
                return Some(Err(format!(
                    "no preceding CALL matched for the {call} reply"
                )));
            };
            if name != call {
                return Some(Err(format!("the last matched CALL was not {call}")));
            }
            Some(*position)
        } else {
            None
        };
        let in_scope = |answer: &Answer| {
            answer.call == *call
                && selected.map_or(answer.direction == Direction::Out, |seq| {
                    answer.request_position == seq
                })
                && boot.is_none_or(|id| answer.boot.as_deref() == Some(id))
        };
        let found = self.answers.iter().position(|(answer, _)| {
            in_scope(answer)
                && request
                    .as_ref()
                    .is_none_or(|request| answer.matches_request(request))
                && answer.body.matches(
                    matches.as_ref(),
                    *error == Some(true),
                    error_code.as_deref(),
                )
        });
        let last = self
            .answers
            .iter()
            .rev()
            .map(|(answer, _)| answer)
            .find(|answer| in_scope(answer));
        let (reason, answer) =
            if let Some(index) = found.filter(|&i| self.loss_at.is_none_or(|at| i < at)) {
                let (answer, _) = &self.answers[index];
                let failure = answer.failure(*within_ms);
                if let Some(reason) = failure {
                    (reason, Some(answer))
                } else {
                    if *for_last_call {
                        self.consume_one(index);
                    } else if let Some(request) = request {
                        self.consume_matching_requests(index, call, request);
                    } else {
                        self.consume(index + 1);
                    }
                    return Some(Ok(()));
                }
            } else if self.loss_at.take().is_some() {
                let missed = std::mem::take(&mut self.lost);
                (
                    format!(
                        "the scenario runner fell behind and {missed} station events were dropped; \
                 answers may have been missed, so `expect_reply` cannot be trusted"
                    ),
                    last,
                )
            } else if *for_last_call && let Some(answer) = last {
                (
                    format!(
                        "the reply to the matched {call} did not match: {}",
                        answer.body.summary()
                    ),
                    Some(answer),
                )
            } else if expired {
                let reason = match last {
                    Some(answer) => format!(
                        "no answer to {call} matched within {timeout_ms} ms; last answer: {}",
                        answer.body.summary()
                    ),
                    None => format!("no answer to {call} within {timeout_ms} ms"),
                };
                (reason, last)
            } else {
                return None;
            };
        Self::failure_evidence(step, answer, evidence);
        Some(Err(reason))
    }

    fn failure_evidence(
        step: &Action,
        answer: Option<&Answer>,
        evidence: &mut super::runner::Evidence,
    ) {
        let Action::ExpectReply {
            call,
            matches,
            request,
            error,
            error_code,
            within_ms,
            ..
        } = step
        else {
            return;
        };
        let mut expected = serde_json::Map::new();
        if let Some(pattern) = matches {
            expected.insert("match".to_owned(), redacted(pattern));
        }
        if let Some(pattern) = request {
            expected.insert("request".to_owned(), redacted(pattern));
        }
        if let Some(error) = error {
            expected.insert("error".to_owned(), Value::Bool(*error));
        }
        if let Some(code) = error_code {
            expected.insert("error_code".to_owned(), json!(code));
        }
        if let Some(ms) = within_ms {
            expected.insert("within_ms".to_owned(), json!(ms));
        }
        evidence.action = Some(call.clone());
        evidence.expected = Some(Value::Object(expected));
        evidence.actual = answer.map(|answer| answer.body.actual());
    }
}

impl Answer {
    fn matches_request(&self, pattern: &Value) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| json_subset(pattern, request))
    }

    fn failure(&self, within_ms: Option<u64>) -> Option<String> {
        let call = &self.call;
        if let Some(ms) = within_ms
            && self.elapsed > Duration::from_millis(ms)
        {
            return Some(format!(
                "answer to {call} took {} ms (expected within {ms} ms)",
                self.elapsed.as_nanos().div_ceil(1_000_000)
            ));
        }
        if let Body::Result {
            schema_error: Some(error),
            ..
        } = &self.body
        {
            return Some(format!(
                "the answer to {call} violates its response schema: {error}"
            ));
        }
        None
    }

    fn size(&self) -> usize {
        self.call.len()
            + match &self.body {
                Body::Result {
                    payload,
                    summary,
                    actual,
                    schema_error,
                } => {
                    payload.as_ref().map_or(0, |p| p.to_string().len())
                        + summary.len()
                        + actual.len()
                        + schema_error.as_ref().map_or(0, String::len)
                }
                Body::Error { code, description } => code.len() + description.len(),
            }
    }
}

impl Body {
    fn matches(&self, pattern: Option<&Value>, error: bool, error_code: Option<&str>) -> bool {
        match self {
            Self::Result { payload, .. } => {
                !error
                    && pattern.is_none_or(|pattern| {
                        payload
                            .as_ref()
                            .is_some_and(|payload| json_subset(pattern, payload))
                    })
            }
            Self::Error { code, .. } => error && error_code.is_none_or(|wanted| wanted == code),
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::Result { summary, .. } => format!("CALLRESULT {summary}"),
            Self::Error { code, description } => format!(
                "CALLERROR {}: {}",
                crate::text::escape_unsafe(code),
                crate::text::escape_unsafe(description),
            ),
        }
    }

    fn actual(&self) -> String {
        match self {
            Self::Result { actual, .. } => actual.clone(),
            Self::Error { code, description } => clip_json(&json!({
                "error": {"code": code, "description": description}
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::runner::Evidence;

    fn heartbeat_failure(first: &Value, delay_ms: i64) -> (String, String) {
        let scenario = Scenario::from_toml(
            r#"name = "two replies"
[[steps]]
action = "expect_reply"
call = "Heartbeat"
within_ms = 50
"#,
        )
        .unwrap();
        let mut replies = Replies::new(&scenario);
        let later = json!({"currentTime": "2026-01-01T00:00:01Z"});
        for (ms, id, direction, frame) in [
            (0, "a", Direction::Out, json!([2, "a", "Heartbeat", {}])),
            (delay_ms, "a", Direction::In, json!([3, "a", first])),
            (100, "b", Direction::Out, json!([2, "b", "Heartbeat", {}])),
            (101, "b", Direction::In, json!([3, "b", later])),
        ] {
            replies.record(
                &FrameRecord {
                    ts: DateTime::from_timestamp_millis(ms).unwrap(),
                    direction,
                    msg_id: Some(id.to_owned()),
                    action: Some("Heartbeat".to_owned()),
                    frame,
                },
                Protocol::V16,
            );
        }
        let mut evidence = Evidence::default();
        let reason = replies
            .verdict(&scenario.steps[0].action, None, false, &mut evidence)
            .unwrap()
            .unwrap_err();
        (reason, evidence.actual.unwrap())
    }

    #[test]
    fn a_late_reply_is_its_own_failure_evidence() {
        let first = json!({"currentTime": "2026-01-01T00:00:00Z"});
        let (reason, actual) = heartbeat_failure(&first, 75);
        assert!(reason.contains("took 75 ms"), "{reason}");
        assert_eq!(actual, json!({"result": first}).to_string());
    }

    #[test]
    fn a_schema_failure_shows_the_invalid_reply() {
        let first = json!({});
        let (reason, actual) = heartbeat_failure(&first, 1);
        assert!(reason.contains("violates its response schema"), "{reason}");
        assert_eq!(actual, json!({"result": first}).to_string());
    }
}
