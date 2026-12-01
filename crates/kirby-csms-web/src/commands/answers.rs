//! Turns the answer of `POST /v1/stations/{id}/calls` into what the answers panel shows: an
//! outcome, the station's own words and the raw envelope behind a toggle. Pure logic.

use serde_json::Value;

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The station answered with a CALLRESULT.
    Result,
    /// The station answered with a CALLERROR.
    CallError,
    /// The station did not answer in time.
    Timeout,
    /// The API did not deliver the call.
    Refused,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Result => "Answered",
            Kind::CallError => "Call error",
            Kind::Timeout => "Timeout",
            Kind::Refused => "Not sent",
        }
    }

    /// The chip class that colors the outcome.
    pub fn chip(self) -> &'static str {
        match self {
            Kind::Result => "chip-ok",
            Kind::CallError | Kind::Refused => "chip-bad",
            Kind::Timeout => "chip-busy",
        }
    }
}

/// One answer, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct AnswerView {
    pub kind: Kind,
    /// The `status` of the station's payload (`Accepted`, `Rejected`, ...), when it has one.
    pub status: Option<String>,
    /// One line in words: the error, or why nothing came back.
    pub headline: Option<String>,
    /// The station's payload (or the error details) as pretty JSON.
    pub payload: Option<String>,
    /// The whole envelope as the API sent it.
    pub raw: String,
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

/// The text of an `error` such as `CALLERROR NotImplemented: unknown action`, without the
/// `CALLERROR <code>: ` lead.
fn description_of(error: &str, code: &str) -> String {
    let rest = error.strip_prefix("CALLERROR ").unwrap_or(error);
    let rest = rest.strip_prefix(code).unwrap_or(rest);
    rest.strip_prefix(':').unwrap_or(rest).trim().to_owned()
}

/// The one-line summary of an answer whose `statusInfo` has a reason code: `Rejected
/// (NotEnabled): the station is ...`. `None` without a reason code.
fn reason_line(result: &Value) -> Option<String> {
    let info = &result["statusInfo"];
    let code = info["reasonCode"].as_str().filter(|c| !c.is_empty())?;
    let status = result["status"].as_str().unwrap_or("Answered");
    let mut line = format!("{status} ({code})");
    if let Some(more) = info["additionalInfo"].as_str().filter(|t| !t.is_empty()) {
        line.push_str(": ");
        line.push_str(more);
    }
    Some(line)
}

/// A `200` answer of the calls endpoint.
pub fn from_envelope(text: &str) -> AnswerView {
    let envelope: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let raw = if envelope.is_null() {
        text.to_owned()
    } else {
        pretty(&envelope)
    };
    let kind = match envelope["outcome"].as_str() {
        Some("call_error") => Kind::CallError,
        Some("timeout") => Kind::Timeout,
        _ => Kind::Result,
    };
    let mut view = AnswerView {
        kind,
        status: None,
        headline: None,
        payload: None,
        raw,
    };
    match kind {
        Kind::Result => {
            let result = &envelope["result"];
            view.status = result["status"].as_str().map(str::to_owned);
            view.headline = reason_line(result);
            view.payload = if envelope.is_null() {
                None
            } else {
                Some(pretty(result))
            };
        }
        Kind::CallError => {
            let code = envelope["code"].as_str().unwrap_or("Error");
            let description = description_of(envelope["error"].as_str().unwrap_or_default(), code);
            view.headline = Some(if description.is_empty() {
                code.to_owned()
            } else {
                format!("{code}: {description}")
            });
            view.payload = present(&envelope["details"]).then(|| pretty(&envelope["details"]));
        }
        Kind::Timeout => {
            view.headline = Some("The station did not answer before the timeout.".to_owned());
        }
        Kind::Refused => {}
    }
    view
}

/// An error answer of the API: the call was not delivered.
pub fn from_refusal(code: &str, message: &str) -> AnswerView {
    let headline = match code {
        "station_not_connected" => "The station is offline.".to_owned(),
        "unknown_station" | "not_found" => "The station is not known.".to_owned(),
        _ if message.is_empty() => code.to_owned(),
        _ => crate::ui::sentence_case(message),
    };
    AnswerView {
        kind: Kind::Refused,
        status: None,
        headline: Some(headline),
        payload: None,
        raw: if code.is_empty() {
            message.to_owned()
        } else {
            format!("{code}: {message}")
        },
    }
}

