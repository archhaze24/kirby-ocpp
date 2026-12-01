//! Model Context Protocol over line-delimited JSON-RPC: the engine of `ctl mcp`. Each binary
//! supplies its tools ([`ToolSet`]); the engine checks the arguments against the tool's
//! fields, runs the API requests and answers in order of completion.
//!
//! Requests run in two lanes: [`Lane::Serial`] requests run one at a time in the order sent
//! (at most 32 queued), [`Lane::Parallel`] requests and event waits run beside them (at most 32
//! together). At the end of the input the event waits are aborted; the running requests and
//! the queued serial ones are answered first.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, Id, JoinSet};

use super::client::{Client, Request};
use super::request::Spec;
use super::{Fail, events, fetch, out};

const PROTOCOLS: &[&str] = &["2025-06-18", "2024-11-05"];
const MAX_LINE: usize = 16 * 1024 * 1024;
// The control API allows 16 streams. Leave room for API errors and in-flight handshakes.
const MAX_PENDING_WAITS: usize = 32;
const MAX_PENDING_CALLS: usize = 32;

/// The type of a tool argument: its JSON schema and its check.
#[derive(Debug, Clone, Copy)]
pub enum FieldKind {
    Text,
    /// An RFC 3339 timestamp.
    DateTime,
    Choice(&'static [&'static str]),
    /// An integer in the inclusive range.
    Integer(u32, u32),
    Object,
    /// A non-empty array of the listed event types.
    EventTypes(&'static [&'static str]),
    /// An event id: a string of 1 to 20 digits.
    EventId,
}

impl FieldKind {
    fn schema(self) -> Value {
        match self {
            Self::Text => json!({"type": "string"}),
            Self::DateTime => json!({"type": "string", "format": "date-time"}),
            Self::Choice(values) => json!({"type": "string", "enum": values}),
            Self::Integer(min, max) => json!({"type": "integer", "minimum": min, "maximum": max}),
            Self::Object => json!({"type": "object"}),
            Self::EventTypes(types) => json!({
                "type": "array",
                "items": {"type": "string", "enum": types},
                "minItems": 1
            }),
            Self::EventId => json!({"type": "string", "pattern": "^[0-9]{1,20}$"}),
        }
    }

    fn validate(self, value: &Value) -> Result<(), String> {
        let expected = match self {
            Self::Text if value.is_string() => return Ok(()),
            Self::Text => "a string",
            Self::DateTime
                if value
                    .as_str()
                    .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok()) =>
            {
                return Ok(());
            }
            Self::DateTime => "an RFC 3339 timestamp",
            Self::Choice(choices) if value.as_str().is_some_and(|s| choices.contains(&s)) => {
                return Ok(());
            }
            Self::Choice(choices) => return Err(format!("one of {}", choices.join(", "))),
            Self::Integer(min, max) => {
                if integer(value).is_some_and(|n| (min..=max).contains(&n)) {
                    return Ok(());
                }
                return Err(format!("an integer between {min} and {max}"));
            }
            Self::Object if value.is_object() => return Ok(()),
            Self::Object => "an object",
            Self::EventTypes(known)
                if value.as_array().is_some_and(|types| {
                    !types.is_empty()
                        && types
                            .iter()
                            .all(|ty| ty.as_str().is_some_and(|s| known.contains(&s)))
                }) =>
            {
                return Ok(());
            }
            Self::EventTypes(_) => "a non-empty array of event types",
            Self::EventId if value.as_str().and_then(event_id).is_some() => return Ok(()),
            Self::EventId => "an event id (a string of digits, such as next_cursor)",
        };
        Err(expected.to_owned())
    }
}

/// An event id: 1 to 20 ASCII digits that fit a `u64`.
fn event_id(text: &str) -> Option<u64> {
    (!text.is_empty() && text.len() <= 20 && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

// JSON Schema treats numbers with no fractional part as integers, including 1.0.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn integer(value: &Value) -> Option<u32> {
    let number = value.as_f64()?;
    ((0.0..=f64::from(u32::MAX)).contains(&number) && number.fract() == 0.0)
        .then_some(number as u32)
}

/// One argument of a tool.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub name: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    /// The `default` of the schema (integers only).
    pub default: Option<u32>,
}

