//! The Model Context Protocol tools of `kirby-csms ctl mcp`, served by the engine of
//! `kirby-ocpp-http`. Every request runs in the serial lane; event waits run beside it.

use std::time::Duration;

use kirby_ocpp_http::ctl::client::Client;
use kirby_ocpp_http::ctl::mcp::{
    self, Arguments, EventWait, Field, FieldKind, Lane, Operation, ServerInfo, ToolSet, ToolSpec,
};
use kirby_ocpp_http::ctl::{Fail, call_deadline};
use serde_json::{Value, json};

use super::requests::{self, FaultInput, HistoryFilter, Kind, Spec, TransactionFilter};

const INSTRUCTIONS: &str = "Tools of a running kirby-csms, an OCPP 1.6J, 2.0.1 and 2.1 central system for testing charge points. Station ids are charge point ids. Use list_actions before send_call to learn the payload fields of an action for the station's protocol.";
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
    "signing_refused",
];

const STATION: Field = Field::text("station_id");
const ACTION: Field = Field::text("action");
const PAYLOAD: Field = Field::new("payload", FieldKind::Object);
const ONLY_PROTOCOL: Field = Field::new("only_protocol", FieldKind::Choice(OCPP_PROTOCOLS));
const CALL_TIMEOUT: Field = Field::new("timeout_ms", FieldKind::Integer(1, 86_400_000));

#[derive(Debug, Clone, Copy)]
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

/// A tool that changes nothing.
const fn read(
    tool: Tool,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    fields: &'static [Field],
) -> ToolSpec<Tool> {
    ToolSpec {
        tool,
        name,
        title,
        description,
        fields,
        read_only: true,
        destructive: false,
    }
}

/// A tool that changes the server; `destructive` when it removes something.
const fn write(
    tool: Tool,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    fields: &'static [Field],
    destructive: bool,
) -> ToolSpec<Tool> {
    ToolSpec {
        tool,
        name,
        title,
        description,
        fields,
        read_only: false,
        destructive,
    }
}

const TOOLS: &[ToolSpec<Tool>] = &[
    read(
        Tool::ListStations,
        "list_stations",
        "List stations",
        "List the charge points the CSMS knows, with connection state, protocol and a summary of their tracked state.",
        &[],
    ),
    read(
        Tool::GetStation,
        "get_station",
        "Get station",
        "Get one charge point: connection, protocol, boot data, connectors or EVSEs, transactions and counters.",
        &[STATION.required()],
    ),
    read(
        Tool::GetHistory,
        "get_history",
        "Get frame history",
        "Get the latest OCPP frames exchanged with a charge point, oldest first. Use since with the cursor of a previous answer to read only newer frames.",
        &[
            STATION.required(),
            Field::new("limit", FieldKind::Integer(1, 1000)),
            Field::text("since"),
            ACTION,
            Field::new("kind", FieldKind::Choice(&["call", "result", "error"])),
            Field::new("direction", FieldKind::Choice(&["in", "out"])),
        ],
    ),
    read(
        Tool::ListTransactions,
        "list_transactions",
        "List transactions",
        "List active and recently stopped transactions of all charge points or one.",
        &[
            STATION,
            Field::new("state", FieldKind::Choice(&["active", "stopped"])),
            Field::new("since", FieldKind::DateTime),
            Field::new("limit", FieldKind::Integer(0, 10_000)),
        ],
    ),
    read(
        Tool::ListActions,
        "list_actions",
        "List CSMS actions",
        "List the commands the CSMS can send to a charge point of a protocol, with their payload fields, allowed values and a minimal valid payload template.",
        &[Field::new("protocol", FieldKind::Choice(OCPP_PROTOCOLS)).required()],
    ),
    write(
        Tool::SendCall,
        "send_call",
        "Send a command",
        "Send an OCPP command (CALL) to one connected charge point and wait for its answer. The payload must be valid for the station's protocol (see list_actions).",
        &[
            STATION.required(),
            ACTION.required(),
            PAYLOAD.required(),
            CALL_TIMEOUT,
        ],
        false,
    ),
    write(
        Tool::SendCallToMany,
        "send_call_to_many",
        "Send a command to many stations",
        "Send the same OCPP command to every connected charge point whose id matches a pattern (* matches any run of characters) and collect the answers.",
        &[
            Field::text("pattern").required(),
            ACTION.required(),
            PAYLOAD.required(),
            CALL_TIMEOUT,
            ONLY_PROTOCOL,
        ],
        false,
    ),
    read(
        Tool::ListRules,
        "list_rules",
        "List response rules",
        "List the response rules that answer CALLs from charge points with a fixed payload, global or for one station.",
        &[STATION],
    ),
    write(
        Tool::SetRule,
        "set_rule",
        "Set a response rule",
        "Answer every CALL of an action from charge points with this payload instead of the default answer, for all stations or one.",
        &[
            ACTION.required(),
            PAYLOAD.required(),
            STATION,
            ONLY_PROTOCOL,
        ],
        false,
    ),
    write(
        Tool::ClearRule,
        "clear_rule",
        "Clear a response rule",
        "Remove the response rule of an action, global or for one station.",
        &[ACTION.required(), STATION, ONLY_PROTOCOL],
        false,
    ),
    read(
        Tool::ListFaults,
        "list_faults",
        "List faults",
        "List the injected faults that are still active, with their remaining count.",
        &[],
    ),
    write(
        Tool::AddFault,
        "add_fault",
        "Inject a fault",
        "Make the CSMS misbehave on the next CALLs of an action from charge points: answer with a CALLERROR, stay silent, close the connection, or answer with a given (possibly invalid) payload. Kind result answers with a given regular payload, such as a boot answered Pending once.",
        &[
            ACTION.required(),
            Field::new(
                "kind",
                FieldKind::Choice(&[
                    "call_error",
                    "silence",
                    "close",
                    "invalid_payload",
                    "result",
                ]),
            )
            .required(),
            Field::new("times", FieldKind::Integer(1, 1_000_000)),
            STATION,
            ONLY_PROTOCOL,
            PAYLOAD,
        ],
        false,
    ),
    write(
        Tool::RemoveFault,
        "remove_fault",
        "Remove a fault",
        "Remove one injected fault by its id.",
        &[Field::text("fault_id").required()],
        false,
    ),
    write(
        Tool::ClearFaults,
        "clear_faults",
        "Clear all faults",
        "Remove every injected fault.",
        &[],
        true,
    ),
    write(
        Tool::ForgetStation,
        "forget_station",
        "Forget a station",
        "Remove a disconnected charge point and its tracked state from the CSMS.",
        &[STATION.required()],
        true,
    ),
    read(
        Tool::WaitForEvent,
        "wait_for_event",
        "Wait for an event",
        "Wait for the next server event (connected, disconnected, frame, state, malformed, forgotten, auth_failed, upstream_failed, signing_refused), optionally of given types and for one station, and return it. Returns timed_out true if none arrives in time.",
        &[
            Field::new("types", FieldKind::EventTypes(EVENT_TYPES)),
            STATION,
            Field::new("timeout_ms", FieldKind::Integer(1, 300_000)).with_default(DEFAULT_WAIT_MS),
        ],
    ),
];

