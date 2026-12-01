//! TOML scripts for the central system: sequential steps, fail-fast, run against the
//! stations that connect while the server is up.
//!
//! ```toml
//! name = "smoke"
//! description = "optional"
//!
//! [[steps]]
//! action = "wait_station"      # station = "CP-1" and/or count = 2; booted = true waits for the boot
//! station = "CP-1"
//! timeout_ms = 20000
//!
//! [[steps]]
//! action = "call"
//! station = "CP-1"
//! call = "ChangeConfiguration"
//! payload = { key = "HeartbeatInterval", value = "60" }
//! expect_status = "Accepted"   # or: expect_error = true
//! ```
//!
//! Other steps: `wait_call {station?, call, payload_contains?, timeout_ms}`, `sleep {ms}`,
//! `respond {call, payload, station?, protocol?}`, `clear_respond {call, station?, protocol?}`,
//! `inject_fault {call, kind = "call_error"|"silence"|"close"|"invalid_payload"|"result", payload?, times,
//! station?, protocol?, capture_id?}`, `remove_fault {id}`, `forget {station}`,
//! `history {station, limit?, expect_action?}`, `rules {station?, expect_actions?}`,
//! `faults {station?, expect_count?}`, `sign_certificate {station, valid_days?, expired?,
//! expect_status?, expect_error?, timeout_ms}`. Every step takes an optional `name`.
//!
//! Variables: an optional top-level `[vars]` table (strings, numbers, booleans; `--var`
//! overrides it) and `capture = { name = "/json/pointer" }` on `call` (from the CALLRESULT
//! payload) and `wait_call` (from the matched CALL payload). `${name}` is substituted at run
//! time in `station`, `expect_status` and the JSON of `payload`, `payload_contains`,
//! `expect_payload` and `respond`/`inject_fault` payloads. Action names (`call`) and typed
//! fields (`ms`, `times`, `timeout_ms`, `count`, `booted`) are never substituted. `call` also
//! takes `expect_payload = { ... }`: a JSON subset the CALLRESULT payload must contain.
//!
//! `wait_call` consumes the CALL it matches (each CALL satisfies at most one `wait_call`), but
//! waits may come in any order: a later wait can match a CALL that arrived before an earlier
//! wait's match. CALLs that arrive while other steps run are kept (the last 10 000).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsEvent, CsmsHandle, Direction, Frame, SignOptions, registry};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::vars::{self, Vars};
use kirby_ocpp_core::scenario::{
    ScenarioReport, StepReport, StepStatus, check_contract_keys, check_reserved_keys, closest,
    line_col, now_rfc3339, read_scenario_file, redact_params, redacted, with_suggestion,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::timeout_at;

use crate::commands;

/// Longest accepted wait or sleep: one day.
const MAX_WAIT_MS: u64 = 86_400_000;
/// Inbound CALLs remembered for `wait_call`; the oldest are forgotten beyond this.
const SEEN_CAP: usize = 10_000;
/// Approximate bytes of remembered CALLs (names plus kept payloads); the oldest go first.
const SEEN_BYTES: usize = 16 * 1024 * 1024;

fn default_timeout_ms() -> u64 {
    5_000
}

fn default_wait_station_ms() -> u64 {
    30_000
}

fn default_times() -> usize {
    1
}

fn default_payload() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub name: String,
    /// Declared `[vars]`; `--var` overrides are added with [`Script::set_var`].
    pub vars: Vars,
    pub steps: Vec<Step>,
    /// Labels from the reserved `tags` key (kept, not used for filtering yet).
    pub tags: Vec<String>,
    /// The OCPP version the header declares (`ocpp_version`); the report names it. A script
    /// without the key reports 1.6. The steps are protocol-neutral either way.
    pub protocol: Protocol,
    /// The file the script was loaded from.
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub name: Option<String>,
    pub action: Action,
    /// The step's fields as written (without `name` and `action`), for failure reports.
    pub params: Value,
}