impl Field {
    pub const fn new(name: &'static str, kind: FieldKind) -> Self {
        Self {
            name,
            kind,
            required: false,
            default: None,
        }
    }

    pub const fn text(name: &'static str) -> Self {
        Self::new(name, FieldKind::Text)
    }

    pub const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }

    pub const fn with_default(self, default: u32) -> Self {
        Self {
            default: Some(default),
            ..self
        }
    }
}

/// One tool: its name, texts, arguments and hints. `tool` is the binary's own key.
#[derive(Debug, Clone, Copy)]
pub struct ToolSpec<T> {
    pub tool: T,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub fields: &'static [Field],
    /// `readOnlyHint`: the tool changes nothing.
    pub read_only: bool,
    /// `destructiveHint`: the tool removes something.
    pub destructive: bool,
}

/// The tools of one binary.
pub trait ToolSet: Send + Sync + 'static {
    type Tool: Copy + Send + 'static;

    /// Every tool, in the order of `tools/list`.
    fn tools(&self) -> &'static [ToolSpec<Self::Tool>];

    /// Adds to the input schema of a tool what the fields cannot say (`not`, `if`).
    fn extend_schema(&self, _tool: Self::Tool, _input: &mut Value) {}

    /// Checks the arguments of a tool beyond each field on its own.
    fn check(&self, _tool: Self::Tool, _args: &Arguments) -> Result<(), String> {
        Ok(())
    }

    /// The request a call of the tool makes. `timeout` is the client's default deadline.
    fn operation(&self, tool: Self::Tool, args: Arguments, timeout: Duration) -> Operation;
}

impl<T: Copy> ToolSpec<T> {
    fn describe<S: ToolSet<Tool = T>>(&self, tools: &S) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for field in self.fields {
            let mut schema = field.kind.schema();
            if let Some(default) = field.default {
                schema["default"] = json!(default);
            }
            properties.insert(field.name.to_owned(), schema);
            if field.required {
                required.push(field.name);
            }
        }
        let mut input = json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        });
        tools.extend_schema(self.tool, &mut input);
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": input,
            "annotations": {"readOnlyHint": self.read_only, "destructiveHint": self.destructive}
        })
    }

    fn validate<S: ToolSet<Tool = T>>(
        &self,
        tools: &S,
        arguments: Map<String, Value>,
    ) -> Result<Arguments, String> {
        for field in self.fields {
            if let Some(value) = arguments.get(field.name) {
                field
                    .kind
                    .validate(value)
                    .map_err(|expected| format!("{} must be {expected}", field.name))?;
            } else if field.required {
                return Err(format!("missing required property {}", field.name));
            }
        }
        for name in arguments.keys() {
            if !self.fields.iter().any(|field| field.name == name) {
                return Err(format!("unknown property {name}"));
            }
        }
        let args = Arguments(arguments);
        tools.check(self.tool, &args)?;
        Ok(args)
    }
}

/// The checked arguments of a tool call.
#[derive(Debug)]
pub struct Arguments(Map<String, Value>);

impl Arguments {
    /// Arguments as given, unchecked (the engine checks them against the tool's fields).
    pub fn unchecked(arguments: Map<String, Value>) -> Self {
        Self(arguments)
    }

