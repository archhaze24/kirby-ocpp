//! The `/v1` shapes the UI reads, the fetch helpers and the event stream over `fetch`
//! (`EventSource` cannot send an `Authorization` header). Unknown fields are ignored, as the
//! API contract asks.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortSignal, Headers, ReadableStreamDefaultReader, RequestInit, Response};

// ---- shapes ---------------------------------------------------------------------------------

/// A station of `GET /v1/stations`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Station {
    pub id: String,
    /// `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`.
    pub protocol: String,
    pub connected: bool,
    /// `Accepted`, `Pending` or `Rejected` from the last BootNotification, `None` before it.
    pub registration: Option<String>,
    pub url: String,
    pub evse_count: u64,
    pub active_transactions: u64,
}

/// `GET /v1/stations/{id}`: the station object and its full live state; the page reads the state
/// (the station object is the one the list already holds).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StationDetail {
    pub state: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StationList {
    pub stations: Vec<Station>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Health {
    pub version: String,
}

/// The answer of `POST /v1/stations/{id}/steps`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct StepAnswer {
    pub ok: bool,
    pub step: StepReport,
    /// What a passed step answered (the URL of `web_payment_url`, ...); null when none.
    pub answer: Value,
}

/// The step entry of a run report: status, timing, message and failure evidence.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct StepReport {
    pub name: String,
    pub label: String,
    pub action: String,
    /// `passed`, `failed` or `skipped`.
    pub status: String,
    /// Why a step failed.
    pub reason: Option<String>,
    pub duration_ms: u64,
    pub params: Option<Value>,
    pub expected: Option<Value>,
    pub actual: Option<String>,
}

/// `GET /v1/stations/{id}/log`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LogPage {
    pub entries: Vec<RawEntry>,
    pub next_cursor: Option<String>,
    pub gap: bool,
    /// The id of the station's newest entry when the page was read.
    pub latest: Option<String>,
}

/// One entry of the event ring: its id, the event name and the event object.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RawEntry {
    pub id: String,
    pub event: String,
    pub data: Value,
}

/// One server-sent event.
#[derive(Debug, Clone, Default)]
pub struct SseEvent {
    pub id: Option<String>,
    pub event: String,
    pub data: String,
}

// ---- transport ------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// `401`: the API wants a token (or the one given is wrong).
    Unauthorized,
    /// Any other error status, with the API's `error.code` and `error.message` when present.
    Http {
        status: u16,
        code: String,
        message: String,
    },
    /// The request did not reach the server or the answer was unusable.
    Network(String),
}

impl ApiError {
    /// A sentence for the person at the screen: what happened and, where it helps, what to do.
    pub fn explain(&self) -> String {
        match self {
            Self::Unauthorized => "The API token is missing or wrong.".to_owned(),
            Self::Http {
                status,
                code,
                message,
            } => match code.as_str() {
                "station_busy" => {
                    "Another step is still running on this station. Wait until it finishes."
                        .to_owned()
                }
                "unknown_station" => {
                    "The server does not know this station. It may have stopped.".to_owned()
                }
                "forbidden" => {
                    "The server refused this request: open the page from the address that kirby-ocpp printed, or pass the API token."
                        .to_owned()
                }
                "too_many_streams" => {
                    "The server already serves 16 live streams. Close another tab and reload."
                        .to_owned()
                }
                _ if message.is_empty() => format!("The server answered {status}."),
                _ => sentence(message),
            },
            Self::Network(text) => format!("The server cannot be reached ({text})."),
        }
    }
}

/// `text` with a capital first letter and a final full stop.
fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.explain())
    }
}

fn js_text(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(value, &JsValue::from_str("message"))
                .ok()
                .and_then(|message| message.as_string())
        })
        .unwrap_or_else(|| "request failed".to_owned())
}

fn headers(token: Option<&str>, accept: &str, extra: &[(&str, &str)]) -> Result<Headers, ApiError> {
    let map = Headers::new().map_err(|e| ApiError::Network(js_text(&e)))?;
    let set = |name: &str, value: &str| {
        map.set(name, value)
            .map_err(|e| ApiError::Network(js_text(&e)))
    };
    set("Accept", accept)?;
    if let Some(token) = token {
        set("Authorization", &format!("Bearer {token}"))?;
    }
    for (name, value) in extra {
        set(name, value)?;
    }
    Ok(map)
}

async fn fetch(
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
    accept: &str,
    extra: &[(&str, &str)],
    signal: Option<&AbortSignal>,
) -> Result<Response, ApiError> {
    let window = web_sys::window().ok_or_else(|| ApiError::Network("no window".to_owned()))?;
    let init = RequestInit::new();
    init.set_method(method);
    init.set_headers(&JsValue::from(headers(token, accept, extra)?));
    if let Some(body) = body {
        init.set_body(&JsValue::from_str(body));
    }
    if let Some(signal) = signal {
        init.set_signal(Some(signal));
    }
    let response = JsFuture::from(window.fetch_with_str_and_init(path, &init))
        .await
        .map_err(|e| ApiError::Network(js_text(&e)))?;
    response
        .dyn_into::<Response>()
        .map_err(|_| ApiError::Network("not a response".to_owned()))
}