/// The tools of the CSMS API.
struct CsmsTools;

impl ToolSet for CsmsTools {
    type Tool = Tool;

    fn tools(&self) -> &'static [ToolSpec<Tool>] {
        TOOLS
    }

    fn extend_schema(&self, tool: Tool, input: &mut Value) {
        match tool {
            Tool::SetRule | Tool::ClearRule => {
                input["not"] = json!({"required": ["station_id", "only_protocol"]});
            }
            Tool::AddFault => {
                input["if"] =
                    json!({"properties": {"kind": {"enum": ["invalid_payload", "result"]}}});
                input["then"] = json!({"required": ["payload"]});
            }
            _ => {}
        }
    }

    fn check(&self, tool: Tool, args: &Arguments) -> Result<(), String> {
        if matches!(tool, Tool::SetRule | Tool::ClearRule)
            && args.string("station_id").is_some()
            && args.string("only_protocol").is_some()
        {
            return Err("only_protocol cannot be combined with station_id".to_owned());
        }
        if matches!(tool, Tool::AddFault)
            && let Some(kind @ ("invalid_payload" | "result")) = args.string("kind")
            && !args.contains("payload")
        {
            return Err(format!("payload is required for kind {kind}"));
        }
        Ok(())
    }

    fn operation(&self, tool: Tool, mut args: Arguments, timeout: Duration) -> Operation {
        let payload = args.take("payload");
        let station = args.string("station_id");
        let station_id = args.required_text("station_id");
        let action = args.required_text("action");
        let protocol = args.string("only_protocol");
        let timeout_ms = args.number("timeout_ms");
        let spec = match tool {
            Tool::ListStations => requests::stations(),
            Tool::GetStation => requests::station(station_id),
            Tool::GetHistory => requests::history(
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
            Tool::ListTransactions => requests::transactions(
                &TransactionFilter {
                    station: args.owned("station_id"),
                    state: args.owned("state"),
                    since: args.owned("since"),
                    limit: args.number("limit"),
                },
                None,
            ),
            Tool::ListActions => Spec {
                method: "GET",
                route: "/v1/actions",
                path: format!("/v1/actions?protocol={}", args.required_text("protocol")),
                body: None,
                kind: Kind::Json,
            },
            Tool::SendCall => requests::call(station_id, action, payload, timeout_ms),
            Tool::SendCallToMany => requests::bulk(
                args.required_text("pattern"),
                action,
                payload,
                protocol,
                timeout_ms,
            ),
            Tool::ListRules => requests::rules_list(station),
            Tool::SetRule => {
                requests::rule_set(action, station, protocol, payload.unwrap_or_default())
            }
            Tool::ClearRule => requests::rule_clear(action, station, protocol),
            Tool::ListFaults => requests::faults_list(),
            Tool::AddFault => requests::fault_add(FaultInput {
                action,
                kind: args.required_text("kind"),
                payload,
                times: args.number("times"),
                station,
                protocol,
            }),
            Tool::RemoveFault => requests::fault_remove(args.required_text("fault_id")),
            Tool::ClearFaults => requests::faults_clear(),
            Tool::ForgetStation => requests::forget(station_id),
            Tool::WaitForEvent => {
                let types: Vec<&'static str> = {
                    let wanted = args.value("types").and_then(Value::as_array);
                    EVENT_TYPES
                        .iter()
                        .copied()
                        .filter(|name| {
                            wanted.is_none_or(|values| {
                                values.iter().any(|value| value.as_str() == Some(name))
                            })
                        })
                        .collect()
                };
                return Operation::Wait(EventWait {
                    path: requests::events(station),
                    resume: None,
                    timeout: Duration::from_millis(u64::from(
                        timeout_ms.unwrap_or(DEFAULT_WAIT_MS),
                    )),
                    matcher: Box::new(move |name, _| types.contains(&name)),
                    with_id: false,
                });
            }
        };
        Operation::Fetch(spec, call_deadline(timeout, timeout_ms), Lane::Serial)
    }
}

pub async fn serve(client: Client, token: Option<&str>) -> Result<u8, Fail> {
    let info = ServerInfo {
        name: "kirby-csms",
        version: env!("CARGO_PKG_VERSION"),
        instructions: INSTRUCTIONS,
    };
    mcp::serve(client, token, info, CsmsTools).await
}