    pub fn value(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    /// Takes an argument out.
    pub fn take(&mut self, name: &str) -> Option<Value> {
        self.0.remove(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn string(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(Value::as_str)
    }

    /// A required text argument (checked to be present).
    pub fn required_text(&self, name: &str) -> &str {
        self.string(name).unwrap_or_default()
    }

    pub fn owned(&self, name: &str) -> Option<String> {
        self.string(name).map(str::to_owned)
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        self.0.get(name).and_then(integer)
    }

    /// An argument of kind [`FieldKind::EventId`].
    pub fn event_id(&self, name: &str) -> Option<u64> {
        self.string(name).and_then(event_id)
    }
}

/// How a request runs beside the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// One at a time, in the order sent.
    Serial,
    /// Beside everything else.
    Parallel,
}

/// What a tool call does.
#[derive(Debug)]
pub enum Operation {
    /// One request with its deadline.
    Fetch(Spec, Duration, Lane),
    /// Wait for the next matching event of the stream.
    Wait(EventWait),
}

/// Tells whether an event (its type and data) is the one waited for.
pub type Matcher = Box<dyn Fn(&str, &Value) -> bool + Send + Sync>;

/// A wait for the next matching event on the event stream.
pub struct EventWait {
    /// Path and query of the stream.
    pub path: String,
    /// Sent as `Last-Event-ID`: the wait also sees the events after this id.
    pub resume: Option<u64>,
    /// How long to wait for a match.
    pub timeout: Duration,
    pub matcher: Matcher,
    /// Answer `{"id","event","data","gap"}`; otherwise `{"event","data"}`.
    pub with_id: bool,
}

impl std::fmt::Debug for EventWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventWait")
            .field("path", &self.path)
            .field("resume", &self.resume)
            .field("timeout", &self.timeout)
            .field("with_id", &self.with_id)
            .finish_non_exhaustive()
    }
}

impl EventWait {
    async fn run(&self, client: &Client) -> Result<Value, Fail> {
        let resume = self.resume.map(|id| id.to_string());
        let headers: Vec<(&str, &str)> = resume
            .as_deref()
            .map(|id| ("Last-Event-ID", id))
            .into_iter()
            .collect();
        let request = Request {
            method: "GET",
            path: &self.path,
            body: None,
            headers: &headers,
        };
        let (head, mut body) = tokio::time::timeout(client.timeout, client.open(&request))
            .await
            .map_err(|_| Fail::Transport(client.timeout_error(client.timeout)))?
            .map_err(Fail::Transport)?;
        if head.status != 200 {
            let deadline = self.timeout + Duration::from_secs(10);
            let bytes = tokio::time::timeout(deadline, body.collect(1024 * 1024))
                .await
                .map_err(|_| Fail::Transport(client.timeout_error(deadline)))?
                .map_err(Fail::Transport)?;
            return Err(Fail::Api(head.status, bytes));
        }
        if !head.header("content-type").is_some_and(|value| {
            value
                .trim()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        }) {
            return Err(Fail::Transport(
                "the answer is not an event stream; is --url the control API?".to_owned(),
            ));
        }
        let mut parser = events::Parser::default();
        let mut gap = false;
        let read = async {
            while let Some(piece) = body.next().await.map_err(Fail::Transport)? {
                for event in parser.feed(&piece).map_err(Fail::Transport)? {
                    let Some(name) = event.name.as_deref() else {
                        continue;
                    };
                    if name == "resync" {
                        gap = true;
                    }
                    // Data that is no JSON is an error only for an event that is waited for.
                    let data = serde_json::from_str::<Value>(&event.data).ok();
                    if !(self.matcher)(name, data.as_ref().unwrap_or(&Value::Null)) {
                        continue;
                    }
                    let Some(data) = data else {
                        return Err(Fail::Transport(
                            "an event holds no JSON; is --url the control API?".to_owned(),
                        ));
                    };
                    let mut answer = json!({"event": name});
                    answer["data"] = data;
                    if self.with_id {
                        answer["id"] = event.id.map_or(Value::Null, Value::String);
                        answer["gap"] = Value::Bool(gap);
                    }
                    return Ok(answer);
                }
            }
            Err(Fail::Transport(
                "the event stream ended without an event".to_owned(),
            ))
        };
        tokio::time::timeout(self.timeout, read)
            .await
            .unwrap_or_else(|_| Ok(json!({"timed_out": true})))
    }
}

async fn execute(client: &Client, operation: Operation) -> Result<Value, Fail> {
    match operation {
        Operation::Fetch(spec, timeout, _) => {
            let reply = fetch(client, &spec, timeout).await?;
            let value: Value = serde_json::from_slice(&reply.body).map_err(|_| {
                Fail::Transport("the answer is not JSON; is --url the control API?".to_owned())
            })?;
            if value.is_object() || value.is_array() {
                Ok(value)
            } else {
                Err(Fail::Transport(
                    "the answer is not a JSON object or array".to_owned(),
                ))
            }
        }
        Operation::Wait(wait) => wait.run(client).await,
    }
}