/// The chip class of a payload `status`: accepted-like words are green, refusals red.
pub fn status_chip(status: &str) -> &'static str {
    match status {
        "Accepted" | "Scheduled" | "Unlocked" | "Rebooting" | "Available" => "chip-ok",
        "Rejected" | "Failed" | "UnlockFailed" | "Unknown" | "Invalid" | "NotSupported"
        | "VersionMismatch" | "Occupied" => "chip-bad",
        _ => "chip-info",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_shows_the_payload_and_its_status() {
        let view = from_envelope(
            r#"{"ok":true,"outcome":"result","result":{"status":"Accepted","extra":1}}"#,
        );
        assert_eq!(view.kind, Kind::Result);
        assert_eq!(view.status.as_deref(), Some("Accepted"));
        assert_eq!(view.headline, None);
        let payload = view.payload.expect("payload");
        assert!(payload.contains("\"extra\": 1"));
        assert!(!payload.contains("outcome"));
        assert!(view.raw.contains("\"outcome\": \"result\""));
    }

    /// A refusal gets the one line the terminal UI shows: status, reason code and the
    /// station's words.
    #[test]
    fn a_refusal_reads_as_one_line_with_its_reason() {
        let view = from_envelope(
            r#"{"ok":true,"outcome":"result","result":{"status":"Rejected","statusInfo":{"reasonCode":"NotEnabled","additionalInfo":"the station is not a battery swap station now"}}}"#,
        );
        assert_eq!(view.status.as_deref(), Some("Rejected"));
        assert_eq!(
            view.headline.as_deref(),
            Some("Rejected (NotEnabled): the station is not a battery swap station now")
        );
        let view = from_envelope(
            r#"{"ok":true,"outcome":"result","result":{"status":"Rejected","statusInfo":{"reasonCode":"Busy"}}}"#,
        );
        assert_eq!(view.headline.as_deref(), Some("Rejected (Busy)"));
        // A status without a reason says it all in its chip.
        let view =
            from_envelope(r#"{"ok":true,"outcome":"result","result":{"status":"Rejected"}}"#);
        assert_eq!(view.headline, None);
    }

    #[test]
    fn a_call_error_shows_code_and_description() {
        let view = from_envelope(
            r#"{"ok":false,"outcome":"call_error","code":"NotImplemented","error":"CALLERROR NotImplemented: no such action","details":{}}"#,
        );
        assert_eq!(view.kind, Kind::CallError);
        assert_eq!(
            view.headline.as_deref(),
            Some("NotImplemented: no such action")
        );
        assert_eq!(view.payload, None);
        let with_details = from_envelope(
            r#"{"outcome":"call_error","code":"FormationViolation","error":"CALLERROR FormationViolation: bad","details":{"path":"/x"}}"#,
        );
        assert!(with_details.payload.expect("details").contains("/x"));
    }

    #[test]
    fn a_call_error_without_a_description_shows_the_code() {
        let view = from_envelope(
            r#"{"outcome":"call_error","code":"InternalError","error":"CALLERROR InternalError: "}"#,
        );
        assert_eq!(view.headline.as_deref(), Some("InternalError"));
    }

    #[test]
    fn a_timeout_says_so() {
        let view = from_envelope(r#"{"ok":false,"outcome":"timeout","error":"timed out"}"#);
        assert_eq!(view.kind, Kind::Timeout);
        assert_eq!(
            view.headline.as_deref(),
            Some("The station did not answer before the timeout.")
        );
    }

    #[test]
    fn a_refused_call_to_an_offline_station_says_offline() {
        let view = from_refusal("station_not_connected", "station CP-1 is not connected");
        assert_eq!(view.kind, Kind::Refused);
        assert_eq!(view.headline.as_deref(), Some("The station is offline."));
        assert_eq!(
            view.raw,
            "station_not_connected: station CP-1 is not connected"
        );
        let other = from_refusal("bad_request", "needs a string field `action`");
        assert_eq!(
            other.headline.as_deref(),
            Some("Needs a string field `action`")
        );
    }

    #[test]
    fn an_answer_that_is_not_json_is_kept_as_text() {
        let view = from_envelope("oops");
        assert_eq!(view.kind, Kind::Result);
        assert_eq!(view.raw, "oops");
        assert_eq!(view.payload, None);
    }

    #[test]
    fn statuses_get_a_color() {
        assert_eq!(status_chip("Accepted"), "chip-ok");
        assert_eq!(status_chip("Rejected"), "chip-bad");
        assert_eq!(status_chip("Pending"), "chip-info");
    }
}
