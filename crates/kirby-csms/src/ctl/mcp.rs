//! Model Context Protocol over line-delimited JSON-RPC.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, Id, JoinSet};

use super::client::{Client, Request};
use super::requests::{self, FaultInput, HistoryFilter, Kind, Spec, TransactionFilter};
use super::{Fail, call_deadline, events, fetch, out};

const PROTOCOLS: &[&str] = &["2025-06-18", "2024-11-05"];
const INSTRUCTIONS: &str = "Tools of a running kirby-csms, an OCPP 1.6J, 2.0.1 and 2.1 central system for testing charge points. Station ids are charge point ids. Use list_actions before send_call to learn the payload fields of an action for the station's protocol.";
const MAX_LINE: usize = 16 * 1024 * 1024;
// The control API allows 16 streams. Leave room for API errors and in-flight handshakes.
const MAX_PENDING_WAITS: usize = 32;
const MAX_PENDING_CALLS: usize = 32;
const DEFAULT_WAIT_MS: u32 = 30_000;
const OCPP_PROTOCOLS: &[&str] = &["ocpp1.6", "ocpp2.0.1", "ocpp2.1"];
const EVENT_TYPES: &[&str] = &[
    "connected",
    "disconnected",
    "frame",
    "state",
    "malformed",
    "forgotten",
    "auth_failed",
    "upstream_failed",
];

#[derive(Clone, Copy)]
enum FieldKind {
    Text,
    DateTime,
    Choice(&'static [&'static str]),
    Integer(u32, u32),
    Object,
    EventTypes,
}

impl FieldKind {
    fn schema(self) -> Value {
        match self {
            Self::Text => json!({"type": "string"}),
            Self::DateTime => json!({"type": "string", "format": "date-time"}),
            Self::Choice(values) => json!({"type": "string", "enum": values}),
            Self::Integer(min, max) => json!({"type": "integer", "minimum": min, "maximum": max}),
            Self::Object => json!({"type": "object"}),
            Self::EventTypes => json!({
                "type": "array",
                "items": {"type": "string", "enum": EVENT_TYPES},
                "minItems": 1
            }),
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
            Self::EventTypes
                if value.as_array().is_some_and(|types| {
                    !types.is_empty()
                        && types
                            .iter()
                            .all(|ty| ty.as_str().is_some_and(|s| EVENT_TYPES.contains(&s)))
                }) =>
            {
                return Ok(());
            }
            Self::EventTypes => "a non-empty array of event types",
        };
        Err(expected.to_owned())
    }
}

// JSON Schema treats numbers with no fractional part as integers, including 1.0.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn integer(value: &Value) -> Option<u32> {
    let number = value.as_f64()?;
    ((0.0..=f64::from(u32::MAX)).contains(&number) && number.fract() == 0.0)
        .then_some(number as u32)
}

#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    kind: FieldKind,
    required: bool,
}

impl Field {
    const fn new(name: &'static str, kind: FieldKind) -> Self {
        Self {
            name,
            kind,
            required: false,
        }
    }

    const fn text(name: &'static str) -> Self {
        Self::new(name, FieldKind::Text)
    }

    const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }
}

const STATION: Field = Field::text("station_id");
const ACTION: Field = Field::text("action");
const PAYLOAD: Field = Field::new("payload", FieldKind::Object);
const ONLY_PROTOCOL: Field = Field::new("only_protocol", FieldKind::Choice(OCPP_PROTOCOLS));
const CALL_TIMEOUT: Field = Field::new("timeout_ms", FieldKind::Integer(1, 86_400_000));

#[derive(Clone, Copy)]
enum Tool {
    ListStations,
    GetStation,
    GetHistory,
    ListTransactions,
    ListActions,
    SendCall,
    SendCallToMany,
    ListRules,
    SetRule,
    ClearRule,
    ListFaults,
    AddFault,
    RemoveFault,
    ClearFaults,
    ForgetStation,
    WaitForEvent,
}

struct ToolSpec {
    tool: Tool,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    fields: &'static [Field],
}