fn tool_result(answer: Result<Value, Fail>, token: Option<&str>) -> Value {
    let (mut data, is_error) = match answer {
        Ok(data) => {
            let is_error = is_api_error(&data);
            (data, is_error)
        }
        Err(Fail::Api(status, bytes)) => (
            serde_json::from_slice(&bytes)
                .ok()
                .filter(is_api_error)
                .unwrap_or_else(|| transport_error(&format!("the API answered HTTP {status}"))),
            true,
        ),
        Err(Fail::Transport(message) | Fail::Usage(message)) => (transport_error(&message), true),
        Err(Fail::Pipe) => (transport_error(out::BROKEN_PIPE), true),
    };
    if let Some(token) = token {
        redact(&mut data, token);
    }
    let mut result = json!({
        "content": [{"type": "text", "text": data.to_string()}],
        "isError": is_error
    });
    if !is_error {
        result["structuredContent"] = if data.is_array() {
            Value::Object(Map::from_iter([("items".to_owned(), data)]))
        } else {
            data
        };
    }
    result
}

fn is_api_error(data: &Value) -> bool {
    data.get("error").is_some_and(|error| {
        error.get("code").is_some_and(Value::is_string)
            && error.get("message").is_some_and(Value::is_string)
    })
}

fn transport_error(message: &str) -> Value {
    json!({"error": {"code": "transport", "message": message}})
}

/// `text` with every occurrence of `token` replaced by `<redacted>`.
pub fn redacted_text(text: String, token: Option<&str>) -> String {
    match token {
        Some(token) if text.contains(token) => text.replace(token, "<redacted>"),
        _ => text,
    }
}

fn redact(value: &mut Value, token: &str) {
    match value {
        Value::String(text) if text.contains(token) => *text = text.replace(token, "<redacted>"),
        Value::Array(items) => {
            for item in items {
                redact(item, token);
            }
        }
        Value::Object(fields) => {
            if fields.keys().any(|key| key.contains(token)) {
                *fields = std::mem::take(fields)
                    .into_iter()
                    .map(|(key, value)| (key.replace(token, "<redacted>"), value))
                    .collect();
            }
            for item in fields.values_mut() {
                redact(item, token);
            }
        }
        _ => {}
    }
}

fn success(id: Value, result: Value) -> Value {
    let mut response = json!({"jsonrpc": "2.0"});
    response["id"] = id;
    response["result"] = result;
    response
}

fn error(id: Value, code: i32, message: &str) -> Value {
    let mut response = json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}});
    response["id"] = id;
    response
}

/// What `initialize` says about the server.
#[derive(Debug, Clone, Copy)]
pub struct ServerInfo {
    /// `serverInfo.name`, the program name.
    pub name: &'static str,
    pub version: &'static str,
    /// The `instructions` for the model.
    pub instructions: &'static str,
}

fn initialize(params: Option<&Value>, info: ServerInfo) -> Value {
    let version = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .filter(|version| PROTOCOLS.contains(version))
        .unwrap_or("2025-06-18");
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": info.name, "version": info.version},
        "instructions": info.instructions,
    })
}

fn tool_call<S: ToolSet>(
    tools: &S,
    params: Option<Value>,
    timeout: Duration,
) -> Result<Operation, String> {
    let Some(Value::Object(mut params)) = params else {
        return Err("expected an object".to_owned());
    };
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or("name must be a string")?;
    let tool = tools
        .tools()
        .iter()
        .find(|tool| tool.name == name)
        .ok_or_else(|| format!("unknown tool: {name}"))?;
    let arguments = match params.remove("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err("arguments must be an object".to_owned()),
    };
    tool.validate(tools, arguments)
        .map(|args| tools.operation(tool.tool, args, timeout))
}

enum Input {
    Message(Vec<u8>),
    TooLarge,
}

