use std::collections::{HashMap, VecDeque};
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
    wanted: HashMap<String, Wanted>,
    pending: VecDeque<Sent>,
    pending_bytes: usize,
    answers: VecDeque<(Answer, usize)>,
    bytes: usize,
    loss_at: Option<usize>,
    lost: u64,
}

#[derive(Default)]
struct Wanted {
    request: bool,
    result: bool,
}

struct Sent {
    id: String,
    call: String,
    at: DateTime<Utc>,
    request: Option<Value>,
    request_bytes: usize,
}

struct Answer {
    call: String,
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
            if let Action::ExpectReply {
                call,
                request,
                matches,
                ..
            } = &flat.step.action
            {
                let wanted = replies.wanted.entry(call.clone()).or_default();
                wanted.request |= request.is_some();
                wanted.result |= matches.is_some();
            }
        }
        replies
    }

    pub(super) fn record(&mut self, frame: &FrameRecord, protocol: Protocol) {
        if self.wanted.is_empty() {
            return;
        }
        let Some(id) = frame.msg_id.as_deref() else {
            return;
        };
        let kind = frame.frame.get(0).and_then(Value::as_u64);
        match (frame.direction, kind) {
            (Direction::Out, Some(2)) => {
                if let Some(call) = frame.frame.get(2).and_then(Value::as_str)
                    && let Some(wanted) = self.wanted.get(call)
                {
                    let request = if wanted.request {
                        frame.frame.get(3).cloned()
                    } else {
                        None
                    };
                    let request_bytes = request.as_ref().map_or(0, |p| p.to_string().len());
                    self.pending_bytes += request_bytes;
                    self.pending.push_back(Sent {
                        id: id.to_owned(),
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
            (Direction::In, Some(3 | 4)) => {
                self.record_answer(frame, protocol, id, kind == Some(3));
            }
            _ => {}
        }
    }

    fn record_answer(&mut self, frame: &FrameRecord, protocol: Protocol, id: &str, result: bool) {
        let Some(index) = self.pending.iter().rposition(|sent| sent.id == id) else {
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
            call: sent.call,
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
            let remove = index <= through && answer.call == call && answer.matches_request(request);
            index += 1;
            if remove {
                self.bytes -= bytes;
                consumed += 1;
            }
            !remove
        });
        self.loss_at = self.loss_at.map(|at| at.saturating_sub(consumed));
    }

    /// Returns a verdict when the first match, a gap in observations, or the deadline
    /// determines the result. Evidence is collected only for a failure.
    pub(super) fn verdict(
        &mut self,
        step: &Action,
        expired: bool,
        evidence: &mut super::runner::Evidence,
    ) -> Option<Result<(), String>> {
        let Action::ExpectReply {
            call,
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
        let found = self.answers.iter().position(|(answer, _)| {
            answer.call == *call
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
            .find(|answer| answer.call == *call);
        let (reason, answer) =
            if let Some(index) = found.filter(|&i| self.loss_at.is_none_or(|at| i < at)) {
                let (answer, _) = &self.answers[index];
                let failure = answer.failure(*within_ms);
                if let Some(reason) = failure {
                    (reason, last)
                } else {
                    if let Some(request) = request {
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
        Some(Err(reason))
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