const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        tool: Tool::ListStations,
        name: "list_stations",
        title: "List stations",
        description: "List the charge points the CSMS knows, with connection state, protocol and a summary of their tracked state.",
        fields: &[],
    },
    ToolSpec {
        tool: Tool::GetStation,
        name: "get_station",
        title: "Get station",
        description: "Get one charge point: connection, protocol, boot data, connectors or EVSEs, transactions and counters.",
        fields: &[STATION.required()],
    },
    ToolSpec {
        tool: Tool::GetHistory,
        name: "get_history",
        title: "Get frame history",
        description: "Get the latest OCPP frames exchanged with a charge point, oldest first. Use since with the cursor of a previous answer to read only newer frames.",
        fields: &[
            STATION.required(),
            Field::new("limit", FieldKind::Integer(1, 1000)),
            Field::text("since"),
            ACTION,
            Field::new("kind", FieldKind::Choice(&["call", "result", "error"])),
            Field::new("direction", FieldKind::Choice(&["in", "out"])),
        ],
    },
    ToolSpec {
        tool: Tool::ListTransactions,
        name: "list_transactions",
        title: "List transactions",
        description: "List active and recently stopped transactions of all charge points or one.",
        fields: &[
            STATION,
            Field::new("state", FieldKind::Choice(&["active", "stopped"])),
            Field::new("since", FieldKind::DateTime),
            Field::new("limit", FieldKind::Integer(0, 10_000)),
        ],
    },
    ToolSpec {
        tool: Tool::ListActions,
        name: "list_actions",
        title: "List CSMS actions",
        description: "List the commands the CSMS can send to a charge point of a protocol, with their payload fields, allowed values and a minimal valid payload template.",
        fields: &[Field::new("protocol", FieldKind::Choice(OCPP_PROTOCOLS)).required()],
    },
    ToolSpec {
        tool: Tool::SendCall,
        name: "send_call",
        title: "Send a command",
        description: "Send an OCPP command (CALL) to one connected charge point and wait for its answer. The payload must be valid for the station's protocol (see list_actions).",
        fields: &[
            STATION.required(),
            ACTION.required(),
            PAYLOAD.required(),
            CALL_TIMEOUT,
        ],
    },
    ToolSpec {
        tool: Tool::SendCallToMany,
        name: "send_call_to_many",
        title: "Send a command to many stations",
        description: "Send the same OCPP command to every connected charge point whose id matches a pattern (* matches any run of characters) and collect the answers.",
        fields: &[
            Field::text("pattern").required(),
            ACTION.required(),
            PAYLOAD.required(),
            CALL_TIMEOUT,
            ONLY_PROTOCOL,
        ],
    },
    ToolSpec {
        tool: Tool::ListRules,
        name: "list_rules",
        title: "List response rules",
        description: "List the response rules that answer CALLs from charge points with a fixed payload, global or for one station.",
        fields: &[STATION],
    },
    ToolSpec {
        tool: Tool::SetRule,
        name: "set_rule",
        title: "Set a response rule",
        description: "Answer every CALL of an action from charge points with this payload instead of the default answer, for all stations or one.",
        fields: &[
            ACTION.required(),
            PAYLOAD.required(),
            STATION,
            ONLY_PROTOCOL,
        ],
    },
    ToolSpec {
        tool: Tool::ClearRule,
        name: "clear_rule",
        title: "Clear a response rule",
        description: "Remove the response rule of an action, global or for one station.",
        fields: &[ACTION.required(), STATION, ONLY_PROTOCOL],
    },
    ToolSpec {
        tool: Tool::ListFaults,
        name: "list_faults",
        title: "List faults",
        description: "List the injected faults that are still active, with their remaining count.",
        fields: &[],
    },
    ToolSpec {
        tool: Tool::AddFault,
        name: "add_fault",
        title: "Inject a fault",
        description: "Make the CSMS misbehave on the next CALLs of an action from charge points: answer with a CALLERROR, stay silent, close the connection, or answer with a given (possibly invalid) payload.",
        fields: &[
            ACTION.required(),
            Field::new(
                "kind",
                FieldKind::Choice(&["call_error", "silence", "close", "invalid_payload"]),
            )
            .required(),
            Field::new("times", FieldKind::Integer(1, 1_000_000)),
            STATION,
            ONLY_PROTOCOL,
            PAYLOAD,
        ],
    },
    ToolSpec {
        tool: Tool::RemoveFault,
        name: "remove_fault",
        title: "Remove a fault",
        description: "Remove one injected fault by its id.",
        fields: &[Field::text("fault_id").required()],
    },
    ToolSpec {
        tool: Tool::ClearFaults,
        name: "clear_faults",
        title: "Clear all faults",
        description: "Remove every injected fault.",
        fields: &[],
    },
    ToolSpec {
        tool: Tool::ForgetStation,
        name: "forget_station",
        title: "Forget a station",
        description: "Remove a disconnected charge point and its tracked state from the CSMS.",
        fields: &[STATION.required()],
    },
    ToolSpec {
        tool: Tool::WaitForEvent,
        name: "wait_for_event",
        title: "Wait for an event",
        description: "Wait for the next server event (connected, disconnected, frame, state, malformed, forgotten, auth_failed, upstream_failed), optionally of given types and for one station, and return it. Returns timed_out true if none arrives in time.",
        fields: &[
            Field::new("types", FieldKind::EventTypes),
            STATION,
            Field::new("timeout_ms", FieldKind::Integer(1, 300_000)),
        ],
    },
];