fn read_input(reader: &mut impl BufRead) -> io::Result<Option<Input>> {
    let mut line = Vec::new();
    let mut too_large = false;
    loop {
        let bytes = match reader.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let size = newline.unwrap_or(bytes.len());
        if !too_large {
            if line.len() + size > MAX_LINE + 1 {
                line.clear();
                too_large = true;
            } else {
                line.extend_from_slice(&bytes[..size]);
            }
        }
        if bytes.is_empty() || newline.is_some() {
            if newline.is_some() {
                reader.consume(size + 1);
            } else if !too_large && line.is_empty() {
                return Ok(None);
            }
            let content_len = line.len() - usize::from(line.last() == Some(&b'\r'));
            return Ok(Some(if too_large || content_len > MAX_LINE {
                Input::TooLarge
            } else {
                Input::Message(line)
            }));
        }
        reader.consume(size);
    }
}

fn stdin_messages() -> io::Result<mpsc::Receiver<io::Result<Input>>> {
    let (send, receive) = mpsc::channel(1);
    // A dedicated reader can block in a pipe read without blocking the runtime at shutdown.
    std::thread::Builder::new()
        .name("mcp-stdin".to_owned())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                match read_input(&mut stdin) {
                    Ok(Some(line)) => {
                        if send.blocking_send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = send.blocking_send(Err(error));
                        break;
                    }
                    _ => break,
                }
            }
        })?;
    Ok(receive)
}

struct InFlight {
    id: Value,
    abort: AbortHandle,
    /// An event wait, which the end of the input aborts.
    wait: bool,
}

struct Session<S> {
    client: Arc<Client>,
    tools: S,
    info: ServerInfo,
    tasks: JoinSet<Result<Value, Fail>>,
    active: HashMap<Id, InFlight>,
    serial: Option<Id>,
    queued: VecDeque<(Value, Operation)>,
}