/// The error of a non-2xx answer; the body is the API's error object when it is one.
async fn error_of(response: &Response) -> ApiError {
    let status = response.status();
    if status == 401 {
        return ApiError::Unauthorized;
    }
    let text = match response.text() {
        Ok(promise) => JsFuture::from(promise)
            .await
            .ok()
            .and_then(|text| text.as_string())
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let text_of = |key: &str| parsed["error"][key].as_str().unwrap_or_default().to_owned();
    ApiError::Http {
        status,
        code: text_of("code"),
        message: text_of("message"),
    }
}

/// One request; returns the body text of a 2xx answer.
pub async fn request(
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
) -> Result<String, ApiError> {
    let extra: &[(&str, &str)] = if body.is_some() {
        &[("Content-Type", "application/json")]
    } else {
        &[]
    };
    let response = fetch(method, path, body, token, "application/json", extra, None).await?;
    if !response.ok() {
        return Err(error_of(&response).await);
    }
    let text = response
        .text()
        .map_err(|e| ApiError::Network(js_text(&e)))?;
    JsFuture::from(text)
        .await
        .map_err(|e| ApiError::Network(js_text(&e)))?
        .as_string()
        .ok_or_else(|| ApiError::Network("the answer is not text".to_owned()))
}

/// A request whose answer is JSON of type `T`.
pub async fn request_json<T: for<'de> Deserialize<'de>>(
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
) -> Result<T, ApiError> {
    let text = request(method, path, body, token).await?;
    serde_json::from_str(&text).map_err(|e| ApiError::Network(format!("unexpected answer: {e}")))
}

/// Percent-encodes `text` for a path segment or a query value.
pub fn encode(text: &str) -> String {
    String::from(js_sys::encode_uri_component(text))
}

// ---- event stream ---------------------------------------------------------------------------

/// Reads `/v1/events` until the stream ends or the request fails. `last_id` resumes after that
/// event id; `on_event` is told of every message.
pub async fn stream_events(
    token: Option<&str>,
    last_id: Option<&str>,
    signal: &AbortSignal,
    mut on_event: impl FnMut(SseEvent),
    mut on_open: impl FnMut(),
) -> Result<(), ApiError> {
    let extra: Vec<(&str, &str)> = last_id
        .map(|id| ("Last-Event-ID", id))
        .into_iter()
        .collect();
    let response = fetch(
        "GET",
        "/v1/events",
        None,
        token,
        "text/event-stream",
        &extra,
        Some(signal),
    )
    .await?;
    if !response.ok() {
        return Err(error_of(&response).await);
    }
    let body = response
        .body()
        .ok_or_else(|| ApiError::Network("no response body".to_owned()))?;
    let reader: ReadableStreamDefaultReader = body
        .get_reader()
        .dyn_into()
        .map_err(|_| ApiError::Network("no stream reader".to_owned()))?;
    on_open();
    let mut parser = SseParser::default();
    loop {
        let chunk = JsFuture::from(reader.read())
            .await
            .map_err(|e| ApiError::Network(js_text(&e)))?;
        let done = js_sys::Reflect::get(&chunk, &JsValue::from_str("done"))
            .ok()
            .and_then(|done| done.as_bool())
            .unwrap_or(true);
        if done {
            return Ok(());
        }
        let value = js_sys::Reflect::get(&chunk, &JsValue::from_str("value"))
            .map_err(|e| ApiError::Network(js_text(&e)))?;
        let bytes = js_sys::Uint8Array::new(&value).to_vec();
        for event in parser.feed(&bytes) {
            on_event(event);
        }
    }
}

/// Splits the byte stream into SSE messages. Lines are decoded one at a time, so a multi-byte
/// character cut by a chunk boundary stays whole.
#[derive(Debug, Default)]
pub struct SseParser {
    pending: Vec<u8>,
    current: SseEvent,
    has_data: bool,
}

impl SseParser {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if let Some(event) = self.line(line) {
                events.push(event);
            }
        }
        events
    }

    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            let event = std::mem::take(&mut self.current);
            let has_data = std::mem::take(&mut self.has_data);
            return (has_data || !event.event.is_empty()).then_some(event);
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "id" => self.current.id = Some(value.to_owned()),
            "event" => value.clone_into(&mut self.current.event),
            "data" => {
                if self.has_data {
                    self.current.data.push('\n');
                }
                self.current.data.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parser_joins_chunks_and_skips_keep_alives() {
        let mut parser = SseParser::default();
        assert!(parser.feed(b": keep-alive\n\nid: 7\nevent: fr").is_empty());
        let events = parser.feed("ame\ndata: {\"a\":\"é\"}\n\n".as_bytes());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id.as_deref(), Some("7"));
        assert_eq!(events[0].event, "frame");
        assert_eq!(events[0].data, "{\"a\":\"é\"}");
    }

    #[test]
    fn a_multibyte_character_cut_by_a_chunk_stays_whole() {
        let bytes = "data: é\n\n".as_bytes();
        let mut parser = SseParser::default();
        assert!(parser.feed(&bytes[..7]).is_empty());
        let events = parser.feed(&bytes[7..]);
        assert_eq!(events[0].data, "é");
    }

    #[test]
    fn errors_read_as_sentences() {
        let busy = ApiError::Http {
            status: 409,
            code: "station_busy".to_owned(),
            message: "a step is already running on CP-1".to_owned(),
        };
        assert!(busy.explain().starts_with("Another step is still running"));
        let bad = ApiError::Http {
            status: 400,
            code: "bad_request".to_owned(),
            message: "step 1: action `plug`: missing field `connector`".to_owned(),
        };
        assert_eq!(
            bad.explain(),
            "Step 1: action `plug`: missing field `connector`."
        );
        let empty = ApiError::Http {
            status: 500,
            code: String::new(),
            message: String::new(),
        };
        assert_eq!(empty.explain(), "The server answered 500.");
        assert!(ApiError::Unauthorized.explain().contains("token"));
        assert!(
            ApiError::Network("Failed to fetch".to_owned())
                .explain()
                .contains("cannot be reached")
        );
    }
}