impl ToolSpec {
    fn describe(&self) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for field in self.fields {
            let mut schema = field.kind.schema();
            if matches!(self.tool, Tool::WaitForEvent) && field.name == "timeout_ms" {
                schema["default"] = json!(DEFAULT_WAIT_MS);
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
        match self.tool {
            Tool::SetRule | Tool::ClearRule => {
                input["not"] = json!({"required": ["station_id", "only_protocol"]});
            }
            Tool::AddFault => {
                input["if"] = json!({"properties": {"kind": {"const": "invalid_payload"}}});
                input["then"] = json!({"required": ["payload"]});
            }
            _ => {}
        }
        let read_only = matches!(
            self.tool,
            Tool::ListStations
                | Tool::GetStation
                | Tool::GetHistory
                | Tool::ListTransactions
                | Tool::ListActions
                | Tool::ListRules
                | Tool::ListFaults
                | Tool::WaitForEvent
        );
        let destructive = matches!(self.tool, Tool::ForgetStation | Tool::ClearFaults);
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": input,
            "annotations": {"readOnlyHint": read_only, "destructiveHint": destructive}
        })
    }

    fn validate(&self, arguments: Map<String, Value>) -> Result<Arguments, String> {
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
        if matches!(self.tool, Tool::SetRule | Tool::ClearRule)
            && args.string("station_id").is_some()
            && args.string("only_protocol").is_some()
        {
            return Err("only_protocol cannot be combined with station_id".to_owned());
        }
        if matches!(self.tool, Tool::AddFault)
            && args.string("kind") == Some("invalid_payload")
            && !args.0.contains_key("payload")
        {
            return Err("payload is required for kind invalid_payload".to_owned());
        }
        Ok(args)
    }
}

struct Arguments(Map<String, Value>);

impl Arguments {
    fn string(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(Value::as_str)
    }

    fn required_text(&self, name: &str) -> &str {
        self.string(name).unwrap_or_default()
    }

    fn owned(&self, name: &str) -> Option<String> {
        self.string(name).map(str::to_owned)
    }

    fn number(&self, name: &str) -> Option<u32> {
        self.0.get(name).and_then(integer)
    }
}

enum Operation {
    Fetch(Spec, Duration),
    Wait(EventWait),
}

impl Tool {
    fn operation(self, mut args: Arguments, timeout: Duration) -> Operation {
        let payload = args.0.remove("payload");
        let station = args.string("station_id");
        let station_id = args.required_text("station_id");
        let action = args.required_text("action");
        let protocol = args.string("only_protocol");
        let timeout_ms = args.number("timeout_ms");
        let spec = match self {
            Self::ListStations => requests::stations(),
            Self::GetStation => requests::station(station_id),
            Self::GetHistory => requests::history(
                station_id,
                &HistoryFilter {
                    limit: args.number("limit"),
                    since: args.owned("since"),
                    action: args.owned("action"),
                    kind: args.owned("kind"),
                    direction: args.owned("direction"),
                },
                None,
            ),
            Self::ListTransactions => requests::transactions(
                &TransactionFilter {
                    station: args.owned("station_id"),
                    state: args.owned("state"),
                    since: args.owned("since"),
                    limit: args.number("limit"),
                },
                None,
            ),
            Self::ListActions => Spec {
                method: "GET",
                route: "/v1/actions",
                path: format!("/v1/actions?protocol={}", args.required_text("protocol")),
                body: None,
                kind: Kind::Json,
            },
            Self::SendCall => requests::call(station_id, action, payload, timeout_ms),
            Self::SendCallToMany => requests::bulk(
                args.required_text("pattern"),
                action,
                payload,
                protocol,
                timeout_ms,
            ),
            Self::ListRules => requests::rules_list(station),
            Self::SetRule => {
                requests::rule_set(action, station, protocol, payload.unwrap_or_default())
            }
            Self::ClearRule => requests::rule_clear(action, station, protocol),
            Self::ListFaults => requests::faults_list(),
            Self::AddFault => requests::fault_add(FaultInput {
                action,
                kind: args.required_text("kind"),
                payload,
                times: args.number("times"),
                station,
                protocol,
            }),
            Self::RemoveFault => requests::fault_remove(args.required_text("fault_id")),
            Self::ClearFaults => requests::faults_clear(),
            Self::ForgetStation => requests::forget(station_id),
            Self::WaitForEvent => {
                let types = args.0.get("types").and_then(Value::as_array);
                return Operation::Wait(EventWait {
                    path: requests::events(station),
                    types: EVENT_TYPES
                        .iter()
                        .copied()
                        .filter(|name| {
                            types.is_none_or(|values| {
                                values.iter().any(|value| value.as_str() == Some(name))
                            })
                        })
                        .collect(),
                    timeout: Duration::from_millis(u64::from(
                        timeout_ms.unwrap_or(DEFAULT_WAIT_MS),
                    )),
                });
            }
        };
        Operation::Fetch(spec, call_deadline(timeout, timeout_ms))
    }
}