impl<S: ToolSet> Session<S> {
    fn message(&mut self, input: Input) -> Option<Value> {
        let Input::Message(bytes) = input else {
            return Some(error(Value::Null, -32700, "message too large"));
        };
        let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
            return Some(error(Value::Null, -32700, "parse error"));
        };
        if message.is_array() {
            return Some(error(Value::Null, -32600, "batches are not supported"));
        }
        let Value::Object(mut message) = message else {
            return Some(error(Value::Null, -32600, "invalid request"));
        };
        let id = message.remove("id");
        let method = message.remove("method");
        let method = method.as_ref().and_then(Value::as_str);
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || id
                .as_ref()
                .is_some_and(|id| !(id.is_string() || id.is_number() || id.is_null()))
            || method.is_none()
        {
            return Some(error(Value::Null, -32600, "invalid request"));
        }
        let params = message.remove("params");
        let method = method.unwrap_or_default();
        let Some(id) = id else {
            if method == "notifications/cancelled"
                && let Some(id) = params.as_ref().and_then(|params| params.get("requestId"))
            {
                self.cancel(id);
            }
            return None;
        };
        match method {
            "initialize" => Some(success(id, initialize(params.as_ref(), self.info))),
            "ping" => Some(success(id, json!({}))),
            "tools/list" => Some(success(
                id,
                json!({
                    "tools": self
                        .tools
                        .tools()
                        .iter()
                        .map(|tool| tool.describe(&self.tools))
                        .collect::<Vec<_>>()
                }),
            )),
            "tools/call" => match tool_call(&self.tools, params, self.client.timeout) {
                Ok(operation) => self.start(id, operation),
                Err(reason) => Some(error(id, -32602, &format!("invalid params: {reason}"))),
            },
            _ => Some(error(id, -32601, &format!("method not found: {method}"))),
        }
    }

    fn start(&mut self, id: Value, operation: Operation) -> Option<Value> {
        match &operation {
            Operation::Fetch(_, _, Lane::Serial) => {
                if self.serial.is_some() {
                    if self.queued.len() >= MAX_PENDING_CALLS {
                        return Some(error(id, -32603, "too many pending tool calls"));
                    }
                    self.queued.push_back((id, operation));
                    return None;
                }
            }
            Operation::Wait(_) | Operation::Fetch(_, _, Lane::Parallel) => {
                let parallel = self.tasks.len() - usize::from(self.serial.is_some());
                if parallel >= MAX_PENDING_WAITS {
                    let message = if matches!(operation, Operation::Wait(_)) {
                        "too many pending event waits"
                    } else {
                        "too many pending tool calls"
                    };
                    return Some(error(id, -32603, message));
                }
            }
        }
        self.spawn(id, operation);
        None
    }

    fn spawn(&mut self, id: Value, operation: Operation) {
        let serial = matches!(operation, Operation::Fetch(_, _, Lane::Serial));
        let wait = matches!(operation, Operation::Wait(_));
        let client = Arc::clone(&self.client);
        let abort = self
            .tasks
            .spawn(async move { execute(&client, operation).await });
        let task = abort.id();
        if serial {
            self.serial = Some(task);
        }
        self.active.insert(task, InFlight { id, abort, wait });
    }

    fn cancel(&mut self, id: &Value) {
        let task = self
            .active
            .iter()
            .find_map(|(&task, flight)| (flight.id == *id).then_some(task));
        if let Some(flight) = task.and_then(|task| self.active.remove(&task)) {
            flight.abort.abort();
        } else if let Some(index) = self.queued.iter().position(|(queued, _)| queued == id) {
            self.queued.remove(index);
        }
    }

    /// Aborts the event waits; the requests (bounded by their deadline) are answered.
    fn abort_waits(&mut self) {
        self.active.retain(|_, flight| {
            if flight.wait {
                flight.abort.abort();
            }
            !flight.wait
        });
    }

    fn finish(
        &mut self,
        done: Result<(Id, Result<Value, Fail>), tokio::task::JoinError>,
        token: Option<&str>,
    ) -> Option<Value> {
        let task = match &done {
            Ok((task, _)) => *task,
            Err(error) => error.id(),
        };
        let flight = self.active.remove(&task);
        // A cancelled call still owns the serial slot until its task has stopped.
        if self.serial == Some(task) {
            self.serial = None;
            if let Some((id, operation)) = self.queued.pop_front() {
                self.spawn(id, operation);
            }
        }
        let id = flight?.id;
        Some(match done {
            Ok((_, answer)) => success(id, tool_result(answer, token)),
            Err(_) => error(id, -32603, "internal error"),
        })
    }
}