pub use crate::commands::FaultKind;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Wait until `station` is connected and/or at least `count` stations are (default: 1).
    WaitStation {
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        count: Option<usize>,
        /// Also wait for the BootNotification to be tracked (the socket is open before).
        #[serde(default)]
        booted: bool,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Wait for an inbound CALL not yet matched by an earlier `wait_call`.
    WaitCall {
        #[serde(default)]
        station: Option<String>,
        call: String,
        #[serde(default)]
        payload_contains: Option<Value>,
        /// Variable name -> JSON pointer into the matched CALL payload.
        #[serde(default)]
        capture: BTreeMap<String, String>,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    /// Send a CALL and check its answer.
    Call {
        station: String,
        call: String,
        #[serde(default = "default_payload")]
        payload: Value,
        #[serde(default)]
        expect_status: Option<String>,
        #[serde(default)]
        expect_error: bool,
        /// JSON subset the CALLRESULT payload must contain.
        #[serde(default)]
        expect_payload: Option<Value>,
        /// Variable name -> JSON pointer into the CALLRESULT payload.
        #[serde(default)]
        capture: BTreeMap<String, String>,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    /// Sign the station's last CSR again with the signing CA, send `CertificateSigned` and
    /// check its answer.
    SignCertificate {
        station: String,
        /// Validity in days (default 365).
        #[serde(default)]
        valid_days: Option<u32>,
        /// Issue a certificate that has already expired.
        #[serde(default)]
        expired: bool,
        #[serde(default)]
        expect_status: Option<String>,
        #[serde(default)]
        expect_error: bool,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    Sleep {
        ms: u64,
    },
    /// Answer every inbound `call` with this CALLRESULT payload.
    Respond {
        call: String,
        payload: Value,
        /// Limits the rule to one station.
        #[serde(default)]
        station: Option<String>,
        /// Limits the rule to stations that negotiated this protocol.
        #[serde(default)]
        protocol: Option<String>,
    },
    ClearRespond {
        call: String,
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        protocol: Option<String>,
    },
    InjectFault {
        call: String,
        kind: FaultKind,
        #[serde(default)]
        payload: Option<Value>,
        #[serde(default = "default_times")]
        times: usize,
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        protocol: Option<String>,
        /// Variable that receives the id of the injected fault (for `remove_fault`).
        #[serde(default)]
        capture_id: Option<String>,
    },
    /// Remove one stored fault by id.
    RemoveFault {
        id: String,
    },
    /// Forget a disconnected station.
    Forget {
        station: String,
    },
    /// Read the frame history of a station; optionally require a frame of one action.
    History {
        station: String,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        expect_action: Option<String>,
    },
    /// List the per-station rules (`station`) or all scoped rules; optionally require the
    /// exact set of actions.
    Rules {
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        expect_actions: Option<Vec<String>>,
    },
    /// List the stored faults (of `station`, or of every scope); optionally require their count.
    Faults {
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        expect_count: Option<usize>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScript {
    name: String,
    #[serde(default)]
    #[allow(dead_code, reason = "documentation only")]
    description: String,
    #[serde(default)]
    ocpp_version: Option<String>,
    #[serde(default)]
    schema: Option<i64>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    vars: toml::Table,
    #[serde(default)]
    steps: Vec<toml::Spanned<toml::Table>>,
}

/// A load failure with the byte offset it points at, when known.
struct Located {
    message: String,
    offset: Option<usize>,
}

impl Located {
    fn plain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            offset: None,
        }
    }
}

impl Script {
    /// Parses and validates a script.
    ///
    /// # Errors
    /// A message naming the offending step for unknown actions, missing or unknown fields and
    /// bad values.
    #[cfg(test)]
    pub fn from_toml(text: &str) -> Result<Self, String> {
        Self::parse(text).map_err(|e| match e.offset {
            Some(offset) => {
                let (line, column) = line_col(text, offset);
                format!(
                    "invalid script: {} (line {line}, column {column})",
                    e.message
                )
            }
            None => format!("invalid script: {}", e.message),
        })
    }

    fn parse(text: &str) -> Result<Self, Located> {
        precheck_script(text).map_err(Located::plain)?;
        let raw: RawScript = toml::from_str(text).map_err(|e| Located {
            message: with_suggestion(e.message().to_owned()),
            offset: e.span().map(|span| span.start),
        })?;
        check_contract_keys(None, raw.schema).map_err(Located::plain)?;
        let declared = script_protocol(raw.ocpp_version.as_deref()).map_err(Located::plain)?;
        let protocol = declared.unwrap_or(Protocol::V16);
        if raw.name.trim().is_empty() {
            return Err(Located::plain("`name` must not be empty"));
        }
        if raw.steps.is_empty() {
            return Err(Located::plain("a script needs at least one `[[steps]]`"));
        }
        let mut script_vars = Vars::new();
        for (name, value) in raw.vars {
            let value = serde_json::to_value(&value)
                .map_err(|e| Located::plain(format!("[vars] `{name}`: {e}")))?;
            vars::check_scalar(&value)
                .and_then(|()| script_vars.insert(&name, value))
                .map_err(|e| Located::plain(format!("[vars] `{name}`: {e}")))?;
        }
        let steps = raw
            .steps
            .into_iter()
            .enumerate()
            .map(|(i, table)| {
                let offset = table.span().start;
                parse_step(table.into_inner(), declared).map_err(|e| Located {
                    message: format!("step {}: {e}", i + 1),
                    offset: Some(offset),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            name: raw.name,
            vars: script_vars,
            steps,
            tags: raw.tags,
            protocol,
            source: None,
        })
    }

    /// Sets (or replaces) a variable, e.g. from `--var`.
    ///
    /// # Errors
    /// The name is not valid.
    pub fn set_var(&mut self, name: &str, value: Value) -> Result<(), String> {
        self.vars.insert(name, value)
    }

    /// Reads and parses a script file.
    ///
    /// # Errors
    /// The file cannot be read, or see [`Script::from_toml`].
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = read_scenario_file(path)
            .map_err(|e| format!("cannot read script file {}: {e}", path.display()))?;
        match Self::parse(&text) {
            Ok(mut script) => {
                script.source = Some(path.display().to_string());
                Ok(script)
            }
            Err(e) => Err(match e.offset {
                Some(offset) => {
                    let (line, column) = line_col(&text, offset);
                    format!(
                        "{}:{line}:{column}: invalid script: {}",
                        path.display(),
                        e.message
                    )
                }
                None => format!("{}: invalid script: {}", path.display(), e.message),
            }),
        }
    }
}

/// The protocol a script declares with `ocpp_version`: `None` when absent. Scripts may declare
/// any version this build serves as a central system.
fn script_protocol(declared: Option<&str>) -> Result<Option<Protocol>, String> {
    let Some(text) = declared else {
        return Ok(None);
    };
    Protocol::ALL
        .into_iter()
        .find(|protocol| protocol.is_csms_implemented() && protocol.ocpp_version() == text)
        .map(Some)
        .ok_or_else(|| {
            format!("`ocpp_version = {text:?}`: this build supports OCPP 1.6, 2.0.1 and 2.1 only")
        })
}

/// Checks the version keys of a script before the file is parsed in full, so a file written
/// for a later version reports the version problem and not "unknown field". It is the check of
/// emulator scenarios (`kirby_ocpp_core::scenario::precheck_contract`) with the versions a
/// script may declare. Text that is not valid TOML is left to the real parser.
fn precheck_script(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    let ocpp_version = match table.get("ocpp_version") {
        None => None,
        Some(toml::Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err("`ocpp_version` must be a string".to_owned()),
    };
    let schema = match table.get("schema") {
        None => None,
        Some(toml::Value::Integer(n)) => Some(*n),
        Some(_) => return Err("`schema` must be an integer".to_owned()),
    };
    if let Some(tags) = table.get("tags")
        && !tags
            .as_array()
            .is_some_and(|a| a.iter().all(toml::Value::is_str))
    {
        return Err("`tags` must be an array of strings".to_owned());
    }
    script_protocol(ocpp_version)?;
    check_contract_keys(None, schema).map(drop)
}

/// Refuses a `call` action name that is close to, but not, a central-system action of the
/// declared protocol (of any protocol when none is declared): a likely typo. A name like no
/// action at all is sent as is, so a script can still send unknown actions on purpose.
fn check_call_name(call: &str, declared: Option<Protocol>) -> Result<(), String> {
    let tables: Vec<&registry::ProtocolActions> = match declared {
        Some(protocol) => registry::protocol_actions(protocol.token())
            .into_iter()
            .collect(),
        None => registry::protocols()
            .filter_map(registry::protocol_actions)
            .collect(),
    };
    let names = || {
        tables
            .iter()
            .flat_map(|table| table.csms_actions.iter().map(|spec| spec.name))
    };
    if names().any(|name| name == call) {
        return Ok(());
    }
    match closest(call, names()) {
        Some(found) => {
            let version =
                declared.map_or_else(String::new, |p| format!(" OCPP {}", p.ocpp_version()));
            Err(format!(
                "`call = \"{}\"` is no{version} central-system action; did you mean `{found}`?",
                sanitize_call(call)
            ))
        }
        None => Ok(()),
    }
}

/// An action name fit for an error message.
fn sanitize_call(call: &str) -> String {
    call.chars()
        .take(64)
        .map(|c| {
            if kirby_ocpp_core::text::is_unsafe_char(c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn parse_step(mut table: toml::Table, declared: Option<Protocol>) -> Result<Step, String> {
    check_reserved_keys(&table)?;
    let name = match table.remove("name") {
        None => None,
        Some(toml::Value::String(s)) => Some(s),
        Some(_) => return Err("`name` must be a string".to_owned()),
    };
    let tag = match table.get("action") {
        None => return Err("missing field `action`".to_owned()),
        Some(toml::Value::String(s)) => s.clone(),
        Some(_) => return Err("`action` must be a string".to_owned()),
    };
    let mut params = table.clone();
    params.remove("action");
    let params = serde_json::to_value(&params).unwrap_or(Value::Null);
    let action = toml::Value::Table(table)
        .try_into::<Action>()
        .map_err(|e| {
            format!(
                "action `{tag}`: {}",
                with_suggestion(e.message().to_owned())
            )
        })?;
    validate(&action)?;
    if let Action::Call { call, .. } = &action {
        check_call_name(call, declared)?;
    }
    Ok(Step {
        name,
        action,
        params,
    })
}

#[allow(clippy::too_many_lines, reason = "one arm per script action")]
fn validate(action: &Action) -> Result<(), String> {
    let bad = |msg: &str| Err(msg.to_owned());
    let check_wait = |ms: u64| match ms {
        0 => bad("`timeout_ms` must be positive"),
        ms if ms > MAX_WAIT_MS => bad("`timeout_ms` must be at most 86400000 (one day)"),
        _ => Ok(()),
    };
    match action {
        Action::WaitStation {
            station,
            count,
            timeout_ms,
            ..
        } => {
            check_wait(*timeout_ms)?;
            if *count == Some(0) {
                return bad("`count` must be 1 or more");
            }
            if station.as_deref() == Some("") {
                return bad("`station` must not be empty");
            }
        }
        Action::WaitCall {
            call,
            timeout_ms,
            capture,
            ..
        } => {
            check_wait(*timeout_ms)?;
            if call.is_empty() {
                return bad("`call` must not be empty");
            }
            check_captures(capture)?;
        }
        Action::Call {
            station,
            call,
            timeout_ms,
            expect_status,
            expect_error,
            expect_payload,
            capture,
            ..
        } => {
            check_wait(*timeout_ms)?;
            check_captures(capture)?;
            if *expect_error && (expect_payload.is_some() || !capture.is_empty()) {
                return bad("`expect_error` excludes `expect_payload` and `capture`");
            }
            if station.is_empty() || call.is_empty() {
                return bad("`station` and `call` must not be empty");
            }
            if *expect_error && expect_status.is_some() {
                return bad("`expect_status` and `expect_error` exclude each other");
            }
        }
        Action::SignCertificate {
            station,
            valid_days,
            expect_status,
            expect_error,
            timeout_ms,
            ..
        } => {
            check_wait(*timeout_ms)?;
            if station.is_empty() {
                return bad("`station` must not be empty");
            }
            if *expect_error && expect_status.is_some() {
                return bad("`expect_status` and `expect_error` exclude each other");
            }
            let options = SignOptions {
                valid_days: *valid_days,
                expired: false,
            };
            options.check()?;
        }
        Action::Sleep { ms } if *ms > MAX_WAIT_MS => {
            return bad("`ms` must be at most 86400000 (one day)");
        }
        Action::Respond { call, .. } | Action::ClearRespond { call, .. } if call.is_empty() => {
            return bad("`call` must not be empty");
        }
        Action::Respond { payload, .. } if !payload.is_object() => {
            return bad("`payload` of `respond` must be a table (the CALLRESULT payload object)");
        }
        Action::Respond {
            call,
            station,
            protocol,
            ..
        }
        | Action::ClearRespond {
            call,
            station,
            protocol,
        } => {
            check_script_scope(station.as_deref(), protocol.as_deref())?;
            if (station.is_some() || protocol.is_some())
                && !commands::is_rule_action(call, protocol.as_deref())
            {
                return bad("`call` is not a known charge-point action for this protocol");
            }
        }
        Action::InjectFault {
            call,
            kind,
            payload,
            times,
            station,
            protocol,
            capture_id,
        } => {
            if let Err(message) = commands::check_fault(call, *kind, payload.as_ref(), *times) {
                return bad(&message);
            }
            check_script_scope(station.as_deref(), protocol.as_deref())?;
            if let Some(name) = capture_id
                && !vars::is_valid_name(name)
            {
                return Err(format!("capture_id: `{name}` is not a valid variable name"));
            }
        }
        Action::RemoveFault { id } if id.is_empty() => return bad("`id` must not be empty"),
        Action::Forget { station } | Action::History { station, .. } if station.is_empty() => {
            return bad("`station` must not be empty");
        }
        Action::Sleep { .. }
        | Action::RemoveFault { .. }
        | Action::Forget { .. }
        | Action::History { .. }
        | Action::Rules { .. }
        | Action::Faults { .. } => {}
    }
    Ok(())
}

/// Checks the `station` and `protocol` of a rule or fault step; a `${var}` in `station` is
/// resolved at run time.
fn check_script_scope(station: Option<&str>, protocol: Option<&str>) -> Result<(), String> {
    if station.is_some_and(str::is_empty) {
        return Err("`station` must not be empty".to_owned());
    }
    if let Some(protocol) = protocol {
        commands::check_protocol(protocol)?;
    }
    Ok(())
}

fn check_captures(capture: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, pointer) in capture {
        if !vars::is_valid_name(name) {
            return Err(format!("capture: `{name}` is not a valid variable name"));
        }
        vars::check_pointer(pointer).map_err(|e| format!("capture `{name}`: {e}"))?;
    }
    Ok(())
}

impl Step {
    /// The action's snake_case name.
    pub fn action_name(&self) -> &'static str {
        match &self.action {
            Action::WaitStation { .. } => "wait_station",
            Action::WaitCall { .. } => "wait_call",
            Action::Call { .. } => "call",
            Action::SignCertificate { .. } => "sign_certificate",
            Action::Sleep { .. } => "sleep",
            Action::Respond { .. } => "respond",
            Action::ClearRespond { .. } => "clear_respond",
            Action::InjectFault { .. } => "inject_fault",
            Action::RemoveFault { .. } => "remove_fault",
            Action::Forget { .. } => "forget",
            Action::History { .. } => "history",
            Action::Rules { .. } => "rules",
            Action::Faults { .. } => "faults",
        }
    }

    /// The display name: the given one, or a description of the action.
    pub fn title(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        match &self.action {
            Action::WaitStation { station, count, .. } => match (station, count) {
                (Some(station), Some(count)) => format!("wait_station {station} (>= {count})"),
                (Some(station), None) => format!("wait_station {station}"),
                (None, count) => format!("wait_station (>= {})", count.unwrap_or(1)),
            },
            Action::WaitCall { station, call, .. } => match station {
                Some(station) => format!("wait_call {station} {call}"),
                None => format!("wait_call {call}"),
            },
            Action::Call { station, call, .. } => format!("call {station} {call}"),
            Action::SignCertificate { station, .. } => format!("sign_certificate {station}"),
            Action::Sleep { ms } => format!("sleep {ms} ms"),
            Action::Respond { call, .. } => format!("respond {call}"),
            Action::ClearRespond { call, .. } => format!("clear_respond {call}"),
            Action::InjectFault { call, kind, .. } => {
                format!("inject_fault {call} {kind:?}")
            }
            Action::RemoveFault { id } => format!("remove_fault {id}"),
            Action::Forget { station } => format!("forget {station}"),
            Action::History { station, .. } => format!("history {station}"),
            Action::Rules { station, .. } => match station {
                Some(station) => format!("rules {station}"),
                None => "rules".to_owned(),
            },
            Action::Faults { station, .. } => match station {
                Some(station) => format!("faults {station}"),
                None => "faults".to_owned(),
            },
        }
    }
}

/// An inbound CALL seen by the pump.
#[derive(Debug)]
struct Seen {
    station: String,
    action: String,
    /// `Null` unless a `wait_call` for this action matches on the payload.
    payload: Value,
    /// A `wait_call` took it already.
    consumed: bool,
    /// Original size when the payload was cut by the event size limit and could not be
    /// recovered from the history.
    truncated: Option<u64>,
    /// Approximate memory of the entry.
    bytes: usize,
}

/// The remembered CALLs and their approximate size.
#[derive(Default)]
struct SeenStore {
    calls: VecDeque<Seen>,
    bytes: usize,
}

/// What the pump task collects while steps run.
struct Backlog {
    seen: Mutex<SeenStore>,
    /// Actions some `wait_call` waits for -> whether any such step matches on the payload.
    /// Other CALLs are not remembered at all.
    wanted: HashMap<String, bool>,
    max_bytes: usize,
    /// For the full payload of a CALL whose event carried the truncation marker.
    handle: Option<CsmsHandle>,
    /// How many times events were lost to a slow receiver. A `wait_call` that started before
    /// a loss may have missed a CALL; one that started after cannot have.
    losses: AtomicU64,
    /// The engine's event stream ended.
    closed: AtomicBool,
    /// Signalled after every event (the single waiter is the runner).
    wake: Notify,
}

/// Why `wait_call` gave up.
enum WaitLost {
    Timeout,
    Lagged,
    /// The payload was cut by the event size limit and is no longer in the history.
    Truncated(u64),
}

/// Moves engine events into the [`Backlog`] continuously, also during long steps, so the
/// broadcast buffer cannot overflow while the runner is busy. Aborted on drop.
struct Pump {
    task: JoinHandle<()>,
}

impl Pump {
    fn spawn(mut events: broadcast::Receiver<CsmsEvent>, backlog: Arc<Backlog>) -> Self {
        let task = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => backlog.record(event),
                    Err(RecvError::Lagged(_)) => {
                        backlog.losses.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(RecvError::Closed) => {
                        backlog.closed.store(true, Ordering::Relaxed);
                        backlog.wake.notify_one();
                        return;
                    }
                }
                backlog.wake.notify_one();
            }
        });
        Self { task }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Backlog {
    fn new(script: &Script) -> Self {
        let mut wanted: HashMap<String, bool> = HashMap::new();
        for step in &script.steps {
            if let Action::WaitCall {
                call,
                payload_contains,
                capture,
                ..
            } = &step.action
            {
                *wanted.entry(call.clone()).or_default() |=
                    payload_contains.is_some() || !capture.is_empty();
            }
        }
        Self::with_wanted(wanted, SEEN_BYTES)
    }

    fn with_wanted(wanted: HashMap<String, bool>, max_bytes: usize) -> Self {
        Self {
            seen: Mutex::new(SeenStore::default()),
            wanted,
            max_bytes,
            handle: None,
            losses: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            wake: Notify::new(),
        }
    }

    /// Waits for a matching CALL and returns its payload (`Null` unless the action's payload
    /// is kept). Fails at once when events were lost after this wait started and nothing matches:
    /// the CALL may be among the lost ones, so waiting out the timeout would only stall.
    async fn wait_call(
        &self,
        station: Option<&str>,
        call: &str,
        payload_contains: Option<&Value>,
        end: tokio::time::Instant,
    ) -> Result<Value, WaitLost> {
        let started_at = self.losses.load(Ordering::Relaxed);
        loop {
            if let Some(payload) = self.take_call(station, call, payload_contains) {
                return Ok(payload);
            }
            if let Some(bytes) = self.take_truncated(station, call) {
                return Err(WaitLost::Truncated(bytes));
            }
            if self.losses.load(Ordering::Relaxed) != started_at {
                return Err(WaitLost::Lagged);
            }
            if self.next_event(end).await.is_err() {
                return Err(WaitLost::Timeout);
            }
        }
    }

    async fn next_event(&self, end: tokio::time::Instant) -> Result<(), ()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(());
        }
        timeout_at(end, self.wake.notified()).await.map_err(|_| ())
    }

    fn record(&self, event: CsmsEvent) {
        if let CsmsEvent::Frame {
            station,
            direction: Direction::In,
            frame:
                Frame::Call {
                    id,
                    action,
                    payload,
                    ..
                },
            ..
        } = event
        {
            let Some(&needs_payload) = self.wanted.get(&action) else {
                return;
            };
            let (payload, truncated) = if needs_payload {
                self.full_payload(&station, id.as_str(), payload)
            } else {
                (Value::Null, None)
            };
            let bytes = station.len()
                + action.len()
                + 64
                + if needs_payload {
                    payload.to_string().len()
                } else {
                    0
                };
            let mut store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            store.bytes += bytes;
            store.calls.push_back(Seen {
                station,
                action,
                payload,
                consumed: false,
                truncated,
                bytes,
            });
            if store.calls.len() > SEEN_CAP || store.bytes > self.max_bytes {
                // Entries a `wait_call` already took are dead weight: drop them first.
                store.calls.retain(|seen| !seen.consumed);
                store.bytes = store.calls.iter().map(|seen| seen.bytes).sum();
            }
            while store.calls.len() > 1
                && (store.calls.len() > SEEN_CAP || store.bytes > self.max_bytes)
            {
                if let Some(old) = store.calls.pop_front() {
                    store.bytes = store.bytes.saturating_sub(old.bytes);
                }
            }
        }
    }

    /// The payload of an event frame. Events carry `{"truncated":true,"originalBytes":N}` for
    /// frames above the event size limit; the full frame is then read from the station's
    /// history (written before the event is sent). When the history no longer holds it, the
    /// waiting step fails with the size instead of timing out.
    fn full_payload(&self, station: &str, id: &str, payload: Value) -> (Value, Option<u64>) {
        let Some(bytes) = (payload["truncated"] == true)
            .then(|| payload["originalBytes"].as_u64())
            .flatten()
        else {
            return (payload, None);
        };
        let found = self
            .handle
            .as_ref()
            .and_then(|handle| handle.history_tail(station, 256))
            .and_then(|entries| {
                entries
                    .into_iter()
                    .rev()
                    .find_map(|entry| match entry.frame {
                        Frame::Call {
                            id: found, payload, ..
                        } if found.as_str() == id && payload["truncated"] != true => Some(payload),
                        _ => None,
                    })
            });
        match found {
            Some(full) => (full, None),
            None => (payload, Some(bytes)),
        }
    }

    /// Consumes the oldest unconsumed CALL that matches `station` and `call` and whose payload
    /// was cut and not recoverable; returns its original size.
    fn take_truncated(&self, station: Option<&str>, call: &str) -> Option<u64> {
        let mut store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let found = store.calls.iter_mut().find(|seen| {
            !seen.consumed
                && seen.truncated.is_some()
                && seen.action == call
                && station.is_none_or(|id| seen.station == id)
        })?;
        found.consumed = true;
        found.truncated
    }

    /// Consumes the oldest unconsumed CALL that fits and returns its kept payload.
    fn take_call(
        &self,
        station: Option<&str>,
        call: &str,
        contains: Option<&Value>,
    ) -> Option<Value> {
        let mut store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let found = store.calls.iter_mut().find(|seen| {
            !seen.consumed
                && seen.truncated.is_none()
                && seen.action == call
                && station.is_none_or(|id| seen.station == id)
                && contains.is_none_or(|expected| json_subset(expected, &seen.payload))
        });
        found.map(|seen| {
            seen.consumed = true;
            seen.payload.clone()
        })
    }
}

/// What a failed step can tell beyond its reason text.
#[derive(Debug, Default)]
struct Evidence {
    expected: Option<Value>,
    actual: Option<String>,
}

struct Runner<'a> {
    evidence: Evidence,
    handle: &'a CsmsHandle,
    backlog: Arc<Backlog>,
    vars: Vars,
    _pump: Pump,
}

/// Runs the script against the live server. `deadline` bounds the whole run: the step that is
/// running when it passes fails and the rest are skipped.
///
/// `events` should come from a `subscribe()` made before any station can connect, so no CALL
/// is missed by `wait_call`.
#[allow(clippy::too_many_lines, reason = "one report per run")]
pub async fn run(
    script: &Script,
    handle: &CsmsHandle,
    events: broadcast::Receiver<CsmsEvent>,
    deadline: Instant,
) -> ScenarioReport {
    let started = Instant::now();
    let started_at = now_rfc3339();
    let mut backlog = Backlog::new(script);
    backlog.handle = Some(handle.clone());
    let backlog = Arc::new(backlog);
    let mut runner = Runner {
        evidence: Evidence::default(),
        handle,
        vars: script.vars.clone(),
        _pump: Pump::spawn(events, Arc::clone(&backlog)),
        backlog,
    };
    let mut steps = Vec::with_capacity(script.steps.len());
    let mut failed = false;
    for (index, step) in script.steps.iter().enumerate() {
        let name = step.title();
        let began = Instant::now();
        runner.evidence = Evidence::default();
        let status = if failed {
            StepStatus::Skipped
        } else {
            let outcome = timeout_at(
                tokio::time::Instant::from_std(deadline),
                runner.execute(&step.action),
            )
            .await;
            match outcome {
                Ok(Ok(())) => StepStatus::Passed,
                Ok(Err(reason)) => StepStatus::Failed(reason),
                Err(_) => StepStatus::Failed("the script --timeout was reached".to_owned()),
            }
        };
        let step_failed = matches!(status, StepStatus::Failed(_));
        failed |= step_failed;
        let mut report = StepReport::new(index, name, status, millis(began.elapsed()));
        step.action_name().clone_into(&mut report.detail.action);
        if step_failed {
            // The resolved values; the raw ones when a variable cannot be resolved.
            let mut params = vars::substitute(&step.params, &runner.vars)
                .unwrap_or_else(|_| step.params.clone());
            redact_params(&mut params);
            report.detail.params = Some(params);
            report.detail.expected = runner.evidence.expected.take();
            report.detail.actual = runner.evidence.actual.take();
        }
        steps.push(report);
    }
    let mut report = ScenarioReport::new(
        script.name.clone(),
        !failed,
        false,
        steps,
        millis(started.elapsed()),
    );
    env!("CARGO_PKG_VERSION").clone_into(&mut report.tool_version);
    report.ocpp_version = String::from(script.protocol.ocpp_version());
    report.started_at = started_at;
    report.source.clone_from(&script.source);
    report
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Runner<'_> {
    #[allow(clippy::too_many_lines, reason = "one arm per script action")]
    async fn execute(&mut self, action: &Action) -> Result<(), String> {
        match action {
            Action::WaitStation {
                station,
                count,
                booted,
                timeout_ms,
            } => {
                let booted = *booted;
                let end = end_of(*timeout_ms);
                let need = count.unwrap_or(1);
                let count = *count;
                let station = self.sub_opt(station.as_deref())?;
                loop {
                    if self.stations_ready(station.as_deref(), count, booted) {
                        return Ok(());
                    }
                    if self.next_event(end).await.is_err() {
                        return Err(match station {
                            Some(station) => format!(
                                "station {station} did not connect within {timeout_ms} ms ({} connected)",
                                self.connected(booted)
                            ),
                            None => format!(
                                "fewer than {need} stations connected within {timeout_ms} ms ({} connected)",
                                self.connected(booted)
                            ),
                        });
                    }
                }
            }
            Action::WaitCall {
                station,
                call,
                payload_contains,
                capture,
                timeout_ms,
            } => {
                let station = self.sub_opt(station.as_deref())?;
                let contains = payload_contains
                    .as_ref()
                    .map(|v| self.sub("payload_contains", v))
                    .transpose()?;
                let end = end_of(*timeout_ms);
                let payload = self
                    .backlog
                    .wait_call(station.as_deref(), call, contains.as_ref(), end)
                    .await
                    .map_err(|lost| match lost {
                        WaitLost::Timeout => {
                            format!("no matching {call} CALL within {timeout_ms} ms")
                        }
                        WaitLost::Truncated(bytes) => format!(
                            "payload truncated ({bytes} bytes): a {call} CALL was too large to match, and the frame history no longer holds it"
                        ),
                        WaitLost::Lagged => format!(
                            "events were lost (the event stream lagged), so a {call} CALL may have been missed"
                        ),
                    })?;
                self.capture(capture, &payload)
            }
            Action::Call {
                station,
                call,
                payload,
                expect_status,
                expect_error,
                expect_payload,
                capture,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let payload = self.sub("payload", payload)?;
                let expect_status = expect_status
                    .as_deref()
                    .map(|s| self.sub_str("expect_status", s))
                    .transpose()?;
                let expect_payload = expect_payload
                    .as_ref()
                    .map(|v| self.sub("expect_payload", v))
                    .transpose()?;
                let timeout = Duration::from_millis(*timeout_ms);
                let sent = self.handle.call_timeout(&station, call, payload, timeout);
                // The engine times the answer; this also bounds the time in the queue.
                let Ok(result) = tokio::time::timeout(timeout + Duration::from_secs(1), sent).await
                else {
                    return Err(format!("{call} was still queued after {timeout_ms} ms"));
                };
                let answer = check_answer(
                    result,
                    call,
                    expect_status.as_deref(),
                    *expect_error,
                    &mut self.evidence,
                )?;
                if let Some(expected) = &expect_payload
                    && !json_subset(expected, &answer)
                {
                    let (expected, answer) = (redacted(expected), redacted(&answer));
                    self.evidence.expected = Some(expected.clone());
                    self.evidence.actual = Some(vars::clip_json(&answer));
                    return Err(format!(
                        "{call}: payload {} does not contain {}",
                        vars::clip_json(&answer),
                        vars::clip_json(&expected)
                    ));
                }
                self.capture(capture, &answer)
            }
            Action::SignCertificate {
                station,
                valid_days,
                expired,
                expect_status,
                expect_error,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let expect_status = expect_status
                    .as_deref()
                    .map(|s| self.sub_str("expect_status", s))
                    .transpose()?;
                let options = SignOptions {
                    valid_days: *valid_days,
                    expired: *expired,
                };
                let timeout = Duration::from_millis(*timeout_ms);
                let sent = self
                    .handle
                    .sign_certificate(&station, options, Some(timeout));
                let Ok(result) = tokio::time::timeout(timeout + Duration::from_secs(1), sent).await
                else {
                    return Err(format!(
                        "CertificateSigned was still queued after {timeout_ms} ms"
                    ));
                };
                check_answer(
                    result,
                    "CertificateSigned",
                    expect_status.as_deref(),
                    *expect_error,
                    &mut self.evidence,
                )
                .map(drop)
            }
            Action::Sleep { ms } => {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
                Ok(())
            }
            Action::Respond {
                call,
                payload,
                station,
                protocol,
            } => {
                let payload = self.sub("payload", payload)?;
                let scope = self.scope(station.as_deref(), protocol.as_deref())?;
                commands::set_rule(self.handle, &scope, call, payload)
            }
            Action::ClearRespond {
                call,
                station,
                protocol,
            } => {
                let scope = self.scope(station.as_deref(), protocol.as_deref())?;
                commands::clear_rule(self.handle, &scope, call);
                Ok(())
            }
            Action::InjectFault {
                call,
                kind,
                payload,
                times,
                station,
                protocol,
                capture_id,
            } => {
                let payload = payload
                    .as_ref()
                    .map(|v| self.sub("payload", v))
                    .transpose()?;
                let scope = self.scope(station.as_deref(), protocol.as_deref())?;
                let id = commands::inject_fault(self.handle, call, *kind, payload, *times, scope)?;
                if let Some(name) = capture_id {
                    self.vars.insert(name, Value::String(id))?;
                }
                Ok(())
            }
            Action::RemoveFault { id } => {
                let id = self.sub_str("id", id)?;
                if self.handle.remove_fault(&id) {
                    Ok(())
                } else {
                    Err(format!("no stored fault has the id {id}"))
                }
            }
            Action::Forget { station } => {
                let station = self.sub_str("station", station)?;
                match self.handle.forget_if_disconnected(&station) {
                    Some(true) => Ok(()),
                    Some(false) => Err(format!("{station} is connected and cannot be forgotten")),
                    None => Err(format!("{station} is unknown")),
                }
            }
            Action::History {
                station,
                limit,
                expect_action,
            } => {
                let station = self.sub_str("station", station)?;
                let entries = self
                    .handle
                    .history_tail(&station, limit.unwrap_or(usize::MAX))
                    .ok_or_else(|| format!("{station} is unknown"))?;
                if let Some(wanted) = expect_action {
                    let wanted = self.sub_str("expect_action", wanted)?;
                    let seen = entries.iter().any(|entry| {
                        matches!(&entry.frame, Frame::Call { action, .. } if *action == wanted)
                    });
                    if !seen {
                        self.evidence.expected = Some(Value::String(wanted.clone()));
                        self.evidence.actual =
                            Some(format!("{} frames, none of {wanted}", entries.len()));
                        return Err(format!("the history of {station} has no {wanted} CALL"));
                    }
                }
                Ok(())
            }
            Action::Rules {
                station,
                expect_actions,
            } => {
                let station = self.sub_opt(station.as_deref())?;
                let mut actions: Vec<String> = self
                    .handle
                    .scoped_rules(station.as_deref())
                    .into_iter()
                    .map(|rule| rule.action)
                    .collect();
                actions.sort();
                if let Some(expected) = expect_actions {
                    let mut expected = expected.clone();
                    expected.sort();
                    if actions != expected {
                        self.evidence.expected = Some(serde_json::json!(expected));
                        self.evidence.actual = Some(serde_json::json!(actions).to_string());
                        return Err("the rules do not match `expect_actions`".to_owned());
                    }
                }
                Ok(())
            }
            Action::Faults {
                station,
                expect_count,
            } => {
                let station = self.sub_opt(station.as_deref())?;
                let count = commands::faults_list(self.handle, station.as_deref()).len();
                if let Some(expected) = expect_count
                    && count != *expected
                {
                    self.evidence.expected = Some(serde_json::json!(expected));
                    self.evidence.actual = Some(count.to_string());
                    return Err(format!("{count} faults are stored, expected {expected}"));
                }
                Ok(())
            }
        }
    }

    /// The scope of a rule or fault step, with `${var}` resolved in the station.
    fn scope(
        &self,
        station: Option<&str>,
        protocol: Option<&str>,
    ) -> Result<kirby_csms_core::Scope, String> {
        let station = self.sub_opt(station)?;
        commands::scope_of(station.as_deref(), protocol)
    }

    fn sub(&self, field: &str, value: &Value) -> Result<Value, String> {
        vars::substitute(value, &self.vars).map_err(|e| format!("`{field}`: {e}"))
    }

    fn sub_str(&self, field: &str, text: &str) -> Result<String, String> {
        vars::substitute_str(text, &self.vars).map_err(|e| format!("`{field}`: {e}"))
    }

    fn sub_opt(&self, station: Option<&str>) -> Result<Option<String>, String> {
        station.map(|s| self.sub_str("station", s)).transpose()
    }

    /// Stores the values of `payload` at the pointers as variables.
    fn capture(
        &mut self,
        capture: &BTreeMap<String, String>,
        payload: &Value,
    ) -> Result<(), String> {
        for (name, pointer) in capture {
            let value =
                vars::capture(payload, pointer).map_err(|e| format!("capture `{name}`: {e}"))?;
            self.vars.insert(name, value)?;
        }
        Ok(())
    }

    /// Connected stations (with `booted`: only those whose BootNotification was tracked).
    fn connected(&self, booted: bool) -> usize {
        self.handle
            .stations()
            .iter()
            .filter(|s| s.connected && self.is_ready(&s.id, booted))
            .count()
    }

    fn is_ready(&self, id: &str, booted: bool) -> bool {
        !booted
            || self
                .handle
                .state(id)
                .is_some_and(|state| state.boot.is_some())
    }

    fn stations_ready(&self, station: Option<&str>, count: Option<usize>, booted: bool) -> bool {
        let named_ok = station.is_none_or(|id| {
            self.handle
                .station(id)
                .is_some_and(|info| info.connected && self.is_ready(id, booted))
        });
        let count_ok = match (station, count) {
            (Some(_), None) => true,
            (_, count) => self.connected(booted) >= count.unwrap_or(1),
        };
        named_ok && count_ok
    }

    /// Waits until the pump saw another event. `Err` when `end` passed or the stream is gone.
    async fn next_event(&mut self, end: tokio::time::Instant) -> Result<(), ()> {
        self.backlog.next_event(end).await
    }
}

fn end_of(timeout_ms: u64) -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_millis(timeout_ms)
}

fn check_answer(
    result: Result<Frame, kirby_csms_core::CsmsError>,
    call: &str,
    expect_status: Option<&str>,
    expect_error: bool,
    evidence: &mut Evidence,
) -> Result<Value, String> {
    match result {
        Ok(Frame::CallResult { payload, .. }) => {
            if expect_error {
                return Err(format!("{call}: expected a CALLERROR, got a CALLRESULT"));
            }
            match expect_status {
                None => Ok(payload),
                Some(expected) => {
                    let actual = payload.get("status").and_then(Value::as_str);
                    if actual == Some(expected) {
                        Ok(payload)
                    } else {
                        evidence.expected = Some(Value::String(expected.to_owned()));
                        evidence.actual =
                            Some(actual.map_or_else(|| vars::clip_json(&payload), vars::clip_text));
                        Err(format!(
                            "{call}: expected status {expected}, got {}",
                            actual.map_or_else(
                                || format!("payload {}", vars::clip_json(&payload)),
                                vars::clip_text
                            )
                        ))
                    }
                }
            }
        }
        Ok(Frame::CallError {
            code, description, ..
        }) => {
            if expect_error {
                Ok(Value::Null)
            } else {
                Err(format!(
                    "{call}: CALLERROR {}: {}",
                    code.as_str(),
                    vars::clip_text(&description)
                ))
            }
        }
        Ok(_) => Err(format!("{call}: unexpected CALL as an answer")),
        Err(error) => Err(error.to_string()),
    }
}

/// `true` if every part of `expected` is present in `actual` (objects are matched by key,
/// arrays element-wise, everything else by equality). Same rule as the station scenarios.
fn json_subset(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => e
            .iter()
            .all(|(key, value)| a.get(key).is_some_and(|v| json_subset(value, v))),
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len() && e.iter().zip(a).all(|(e, a)| json_subset(e, a))
        }
        _ => expected == actual,
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    fn err(text: &str) -> String {
        Script::from_toml(text).unwrap_err()
    }

    #[test]
    fn parses_every_step() {
        let script = Script::from_toml(
            r#"
name = "t"
[[steps]]
action = "wait_station"
count = 2
[[steps]]
action = "wait_call"
call = "Authorize"
payload_contains = { idTag = "A" }
[[steps]]
name = "cfg"
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "K", value = "1" }
expect_status = "Accepted"
[[steps]]
action = "sleep"
ms = 10
[[steps]]
action = "respond"
call = "Authorize"
payload = { idTagInfo = { status = "Blocked" } }
[[steps]]
action = "clear_respond"
call = "Authorize"
[[steps]]
action = "inject_fault"
call = "Heartbeat"
kind = "close"
times = 2
"#,
        )
        .unwrap();
        assert_eq!(script.steps.len(), 7);
        assert_eq!(script.steps[2].title(), "cfg");
        assert_eq!(script.steps[0].title(), "wait_station (>= 2)");
    }

    #[test]
    fn errors_name_the_step() {
        let head = "name = \"t\"\n[[steps]]\naction = \"sleep\"\nms = 1\n[[steps]]\n";
        assert!(err(&format!("{head}action = \"nope\"")).contains("step 2"));
        assert!(err(&format!("{head}action = \"call\"\nstation = \"a\"")).contains("step 2"));
        assert!(err(&format!("{head}action = \"sleep\"\nms = 1\nextra = 1")).contains("step 2"));
        assert!(
            err(&format!(
                "{head}action = \"wait_call\"\ncall = \"X\"\ntimeout_ms = 0"
            ))
            .contains("positive")
        );
        assert!(
            err(&format!(
                "{head}action = \"inject_fault\"\ncall = \"X\"\nkind = \"invalid_payload\""
            ))
            .contains("payload")
        );
        for (call, times) in [("", 1), ("a\\nb", 1), ("X", 0), ("X", 1_000_001)] {
            let text = format!(
                "{head}action = \"inject_fault\"\ncall = \"{call}\"\nkind = \"silence\"\ntimes = {times}"
            );
            assert!(Script::from_toml(&text).is_err(), "{call:?} {times}");
        }
        assert!(err("name = \"t\"").contains("at least one"));
    }

    #[test]
    fn respond_needs_an_object_payload() {
        let head = "name = \"t\"\n[[steps]]\naction = \"respond\"\ncall = \"Heartbeat\"\n";
        for bad in ["payload = 3", "payload = \"x\"", "payload = [1]"] {
            let message = err(&format!("{head}{bad}"));
            assert!(
                message.contains("step 1") && message.contains("table"),
                "{message}"
            );
        }
        assert!(Script::from_toml(&format!("{head}payload = {{ currentTime = \"x\" }}")).is_ok());
    }

    #[tokio::test]
    async fn wait_call_fails_clearly_on_a_truncated_payload() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\npayload_contains = { idTag = \"A\" }\n",
        )
        .unwrap();
        let backlog = Backlog::new(&script);
        backlog.record(inbound(
            "CP-1",
            "Authorize",
            serde_json::json!({"truncated": true, "originalBytes": 70000}),
        ));
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        let out = backlog.wait_call(None, "Authorize", None, end).await;
        assert!(matches!(out, Err(WaitLost::Truncated(70000))));
    }

    #[test]
    fn answers_are_checked() {
        let ok = |status: &str| {
            Ok(Frame::call_result(
                "1",
                serde_json::json!({"status": status}),
            ))
        };
        assert!(
            check_answer(
                ok("Accepted"),
                "X",
                Some("Accepted"),
                false,
                &mut Evidence::default()
            )
            .is_ok()
        );
        assert!(
            check_answer(
                ok("Rejected"),
                "X",
                Some("Accepted"),
                false,
                &mut Evidence::default()
            )
            .is_err()
        );
        assert!(check_answer(ok("Accepted"), "X", None, true, &mut Evidence::default()).is_err());
    }

    #[test]
    fn vars_capture_and_expect_payload_are_validated() {
        let head = "name = \"t\"\n";
        let script = Script::from_toml(&format!(
            "{head}[vars]\nn = 5\ns = \"x\"\nb = true\n[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\ncapture = {{ tag = \"/idTag\", all = \"\" }}\n[[steps]]\naction = \"call\"\nstation = \"CP-${{s}}\"\ncall = \"X\"\nexpect_payload = {{ status = \"Accepted\" }}\ncapture = {{ st = \"/status\" }}\n"
        ))
        .unwrap();
        assert_eq!(script.vars.len(), 3);
        assert_eq!(script.vars.get("n"), Some(&serde_json::json!(5)));
        let step = |body: &str| err(&format!("{head}[[steps]]\n{body}"));
        assert!(
            err(&format!(
                "{head}[vars]\nbad-name = 1\n[[steps]]\naction = \"sleep\"\nms = 1"
            ))
            .contains("bad-name")
        );
        assert!(
            err(&format!(
                "{head}[vars]\nl = [1]\n[[steps]]\naction = \"sleep\"\nms = 1"
            ))
            .contains("`l`")
        );
        assert!(
            step("action = \"wait_call\"\ncall = \"X\"\ncapture = { \"a b\" = \"/x\" }")
                .contains("a b")
        );
        assert!(
            step("action = \"wait_call\"\ncall = \"X\"\ncapture = { a = \"x\" }")
                .contains("JSON pointer")
        );
        assert!(step("action = \"call\"\nstation = \"a\"\ncall = \"X\"\nexpect_error = true\nexpect_payload = {}").contains("exclud"));
        assert!(step("action = \"call\"\nstation = \"a\"\ncall = \"X\"\nexpect_error = true\ncapture = { a = \"/x\" }").contains("exclud"));
    }

    #[test]
    fn answers_return_the_payload() {
        let ok = Ok(Frame::call_result(
            "1",
            serde_json::json!({"status": "Accepted", "n": 1}),
        ));
        let payload =
            check_answer(ok, "X", Some("Accepted"), false, &mut Evidence::default()).unwrap();
        assert_eq!(payload["n"], 1);
    }

    #[test]
    fn backlog_keeps_payload_for_capture_and_returns_it() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\ncapture = { tag = \"/idTag\" }\n",
        )
        .unwrap();
        let backlog = Backlog::new(&script);
        backlog.record(inbound(
            "CP-1",
            "Authorize",
            serde_json::json!({"idTag": "A"}),
        ));
        let got = backlog.take_call(None, "Authorize", None).unwrap();
        assert_eq!(got["idTag"], "A");
    }

    #[test]
    fn substitution_and_capture_failures_have_reasons() {
        let mut vars = Vars::new();
        vars.insert("n", serde_json::json!(5)).unwrap();
        let sub = vars::substitute(&serde_json::json!({"a": "${n}", "b": "x${n}"}), &vars).unwrap();
        assert_eq!(sub, serde_json::json!({"a": 5, "b": "x5"}));
        assert!(
            vars::substitute(&serde_json::json!("${nope}"), &vars)
                .unwrap_err()
                .contains("nope")
        );
        assert!(
            vars::capture(&serde_json::json!({"a": 1}), "/b")
                .unwrap_err()
                .contains("/b")
        );
    }

    fn inbound(station: &str, action: &str, payload: Value) -> CsmsEvent {
        CsmsEvent::Frame {
            station: station.to_owned(),
            ts: chrono::DateTime::UNIX_EPOCH,
            direction: Direction::In,
            frame: Frame::call("1", action, payload),
        }
    }

    #[test]
    fn backlog_keeps_only_what_wait_call_needs() {
        let script = Script::from_toml(
            r#"
name = "t"
[[steps]]
action = "wait_call"
call = "Authorize"
payload_contains = { idTag = "A" }
[[steps]]
action = "wait_call"
call = "Heartbeat"
"#,
        )
        .unwrap();
        let backlog = Backlog::new(&script);
        let big = serde_json::json!({"idTag": "A", "pad": "x".repeat(50_000)});
        backlog.record(inbound("CP-1", "StatusNotification", big.clone()));
        backlog.record(inbound("CP-1", "Authorize", big));
        backlog.record(inbound(
            "CP-1",
            "Heartbeat",
            serde_json::json!({"pad": "y".repeat(50_000)}),
        ));
        {
            let store = backlog.seen.lock().unwrap();
            // The unwanted action is not kept; Heartbeat keeps no payload.
            assert_eq!(store.calls.len(), 2);
            assert_eq!(store.calls[1].payload, Value::Null);
            assert!(store.bytes < 200_000);
        }
        assert!(backlog.take_call(Some("CP-1"), "Heartbeat", None).is_some());
        assert!(backlog.take_call(Some("CP-1"), "Heartbeat", None).is_none());
        let wanted = serde_json::json!({"idTag": "A"});
        assert!(
            backlog
                .take_call(None, "Authorize", Some(&wanted))
                .is_some()
        );
    }

    #[test]
    fn backlog_byte_budget_forgets_the_oldest() {
        let wanted = HashMap::from([("Authorize".to_owned(), true)]);
        let backlog = Backlog::with_wanted(wanted, 150_000);
        for i in 0..20 {
            let pad = "z".repeat(50_000);
            backlog.record(inbound(
                &format!("CP-{i}"),
                "Authorize",
                serde_json::json!({"pad": pad}),
            ));
        }
        let store = backlog.seen.lock().unwrap();
        assert!(store.calls.len() <= 3 && !store.calls.is_empty());
        assert_eq!(store.calls.back().unwrap().station, "CP-19");
    }

    #[tokio::test]
    async fn wait_call_fails_at_once_after_lagged_events() {
        let wanted = HashMap::from([("Authorize".to_owned(), false)]);
        let backlog = Backlog::with_wanted(wanted, 1000);
        let end = tokio::time::Instant::now() + Duration::from_secs(3600);
        let backlog = Arc::new(backlog);
        let waiter = {
            let backlog = Arc::clone(&backlog);
            tokio::spawn(async move { backlog.wait_call(None, "Authorize", None, end).await })
        };
        // Let the wait start, then lose events.
        tokio::time::sleep(Duration::from_millis(50)).await;
        backlog.losses.fetch_add(1, Ordering::Relaxed);
        backlog.wake.notify_one();
        let out = timeout(Duration::from_secs(5), waiter)
            .await
            .expect("must not wait out the step timeout")
            .unwrap();
        assert!(matches!(out, Err(WaitLost::Lagged)));
        // A CALL that did arrive still matches.
        backlog.record(inbound("CP-1", "Authorize", Value::Null));
        let out = backlog.wait_call(None, "Authorize", None, end).await;
        assert!(out.is_ok());
    }

    #[tokio::test]
    async fn an_old_loss_does_not_fail_later_waits() {
        let wanted = HashMap::from([("Authorize".to_owned(), false)]);
        let backlog = Backlog::with_wanted(wanted, 1000);
        backlog.losses.fetch_add(1, Ordering::Relaxed);
        let end = tokio::time::Instant::now() + Duration::from_millis(200);
        let out = backlog.wait_call(None, "Authorize", None, end).await;
        // Not `Lagged`: the wait ran its course and timed out.
        assert!(matches!(out, Err(WaitLost::Timeout)));
        backlog.record(inbound("CP-1", "Authorize", Value::Null));
        assert!(
            backlog
                .wait_call(None, "Authorize", None, end)
                .await
                .is_ok()
        );
    }

    #[test]
    fn consumed_calls_leave_first_when_the_budget_is_full() {
        let wanted = HashMap::from([("Authorize".to_owned(), true)]);
        let backlog = Backlog::with_wanted(wanted, 200_000);
        let pad = |i: usize| serde_json::json!({"pad": "z".repeat(50_000), "i": i});
        backlog.record(inbound("CP-0", "Authorize", pad(0)));
        backlog.record(inbound("CP-1", "Authorize", pad(1)));
        assert!(backlog.take_call(Some("CP-1"), "Authorize", None).is_some());
        backlog.record(inbound("CP-2", "Authorize", pad(2)));
        backlog.record(inbound("CP-3", "Authorize", pad(3)));
        // The oldest unconsumed call survives because the consumed one was dropped first.
        assert!(backlog.take_call(Some("CP-0"), "Authorize", None).is_some());
    }

    #[test]
    fn failure_reasons_clip_peer_values() {
        let big = serde_json::json!({"k": "x".repeat(10_000)});
        let reason = check_answer(
            Ok(Frame::call_result("1", big)),
            "X",
            Some("Accepted"),
            false,
            &mut Evidence::default(),
        )
        .unwrap_err();
        assert!(reason.len() < 400, "{}", reason.len());
        assert!(reason.contains("..."));
    }

    #[test]
    fn a_misspelled_csms_action_is_caught_at_load() {
        let script = |version: Option<&str>, call: &str| {
            let header = version.map_or_else(String::new, |v| format!("ocpp_version = \"{v}\"\n"));
            format!(
                "name = \"t\"\n{header}[[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"{call}\"\n"
            )
        };
        let e = err(&script(Some("2.1"), "RequestStartTransacton"));
        assert!(
            e.contains("step 1") && e.contains("did you mean `RequestStartTransaction`?"),
            "{e}"
        );
        let e = err(&script(Some("1.6"), "RemoteStartTransacton"));
        assert!(e.contains("did you mean `RemoteStartTransaction`?"), "{e}");
        // Without a version the names of every version count.
        let e = err(&script(None, "GetVariabels"));
        assert!(e.contains("did you mean `GetVariables`?"), "{e}");
        Script::from_toml(&script(None, "GetVariables")).unwrap();
        Script::from_toml(&script(Some("2.1"), "RequestStartTransaction")).unwrap();
        // A name like no action of the version is sent as is (negative tests).
        Script::from_toml(&script(Some("2.1"), "Foo")).unwrap();
        Script::from_toml(&script(Some("2.1"), "RemoteStartTransaction")).unwrap();
    }

    #[test]
    fn contract_keys_are_accepted_and_unknown_keys_rejected() {
        let step = "[[steps]]\naction = \"sleep\"\nms = 1\n";
        let script = Script::from_toml(&format!(
            "name = \"t\"\ndescription = \"d\"\nocpp_version = \"1.6\"\nschema = 1\ntags = [\"x\"]\n{step}"
        ))
        .unwrap();
        assert_eq!(script.tags, ["x"]);
        assert_eq!(script.protocol, Protocol::V16);
        let script =
            Script::from_toml(&format!("name = \"t\"\nocpp_version = \"2.0.1\"\n{step}")).unwrap();
        assert_eq!(script.protocol, Protocol::V201);
        let script = Script::from_toml(&format!("name = \"t\"\n{step}")).unwrap();
        assert_eq!(script.protocol, Protocol::V16);
        let script =
            Script::from_toml(&format!("name = \"t\"\nocpp_version = \"2.1\"\n{step}")).unwrap();
        assert_eq!(script.protocol, Protocol::V21);
        let e = err(&format!("name = \"t\"\nocpp_version = \"2.2\"\n{step}"));
        assert!(
            e.contains("OCPP 1.6, 2.0.1 and 2.1 only") && e.contains("2.2"),
            "{e}"
        );
        // The version problem is reported before a schema problem.
        let e = err(&format!(
            "name = \"t\"\nocpp_version = \"2.2\"\nschema = 7\n{step}"
        ));
        assert!(e.contains("OCPP 1.6, 2.0.1 and 2.1 only"), "{e}");
        let e = err(&format!("name = \"t\"\nschema = 7\n{step}"));
        assert!(e.contains("unsupported schema 7"), "{e}");
        let e = err(&format!("name = \"t\"\ntimeout = 5\n{step}"));
        assert!(e.contains("unknown field `timeout`"), "{e}");
        // `wait_boot` belongs to emulator scenarios.
        let e = err(&format!("name = \"t\"\nwait_boot = \"answered\"\n{step}"));
        assert!(e.contains("unknown field `wait_boot`"), "{e}");
        let e = err(&format!("name = \"t\"\nstpes = []\n{step}"));
        assert!(e.contains("did you mean `steps`"), "{e}");
    }

    #[test]
    fn version_keys_win_and_reserved_keys_are_named() {
        let step = "[[steps]]\naction = \"sleep\"\nms = 1\n";
        let e = err(&format!("name = \"t\"\nschema = 2\nfuture = 1\n{step}"));
        assert!(e.contains("unsupported schema 2"), "{e}");
        let e = err(&format!(
            "name = \"t\"\nocpp_version = \"2.2\"\nfuture = 1\n{step}"
        ));
        assert!(e.contains("OCPP 1.6, 2.0.1 and 2.1 only"), "{e}");
        for version in ["2.0.1", "2.1"] {
            let e = err(&format!(
                "name = \"t\"\nocpp_version = \"{version}\"\nfuture = 1\n{step}"
            ));
            assert!(e.contains("unknown field `future`"), "{e}");
        }
        let e = err(&format!("name = \"t\"\nocpp_version = 2.1\n{step}"));
        assert!(e.contains("`ocpp_version` must be a string"), "{e}");
        let e = err(&format!("name = \"t\"\nschema = \"1\"\n{step}"));
        assert!(e.contains("`schema` must be an integer"), "{e}");
        let e = err("name = \"t\"\n[[steps]]\naction = \"sleep\"\nms = 1\nevse = 1\n");
        assert!(e.contains("`evse` is reserved for OCPP 2.x steps"), "{e}");
    }

    #[test]
    fn load_refuses_a_non_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let e = Script::load(dir.path()).unwrap_err();
        assert!(e.contains("cannot read script file"), "{e}");
    }

    #[test]
    fn evidence_secrets_are_redacted_and_params_are_resolved() {
        let key = serde_json::json!({"key": "AuthorizationKey", "value": "0123456789abcdef"});
        let redacted_copy = kirby_ocpp_core::scenario::redacted(&key);
        assert_eq!(redacted_copy["value"], "***");
        assert_eq!(key["value"], "0123456789abcdef");
        let script = Script::from_toml(
            "name = \"t\"\n[vars]\nms = 7\n[[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"ChangeConfiguration\"\npayload = { key = \"AuthorizationKey\", value = \"s3cretvalue\" }\nexpect_payload = { key = \"AuthorizationKey\", value = \"s3cretvalue\" }\ntimeout_ms = 50\n",
        )
        .unwrap();
        let step = &script.steps[0];
        let mut params = vars::substitute(&step.params, &script.vars).unwrap();
        redact_params(&mut params);
        let text = params.to_string();
        assert!(!text.contains("s3cretvalue"), "{text}");
    }

    #[test]
    fn errors_carry_a_position_and_a_suggestion() {
        let e = err("name = \"t\"\n[[steps]]\naction = \"slepe\"\nms = 1\n");
        assert!(e.contains("did you mean `sleep`"), "{e}");
        assert!(e.contains("line 2, column 1"), "{e}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.toml");
        std::fs::write(&path, "name = \"t\"\nbogus = 1\n").unwrap();
        let e = Script::load(&path).unwrap_err();
        assert!(
            e.starts_with(&format!("{}:2:1: invalid script", path.display())),
            "{e}"
        );
    }

    #[test]
    fn step_reports_name_the_action_and_params() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"call\"\nstation = \"CP\"\ncall = \"ChangeConfiguration\"\npayload = { key = \"AuthorizationKey\", value = \"secretsecret\" }\n",
        )
        .unwrap();
        assert_eq!(script.steps[0].action_name(), "call");
        assert_eq!(script.steps[0].params["station"], "CP");
        assert!(script.steps[0].params.get("action").is_none());
    }
}