struct EventWait {
    path: String,
    types: Vec<&'static str>,
    timeout: Duration,
}

impl EventWait {
    async fn run(&self, client: &Client) -> Result<Value, Fail> {
        let request = Request {
            method: "GET",
            path: &self.path,
            body: None,
            headers: &[],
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
        let read = async {
            while let Some(piece) = body.next().await.map_err(Fail::Transport)? {
                for event in parser.feed(&piece).map_err(Fail::Transport)? {
                    if let Some(name) = event
                        .name
                        .as_deref()
                        .filter(|name| self.types.contains(name))
                    {
                        let data: Value = serde_json::from_str(&event.data).map_err(|_| {
                            Fail::Transport(
                                "an event holds no JSON; is --url the control API?".to_owned(),
                            )
                        })?;
                        let mut answer = json!({"event": name});
                        answer["data"] = data;
                        return Ok(answer);
                    }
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
        Operation::Fetch(spec, timeout) => {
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

pub(super) fn redacted_text(text: String, token: Option<&str>) -> String {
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

fn initialize(params: Option<&Value>) -> Value {
    let version = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .filter(|version| PROTOCOLS.contains(version))
        .unwrap_or("2025-06-18");
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "kirby-csms", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

fn tool_call(params: Option<Value>, timeout: Duration) -> Result<Operation, String> {
    let Some(Value::Object(mut params)) = params else {
        return Err("expected an object".to_owned());
    };
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or("name must be a string")?;
    let tool = TOOLS
        .iter()
        .find(|tool| tool.name == name)
        .ok_or_else(|| format!("unknown tool: {name}"))?;
    let arguments = match params.remove("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err("arguments must be an object".to_owned()),
    };
    tool.validate(arguments)
        .map(|args| tool.tool.operation(args, timeout))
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
}

struct Session {
    client: Arc<Client>,
    tasks: JoinSet<Result<Value, Fail>>,
    active: HashMap<Id, InFlight>,
    serial: Option<Id>,
    queued: VecDeque<(Value, Operation)>,
}

impl Session {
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
            "initialize" => Some(success(id, initialize(params.as_ref()))),
            "ping" => Some(success(id, json!({}))),
            "tools/list" => Some(success(
                id,
                json!({
                    "tools": TOOLS.iter().map(ToolSpec::describe).collect::<Vec<_>>()
                }),
            )),
            "tools/call" => match tool_call(params, self.client.timeout) {
                Ok(operation) => self.start(id, operation),
                Err(reason) => Some(error(id, -32602, &format!("invalid params: {reason}"))),
            },
            _ => Some(error(id, -32601, &format!("method not found: {method}"))),
        }
    }

    fn start(&mut self, id: Value, operation: Operation) -> Option<Value> {
        if matches!(operation, Operation::Wait(_)) {
            let waits = self.tasks.len() - usize::from(self.serial.is_some());
            if waits >= MAX_PENDING_WAITS {
                return Some(error(id, -32603, "too many pending event waits"));
            }
        } else if self.serial.is_some() {
            if self.queued.len() >= MAX_PENDING_CALLS {
                return Some(error(id, -32603, "too many pending tool calls"));
            }
            self.queued.push_back((id, operation));
            return None;
        }
        self.spawn(id, operation);
        None
    }

    fn spawn(&mut self, id: Value, operation: Operation) {
        let serial = matches!(operation, Operation::Fetch(..));
        let client = Arc::clone(&self.client);
        let abort = self
            .tasks
            .spawn(async move { execute(&client, operation).await });
        let task = abort.id();
        if serial {
            self.serial = Some(task);
        }
        self.active.insert(task, InFlight { id, abort });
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

    fn abort_waits(&mut self) {
        self.active.retain(|&task, flight| {
            if self.serial == Some(task) {
                true
            } else {
                flight.abort.abort();
                false
            }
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

pub async fn serve(client: Client, token: Option<&str>) -> Result<u8, Fail> {
    let mut messages = stdin_messages().map_err(|error| Fail::Transport(error.to_string()))?;
    let mut session = Session {
        client: Arc::new(client),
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