/// Serves `tools` on standard input and output until the input ends and every serial request
/// has finished. `token` is removed from every answer.
pub async fn serve<S: ToolSet>(
    client: Client,
    token: Option<&str>,
    info: ServerInfo,
    tools: S,
) -> Result<u8, Fail> {
    let mut messages = stdin_messages().map_err(|error| Fail::Transport(error.to_string()))?;
    let mut session = Session {
        client: Arc::new(client),
        tools,
        info,
        tasks: JoinSet::new(),
        active: HashMap::new(),
        serial: None,
        queued: VecDeque::new(),
    };
    let mut eof = false;
    while !eof || !session.tasks.is_empty() {
        let response = tokio::select! {
            line = messages.recv(), if !eof => {
                if let Some(line) = line {
                    session.message(line.map_err(|error| Fail::Transport(error.to_string()))?)
                } else {
                    eof = true;
                    session.abort_waits();
                    None
                }
            }
            Some(done) = session.tasks.join_next_with_id(), if !session.tasks.is_empty() => {
                session.finish(done, token)
            }
        };
        if let Some(mut response) = response {
            if let Some(token) = token {
                // The tool data was sanitized before serialization into the text content.
                // Redact reflected request data, such as method names in errors, too.
                if let Some(error) = response.get_mut("error") {
                    redact(error, token);
                }
            }
            let mut line = out::escape_json_text(&response.to_string());
            line.push('\n');
            out::write_stdout(line.as_bytes()).map_err(Fail::output)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn event_ids_are_digit_strings_that_fit() {
        let kind = FieldKind::EventId;
        assert!(kind.validate(&json!("0")).is_ok());
        assert!(kind.validate(&json!("18446744073709551615")).is_ok());
        for bad in [
            json!(""),
            json!("x"),
            json!("1 "),
            json!("-1"),
            json!(12),
            json!("18446744073709551616"),
            json!("000000000000000000001"),
        ] {
            assert!(kind.validate(&bad).is_err(), "{bad}");
        }
        assert_eq!(
            kind.schema(),
            json!({"type": "string", "pattern": "^[0-9]{1,20}$"})
        );
    }

    #[test]
    fn integer_defaults_go_into_the_schema() {
        struct One;
        impl ToolSet for One {
            type Tool = ();
            fn tools(&self) -> &'static [ToolSpec<()>] {
                &[]
            }
            fn operation(&self, (): (), _: Arguments, _: Duration) -> Operation {
                unreachable!()
            }
        }
        const FIELDS: &[Field] =
            &[Field::new("timeout_ms", FieldKind::Integer(1, 9)).with_default(5)];
        let spec = ToolSpec {
            tool: (),
            name: "t",
            title: "T",
            description: "d",
            fields: FIELDS,
            read_only: true,
            destructive: false,
        };
        let tool = spec.describe(&One);
        assert_eq!(
            tool["inputSchema"]["properties"]["timeout_ms"],
            json!({"type": "integer", "minimum": 1, "maximum": 9, "default": 5})
        );
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }

    /// Serves one SSE answer with `body` and returns the request head.
    async fn stream_once(body: &'static str) -> (Client, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let head = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
                body.len()
            );
            socket.write_all(answer.as_bytes()).await.unwrap();
            // Keep the stream open: the wait must end on its match or its timeout.
            let _ = socket.read(&mut byte).await;
            String::from_utf8_lossy(&head).into_owned()
        });
        (crate::ctl::client::tests::local_client(port), head)
    }

    fn wait(resume: Option<u64>, with_id: bool, wanted: &'static str) -> EventWait {
        EventWait {
            path: "/v1/events".to_owned(),
            resume,
            timeout: Duration::from_secs(5),
            matcher: Box::new(move |name, data| name == wanted && data["n"] != 1),
            with_id,
        }
    }

    #[tokio::test]
    async fn a_wait_resumes_skips_and_reports_a_resync_as_a_gap() {
        let body = "id: 7\nevent: resync\ndata: {\"type\":\"resync\"}\n\n\
                    id: 8\nevent: frame\ndata: {\"n\":1}\n\n\
                    id: 9\nevent: log\ndata: not json\n\n\
                    id: 10\nevent: frame\ndata: {\"n\":2}\n\n";
        let (client, head) = stream_once(body).await;
        let answer = wait(Some(6), true, "frame").run(&client).await.unwrap();
        assert_eq!(
            answer,
            json!({"id": "10", "event": "frame", "data": {"n": 2}, "gap": true})
        );
        let head = head.await.unwrap();
        assert!(head.contains("\r\nLast-Event-ID: 6\r\n"), "{head}");
    }

    #[tokio::test]
    async fn a_bare_wait_has_no_id_and_times_out_quietly() {
        let (client, head) = stream_once("id: 1\nevent: frame\ndata: {\"n\":2}\n\n").await;
        let answer = wait(None, false, "frame").run(&client).await.unwrap();
        assert_eq!(answer, json!({"event": "frame", "data": {"n": 2}}));
        let head = head.await.unwrap().to_ascii_lowercase();
        assert!(!head.contains("last-event-id"), "{head}");
        let (client, _head) = stream_once("id: 1\nevent: frame\ndata: {\"n\":1}\n\n").await;
        let mut quick = wait(None, true, "frame");
        quick.timeout = Duration::from_millis(200);
        assert_eq!(
            quick.run(&client).await.unwrap(),
            json!({"timed_out": true})
        );
    }

    #[tokio::test]
    async fn a_waited_event_without_json_is_an_error() {
        let (client, _head) = stream_once("id: 1\nevent: frame\ndata: oops\n\n").await;
        let mut any = wait(None, true, "frame");
        any.matcher = Box::new(|name, _| name == "frame");
        assert!(matches!(any.run(&client).await, Err(Fail::Transport(_))));
    }
}
