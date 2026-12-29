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
//! `disconnect` keeps one station offline until `reconnect` or a `call` with
//! `on_reconnect = true`. Both steps take `station` and an optional `timeout_ms`.
//! Any remaining holds are released before cleanup.
//!
//! Other steps: `wait_call {station?, call, payload_contains?, after?, timeout_ms}`,
//! `expect_no_call {station?, call, payload_contains?, after?, within_ms}`, `sleep {ms}`,
//! `set_time {var, offset_s?, base?}`,
//! `respond {call, payload, station?, protocol?}`, `clear_respond {call, station?, protocol?}`,
//! `inject_fault {call, kind = "call_error"|"silence"|"close"|"invalid_payload"|"result", payload?, times,
//! station?, protocol?, capture_id?}`, `remove_fault {id}`, `forget {station}`,
//! `history {station, limit?, expect_action?}`, `rules {station?, expect_actions?}`,
//! `faults {station?, expect_count?}`, `sign_certificate {station, valid_days?, expired?,
//! expect_status?, expect_error?, timeout_ms}`, `manual_action {text, call or confirm, station?,
//! payload_contains?, capture?, example?, timeout_ms}` (see [`manual`]). Every step takes an
//! optional `name`.
//!
//! `check_schemas = true` at the top level validates the CALLRESULTs of `call` and
//! `sign_certificate` and every inbound CALL against the OCPP schemas of the script's version.
//! A violation or a malformed station message fails the running step.
//!
//! Variables: an optional top-level `[vars]` table (strings, numbers, booleans; `--var`
//! overrides it) and `capture = { name = "/json/pointer" }` on `call` (from the CALLRESULT
//! payload) and `wait_call` (from the matched CALL payload). `${name}` is substituted at run
//! time in `station`, `expect_status` and the JSON of `payload`, `payload_contains`,
//! `expect_payload` and `respond`/`inject_fault` payloads. Action names (`call`) and typed
//! fields (`ms`, `times`, `timeout_ms`, `count`, `booted`) are never substituted; `within_ms`
//! may be one whole `"${name}"`, read when the step runs. `call` also
//! takes `expect_payload = { ... }`: a JSON subset the CALLRESULT payload must contain.
//! `payload_contains` and `expect_payload` take the match operators of emulator scenarios
//! (`$exists`, `$in`, `$or`, ...), checked when the script loads.
//!
//! `wait_call` consumes the CALL it matches (each CALL satisfies at most one `wait_call`), but
//! waits may come in any order: a later wait can match a CALL that arrived before an earlier
//! wait's match. CALLs that arrive while other steps run are kept (the last 10 000). `call` of
//! `wait_call` and `expect_no_call` is one action name or an array of them; `after = "<step
//! name>"` counts only CALLs that arrived after that earlier step started.
//!
//! Optional `[[cleanup]]` steps (same grammar) run after the main steps whether they passed or
//! failed, within what is left of the run's deadline and at least [`CLEANUP_GRACE`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use kirby_csms_core::{
    ConnectedSession, CsmsEvent, CsmsHandle, DeferredSigning, Direction, Frame, OfflineHold, Scope,
    SecurityProfile, SessionId, SignOptions, registry,
};
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use kirby_ocpp_core::scenario::vars::{self, StepInteger, Vars, offset_s, step_integer};
use kirby_ocpp_core::scenario::{
    DEFAULT_MANUAL_TIMEOUT_MS, MAX_MANUAL_TEXT_CHARS, ScenarioReport, StepReport, StepStatus,
    check_contract_keys, check_reserved_keys, closest, line_col, match_json, now_rfc3339,
    read_scenario_file, redact_params, redacted, validate_match, with_suggestion,
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::timeout_at;

use crate::commands;
use crate::headless::Output;

mod backoff;
mod boot;
mod csr;
mod inventory;
pub mod manual;
mod migration;
#[cfg(test)]
mod network_profile_tests;
#[cfg(test)]
mod network_security_tests;
#[cfg(test)]
mod offline_status_tests;
#[cfg(test)]
mod root_inventory_tests;
mod rotation;
#[cfg(test)]
mod security_tests;
mod slot_password;
mod v2g;
mod wire;

pub use self::boot::BootCheck;
pub use self::csr::CsrCheck;
pub use self::manual::{ManualPrompt, Operator};
use self::wire::WirePosition;

/// Longest accepted wait or sleep: one day.
const MAX_WAIT_MS: u64 = 86_400_000;
/// Inbound CALLs remembered for `wait_call`; the oldest are forgotten beyond this.
const SEEN_CAP: usize = 10_000;
/// Approximate bytes of remembered CALLs (names plus kept payloads); the oldest go first.
const SEEN_BYTES: usize = 16 * 1024 * 1024;
/// Least time the `[[cleanup]]` steps get, also when the main steps used up the deadline.
pub const CLEANUP_GRACE: Duration = Duration::from_secs(10);
/// Most action names in one `call` array.
const MAX_CALL_NAMES: usize = 32;

fn default_timeout_ms() -> u64 {
    5_000
}

fn default_wait_station_ms() -> u64 {
    30_000
}

fn default_profile_timeout_ms() -> u64 {
    60_000
}

fn default_manual_timeout_ms() -> u64 {
    DEFAULT_MANUAL_TIMEOUT_MS
}

fn default_times() -> usize {
    1
}

fn default_payload() -> Value {
    Value::Object(serde_json::Map::new())
}

/// `call` of `wait_call` and `expect_no_call`: one action name or an array of them.
fn call_names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        One(String),
        Many(Vec<String>),
    }
    match Names::deserialize(deserializer) {
        Ok(Names::One(name)) => Ok(vec![name]),
        Ok(Names::Many(names)) => Ok(names),
        Err(_) => Err(serde::de::Error::custom(
            "`call` must be an action name or an array of action names",
        )),
    }
}

/// Distinguish an omitted `call` on a confirmation from an explicit empty array.
fn manual_calls<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let calls = call_names(deserializer)?;
    check_calls(&calls).map_err(serde::de::Error::custom)?;
    Ok(calls)
}

fn retry_minimum_s<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<StepInteger<u64>, D::Error> {
    step_integer(
        deserializer,
        "`minimum_s` must be a whole number of seconds or one variable",
    )
}

fn check_retry_minimum(minimum_s: u64, timeout_ms: u64) -> Result<(), String> {
    if minimum_s == 0 || minimum_s.saturating_mul(4_000) >= timeout_ms {
        return Err(
            "check_backoff needs a positive minimum_s and time for four such intervals".to_owned(),
        );
    }
    Ok(())
}

fn window_ms<'de, D: Deserializer<'de>>(deserializer: D) -> Result<StepInteger<u64>, D::Error> {
    step_integer(
        deserializer,
        "`within_ms` must be a number of milliseconds or one variable such as \"${window_ms}\"",
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub name: String,
    /// Declared `[vars]`; `--var` overrides are added with [`Script::set_var`].
    pub vars: Vars,
    pub steps: Vec<Step>,
    /// `[[cleanup]]` steps: run after the main steps whether they passed or failed.
    pub cleanup: Vec<Step>,
    /// Labels from the reserved `tags` key; a suite selects scripts by them (`--tag`,
    /// `--skip-tag`).
    pub tags: Vec<String>,
    /// The OCPP version the header declares (`ocpp_version`); the report names it. A script
    /// without the key reports 1.6. The steps are protocol-neutral either way.
    pub protocol: Protocol,
    /// `check_schemas`: validate the station's answers and CALLs against the schemas of
    /// [`Script::protocol`].
    pub check_schemas: bool,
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

/// Authentication enforced by the listener for an accepted boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authentication {
    Basic,
    MutualTls,
}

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
        /// Keep subsequent call steps for this station on its accepted connection.
        #[serde(default)]
        bind_calls: bool,
        /// Require an accepted boot on this authenticated connection.
        #[serde(default)]
        authentication: Option<Authentication>,
        /// Require automatic certificate signing to be enabled or disabled.
        #[serde(default)]
        signing_ca: Option<bool>,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Close the current session and refuse new connections from this station.
    Disconnect {
        station: String,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    /// Allow a disconnected station back in and wait for its next session.
    Reconnect {
        station: String,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Verify the connection path and active slot after an idle reset.
    CheckProfileSwitch {
        station: String,
        mode: migration::Mode,
        #[serde(default = "default_profile_timeout_ms")]
        timeout_ms: u64,
    },
    /// Request and verify the complete device model report.
    CheckInventory(Box<inventory::Check>),
    /// Measure a successful reconnect, then a refusal and a retry.
    CheckBackoff {
        station: String,
        #[serde(deserialize_with = "retry_minimum_s")]
        minimum_s: StepInteger<u64>,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Wait for an inbound CALL not yet matched by an earlier `wait_call`.
    WaitCall {
        #[serde(default)]
        station: Option<String>,
        /// Any of these actions matches.
        #[serde(deserialize_with = "call_names")]
        call: Vec<String>,
        #[serde(default)]
        payload_contains: Option<Value>,
        /// Only CALLs that arrived after the step of this name started.
        #[serde(default)]
        after: Option<String>,
        /// Variable name -> JSON pointer into the matched CALL payload.
        #[serde(default)]
        capture: BTreeMap<String, String>,
        /// Validate a SignCertificate request and follow its reply.
        #[serde(default)]
        csr: Option<CsrCheck>,
        /// Validate a boot response and the registration state of this connection.
        #[serde(default)]
        boot: Option<BootCheck>,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    /// Pass when no matching CALL arrives within `within_ms` (from the start of the `after`
    /// step, or of this step). Confirmation and reconnect steps extend the window by
    /// the time they took.
    ExpectNoCall {
        #[serde(default)]
        station: Option<String>,
        #[serde(deserialize_with = "call_names")]
        call: Vec<String>,
        #[serde(default)]
        payload_contains: Option<Value>,
        #[serde(default)]
        after: Option<String>,
        #[serde(deserialize_with = "window_ms")]
        within_ms: StepInteger<u64>,
    },
    /// Send a CALL and check its answer.
    Call {
        station: String,
        call: String,
        /// Reconnect first and send this CALL before answering any queued station CALL.
        #[serde(default)]
        on_reconnect: bool,
        /// Anchor later waits to this reply on this connection.
        #[serde(default)]
        mark_reply: bool,
        /// Generate an in-memory credential for a disposable network slot.
        #[serde(default)]
        generate_slot_password: bool,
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
    /// On loopback, change the test password and require a new authenticated session.
    RotateBasicPassword {
        station: String,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Request a full inventory and renew each advertised SECC's V2G certificate.
    RenewV2gCertificates {
        station: String,
        request_id: i32,
        #[serde(default = "default_wait_station_ms")]
        timeout_ms: u64,
    },
    /// Hold a connection's accepted signing requests for a delayed reply.
    DeferSigning {
        station: String,
    },
    /// Deliver the delayed certificates in the order of the requests.
    DeliverCertificates {
        station: String,
        count: usize,
        #[serde(default = "default_times")]
        min_accepted: usize,
        #[serde(default = "default_wait_station_ms")]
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
    /// Set the variable `var` to a date-time: `base` (an RFC 3339 date-time, usually a
    /// `${name}` captured from the station; the central system's clock when absent) plus
    /// `offset_s` seconds, which may be negative.
    SetTime {
        var: String,
        #[serde(default, deserialize_with = "offset_s")]
        offset_s: StepInteger<i64>,
        #[serde(default)]
        base: Option<String>,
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
    /// Ask for an action at the station (a person, or the run's [`Operator`]), then wait for
    /// the CALL it causes, or ask for confirmation of a local action without a CALL.
    #[serde(rename = "manual_action")]
    Manual {
        text: String,
        #[serde(default, deserialize_with = "manual_calls")]
        call: Vec<String>,
        #[serde(default)]
        confirm: bool,
        #[serde(default)]
        station: Option<String>,
        #[serde(default)]
        payload_contains: Option<Value>,
        /// Variable name -> JSON pointer into the matched CALL payload.
        #[serde(default)]
        capture: BTreeMap<String, String>,
        /// An emulator step that does the same (`{ action = "plug", evse = 1 }`), handed to the
        /// operator.
        #[serde(default)]
        example: Option<Value>,
        #[serde(default = "default_manual_timeout_ms")]
        timeout_ms: u64,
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
    check_schemas: bool,
    #[serde(default)]
    vars: toml::Table,
    #[serde(default)]
    steps: Vec<toml::Spanned<toml::Table>>,
    #[serde(default)]
    cleanup: Vec<toml::Spanned<toml::Table>>,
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
    pub fn needs_confirmation(&self) -> bool {
        self.steps
            .iter()
            .chain(&self.cleanup)
            .any(|step| matches!(step.action, Action::Manual { confirm: true, .. }))
    }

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
        // (label, offset) of every step, main steps first, for errors that span steps.
        let mut places = Vec::with_capacity(raw.steps.len() + raw.cleanup.len());
        let mut parse_all = |tables: Vec<toml::Spanned<toml::Table>>, prefix: &str| {
            tables
                .into_iter()
                .enumerate()
                .map(|(i, table)| {
                    let offset = table.span().start;
                    let label = format!("{prefix} {}", i + 1);
                    let step = parse_step(table.into_inner(), declared).map_err(|e| Located {
                        message: format!("{label}: {e}"),
                        offset: Some(offset),
                    })?;
                    places.push((label, offset));
                    Ok(step)
                })
                .collect::<Result<Vec<_>, Located>>()
        };
        let steps = parse_all(raw.steps, "step")?;
        let cleanup = parse_all(raw.cleanup, "cleanup step")?;
        check_after(steps.iter().chain(&cleanup)).map_err(|(at, message)| {
            let (label, offset) = places
                .get(at)
                .map_or((String::new(), None), |(label, offset)| {
                    (label.clone(), Some(*offset))
                });
            Located {
                message: format!("{label}: {message}"),
                offset,
            }
        })?;
        Ok(Self {
            name: raw.name,
            vars: script_vars,
            steps,
            cleanup,
            tags: raw.tags,
            protocol,
            check_schemas: raw.check_schemas,
            source: None,
        })
    }

    /// Sets (or replaces) a variable from `--var`, `written` being the value as typed. A
    /// variable whose `[vars]` default is a string stays a string (`--var interval=1` gives
    /// `"1"` for a configuration value that OCPP sends as text); otherwise numbers and
    /// booleans keep their type and their written form.
    ///
    /// # Errors
    /// The name is not valid.
    pub fn set_var(&mut self, name: &str, value: Value, written: &str) -> Result<(), String> {
        if matches!(self.vars.get(name), Some(Value::String(_))) {
            return self.vars.insert(name, Value::String(written.to_owned()));
        }
        match value {
            Value::Number(_) => self.vars.insert_with_text(name, value, written.to_owned()),
            other => self.vars.insert(name, other),
        }
    }

    /// Whether `--var name=...` changes anything: the script declares the variable in
    /// `[vars]` or a step (main or cleanup) mentions `${name}`.
    pub fn uses_variable(&self, name: &str) -> bool {
        fn mentions(value: &Value, needle: &str) -> bool {
            match value {
                Value::String(text) => text.contains(needle),
                Value::Array(items) => items.iter().any(|item| mentions(item, needle)),
                Value::Object(fields) => fields.values().any(|item| mentions(item, needle)),
                _ => false,
            }
        }
        if self.vars.get(name).is_some() {
            return true;
        }
        let needle = format!("${{{name}}}");
        self.steps
            .iter()
            .chain(&self.cleanup)
            .any(|step| mentions(&step.params, &needle))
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
    if let Action::Call {
        call, mark_reply, ..
    } = &action
    {
        if *mark_reply && name.is_none() {
            return Err("`mark_reply` needs a named `call` step".to_owned());
        }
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
            booted,
            bind_calls,
            authentication,
            timeout_ms,
            ..
        } => {
            check_wait(*timeout_ms)?;
            if *bind_calls && (station.is_none() || count.is_some() || !booted) {
                return bad("`bind_calls` requires `station` and `booted = true` without `count`");
            }
            if authentication.is_some() && (station.is_none() || count.is_some() || !booted) {
                return bad(
                    "`authentication` requires `station` and `booted = true` without `count`",
                );
            }
            if *count == Some(0) {
                return bad("`count` must be 1 or more");
            }
            if station.as_deref() == Some("") {
                return bad("`station` must not be empty");
            }
        }
        Action::CheckInventory(check) => {
            check_wait(check.timeout_ms)?;
            check.validate()?;
        }
        Action::CheckBackoff {
            station,
            minimum_s,
            timeout_ms,
        } => {
            check_wait(*timeout_ms)?;
            if station.is_empty() {
                return bad("`station` must not be empty");
            }
            if let StepInteger::Literal(seconds) = minimum_s {
                check_retry_minimum(*seconds, *timeout_ms)?;
            }
        }
        Action::Disconnect {
            station,
            timeout_ms,
        }
        | Action::Reconnect {
            station,
            timeout_ms,
        }
        | Action::CheckProfileSwitch {
            station,
            timeout_ms,
            ..
        }
        | Action::RotateBasicPassword {
            station,
            timeout_ms,
        }
        | Action::RenewV2gCertificates {
            station,
            timeout_ms,
            ..
        } => {
            check_wait(*timeout_ms)?;
            if station.is_empty() {
                return bad("`station` must not be empty");
            }
        }
        Action::WaitCall {
            station,
            call,
            payload_contains,
            after,
            timeout_ms,
            capture,
            csr,
            boot,
        } => {
            check_wait(*timeout_ms)?;
            check_calls(call)?;
            if let Some(check) = csr {
                check.validate(station.as_deref(), call)?;
            }
            if let Some(check) = boot {
                check.validate(station.as_deref(), call)?;
            }
            check_after_name(after.as_deref())?;
            check_pattern("payload_contains", payload_contains.as_ref())?;
            check_captures(capture)?;
        }
        Action::ExpectNoCall {
            station,
            call,
            payload_contains,
            after,
            within_ms,
        } => {
            match *within_ms {
                StepInteger::Literal(0) => return bad("`within_ms` must be positive"),
                StepInteger::Literal(ms) if ms > MAX_WAIT_MS => {
                    return bad("`within_ms` must be at most 86400000 (one day)");
                }
                _ => {}
            }
            if station.as_deref() == Some("") {
                return bad("`station` must not be empty");
            }
            check_calls(call)?;
            check_after_name(after.as_deref())?;
            check_pattern("payload_contains", payload_contains.as_ref())?;
        }
        Action::Call {
            station,
            call,
            generate_slot_password,
            on_reconnect,
            timeout_ms,
            expect_status,
            expect_error,
            expect_payload,
            capture,
            ..
        } => {
            check_wait(*timeout_ms)?;
            check_captures(capture)?;
            if *generate_slot_password
                && (*on_reconnect || !matches!(call.as_str(), "SetNetworkProfile" | "SetVariables"))
            {
                return bad(
                    "generate_slot_password requires SetNetworkProfile or SetVariables on an existing connection",
                );
            }
            if *expect_error && (expect_payload.is_some() || !capture.is_empty()) {
                return bad("`expect_error` excludes `expect_payload` and `capture`");
            }
            if station.is_empty() || call.is_empty() {
                return bad("`station` and `call` must not be empty");
            }
            if *expect_error && expect_status.is_some() {
                return bad("`expect_status` and `expect_error` exclude each other");
            }
            check_pattern("expect_payload", expect_payload.as_ref())?;
        }
        Action::DeferSigning { station } => {
            if station.is_empty() {
                return bad("`station` must not be empty");
            }
        }
        Action::DeliverCertificates {
            station,
            count,
            min_accepted,
            timeout_ms,
        } => {
            check_wait(*timeout_ms)?;
            if station.is_empty() {
                return bad("`station` must not be empty");
            }
            if !(1..=kirby_csms_core::MAX_DEFERRED_REQUESTS).contains(count) || min_accepted > count
            {
                return bad("`count` must be 1 to 8 and `min_accepted` must not exceed it");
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
        Action::SetTime { var, offset_s, .. } => {
            offset_s.check_time(var)?;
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
        Action::Manual {
            text,
            call,
            confirm,
            station,
            payload_contains,
            capture,
            example,
            timeout_ms,
        } => {
            check_wait(*timeout_ms)?;
            check_manual_text(text, !text.contains("${"))?;
            if *confirm {
                if !call.is_empty() || payload_contains.is_some() || !capture.is_empty() {
                    return bad(
                        "`confirm = true` cannot be combined with `call`, `payload_contains` or `capture`",
                    );
                }
            } else if call.is_empty() {
                return bad(
                    "missing field `call`: specify a CALL or use `confirm = true` for a local action",
                );
            }
            if station.as_deref() == Some("") {
                return bad("`station` must not be empty");
            }
            check_pattern("payload_contains", payload_contains.as_ref())?;
            check_captures(capture)?;
            if let Some(example) = example {
                check_example(example)?;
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

/// Checks the `after` keys of all steps (main steps, then cleanup steps): each names an
/// earlier step, and step names are unique once any step uses `after`. The error carries the
/// position of the offending step.
fn check_after<'a>(steps: impl Iterator<Item = &'a Step> + Clone) -> Result<(), (usize, String)> {
    if steps.clone().all(|step| step.after().is_none()) {
        return Ok(());
    }
    let mut positions: HashMap<&str, usize> = HashMap::new();
    for (at, step) in steps.clone().enumerate() {
        if let Some(name) = step.name.as_deref()
            && positions.insert(name, at).is_some()
        {
            return Err((
                at,
                format!(
                    "another step is also named \"{}\"; step names must be unique when a step uses `after`",
                    sanitize_call(name)
                ),
            ));
        }
    }
    for (at, step) in steps.enumerate() {
        let Some(after) = step.after() else {
            continue;
        };
        match positions.get(after) {
            Some(&target) if target < at => {}
            Some(&target) if target == at => {
                return Err((
                    at,
                    "`after` must name an earlier step, not this one".to_owned(),
                ));
            }
            Some(_) => {
                return Err((
                    at,
                    format!(
                        "`after = \"{}\"` names a later step; it must name an earlier one",
                        sanitize_call(after)
                    ),
                ));
            }
            None => {
                return Err((
                    at,
                    format!(
                        "`after = \"{}\"` names no step of this script",
                        sanitize_call(after)
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Checks the action names of a `call` array.
fn check_calls(calls: &[String]) -> Result<(), String> {
    if calls.is_empty() || calls.len() > MAX_CALL_NAMES {
        return Err(format!("`call` needs 1 to {MAX_CALL_NAMES} action names"));
    }
    if calls.iter().any(String::is_empty) {
        return Err("`call` must not be empty".to_owned());
    }
    Ok(())
}

/// Checks a `payload_contains` or `expect_payload` pattern (variables allowed as operands).
fn check_pattern(field: &str, pattern: Option<&Value>) -> Result<(), String> {
    match pattern {
        Some(pattern) => validate_match(pattern, true).map_err(|e| format!("`{field}`: {e}")),
        None => Ok(()),
    }
}

/// Checks the `text` of a `manual_action`: not blank, and (when `full`, i.e. without
/// variables or after substitution) at most [`MAX_MANUAL_TEXT_CHARS`] characters.
fn check_manual_text(text: &str, full: bool) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("`text` must not be empty".to_owned());
    }
    if full && text.chars().count() > MAX_MANUAL_TEXT_CHARS {
        return Err(format!(
            "`text` must be at most {MAX_MANUAL_TEXT_CHARS} characters"
        ));
    }
    Ok(())
}

/// Checks the shape of a `manual_action` `example`: a table naming an emulator step with a
/// string `action`. The step itself is the operator's business.
fn check_example(example: &Value) -> Result<(), String> {
    let Some(table) = example.as_object() else {
        return Err(
            "`example` must be a table: an emulator step such as { action = \"plug\", evse = 1 }"
                .to_owned(),
        );
    };
    match table.get("action") {
        Some(Value::String(action)) if !action.trim().is_empty() => Ok(()),
        Some(Value::String(_)) => Err("`example.action` must not be empty".to_owned()),
        Some(_) => Err("`example.action` must be a string".to_owned()),
        None => Err(
            "`example` needs an `action`: an emulator step such as { action = \"plug\", evse = 1 }"
                .to_owned(),
        ),
    }
}

fn check_after_name(after: Option<&str>) -> Result<(), String> {
    if after.is_some_and(str::is_empty) {
        return Err("`after` must not be empty".to_owned());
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
    /// The step named by `after`, if the action takes one.
    pub fn after(&self) -> Option<&str> {
        match &self.action {
            Action::WaitCall { after, .. } | Action::ExpectNoCall { after, .. } => after.as_deref(),
            _ => None,
        }
    }

    /// The action's snake_case name.
    pub fn action_name(&self) -> &'static str {
        match &self.action {
            Action::WaitStation { .. } => "wait_station",
            Action::Disconnect { .. } => "disconnect",
            Action::Reconnect { .. } => "reconnect",
            Action::CheckProfileSwitch { .. } => "check_profile_switch",
            Action::CheckInventory(_) => "check_inventory",
            Action::CheckBackoff { .. } => "check_backoff",
            Action::WaitCall { .. } => "wait_call",
            Action::ExpectNoCall { .. } => "expect_no_call",
            Action::Call { .. } => "call",
            Action::RotateBasicPassword { .. } => "rotate_basic_password",
            Action::RenewV2gCertificates { .. } => "renew_v2g_certificates",
            Action::DeferSigning { .. } => "defer_signing",
            Action::DeliverCertificates { .. } => "deliver_certificates",
            Action::SignCertificate { .. } => "sign_certificate",
            Action::Sleep { .. } => "sleep",
            Action::SetTime { .. } => "set_time",
            Action::Respond { .. } => "respond",
            Action::ClearRespond { .. } => "clear_respond",
            Action::InjectFault { .. } => "inject_fault",
            Action::RemoveFault { .. } => "remove_fault",
            Action::Forget { .. } => "forget",
            Action::History { .. } => "history",
            Action::Rules { .. } => "rules",
            Action::Faults { .. } => "faults",
            Action::Manual { .. } => "manual_action",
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
            Action::Disconnect { station, .. } => format!("disconnect {station}"),
            Action::Reconnect { station, .. } => format!("reconnect {station}"),
            Action::CheckProfileSwitch { station, .. } => format!("check_profile_switch {station}"),
            Action::CheckInventory(check) => format!("check_inventory {}", check.station),
            Action::CheckBackoff { station, .. } => format!("check_backoff {station}"),
            Action::WaitCall { station, call, .. } => match station {
                Some(station) => format!("wait_call {station} {}", call.join("|")),
                None => format!("wait_call {}", call.join("|")),
            },
            Action::ExpectNoCall { station, call, .. } => match station {
                Some(station) => format!("expect_no_call {station} {}", call.join("|")),
                None => format!("expect_no_call {}", call.join("|")),
            },
            Action::Call {
                station,
                call,
                on_reconnect: true,
                ..
            } => {
                format!("call {station} {call} on reconnect")
            }
            Action::Call { station, call, .. } => format!("call {station} {call}"),
            Action::RotateBasicPassword { station, .. } => {
                format!("rotate_basic_password {station}")
            }
            Action::RenewV2gCertificates { station, .. } => {
                format!("renew_v2g_certificates {station}")
            }
            Action::DeferSigning { station } => format!("defer_signing {station}"),
            Action::DeliverCertificates { station, .. } => {
                format!("deliver_certificates {station}")
            }
            Action::SignCertificate { station, .. } => format!("sign_certificate {station}"),
            Action::Sleep { ms } => format!("sleep {ms} ms"),
            Action::SetTime { var, offset_s, .. } => match offset_s {
                StepInteger::Literal(s) => format!("set_time {var} {s:+} s"),
                StepInteger::Var(name) => format!("set_time {var} ${{{name}}} s"),
            },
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
            Action::Manual {
                station,
                call,
                confirm,
                ..
            } => {
                let target = if *confirm {
                    "confirm".to_owned()
                } else {
                    call.join("|")
                };
                match station {
                    Some(station) => format!("manual_action {station} {target}"),
                    None => format!("manual_action {target}"),
                }
            }
        }
    }
}

/// An inbound CALL seen by the pump.
#[derive(Debug)]
struct Seen {
    station: String,
    action: String,
    /// When the server received it (the event time).
    at: DateTime<Utc>,
    wire: Option<WirePosition>,
    /// `Null` unless a `wait_call` for this action matches on the payload, or an
    /// `expect_no_call` names the action.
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
    /// Keep a bounded record of discarded, unconsumed CALLs without their payloads.
    evicted: VecDeque<(DateTime<Utc>, String, String)>,
    /// Time range of evictions whose station and action we no longer know.
    lost_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

impl SeenStore {
    fn forget_at(&mut self, at: DateTime<Utc>) {
        let (first, last) = self.lost_range.get_or_insert((at, at));
        *first = (*first).min(at);
        *last = (*last).max(at);
    }

    fn evict(&mut self, old: Seen) {
        const RECENT: usize = 128;
        self.bytes = self.bytes.saturating_sub(old.bytes);
        // A script may name arbitrarily long actions. Keep only short names here.
        if old.action.len() > 128 {
            self.forget_at(old.at);
            return;
        }
        if self.evicted.len() == RECENT
            && let Some((at, ..)) = self.evicted.pop_front()
        {
            self.forget_at(at);
        }
        self.evicted.push_back((old.at, old.station, old.action));
    }

    fn lost_call(&self, want: &Want<'_>, from: DateTime<Utc>, until: DateTime<Utc>) -> bool {
        self.lost_range
            .is_some_and(|(first, last)| first <= until && last >= from)
            || self.evicted.iter().any(|(at, station, action)| {
                (from..=until).contains(at)
                    && want.station.is_none_or(|id| id == station)
                    && want.calls.contains(action)
            })
    }
}

/// What the pump task collects while steps run.
struct Backlog {
    seen: Mutex<SeenStore>,
    /// Actions some `wait_call` or `expect_no_call` names -> whether the payload is kept (a
    /// `wait_call` matches on it or captures from it, or an `expect_no_call` shows it). Other
    /// CALLs are not remembered at all.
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
    /// With `check_schemas`: the schemas every inbound CALL is validated against.
    schemas: Option<Arc<SchemaRegistry>>,
    /// Schema violations not yet reported by a step, oldest first.
    findings: Mutex<VecDeque<Finding>>,
    /// Signalled when a finding is queued (the single waiter is the runner).
    found: Notify,
}

/// Most schema violations queued at once; later ones are dropped (each one fails a step, and
/// the first failure ends the main steps).
const FINDINGS_CAP: usize = 32;

/// A schema violation that fails a step: its reason and evidence.
#[derive(Debug, Clone, PartialEq)]
struct Finding {
    reason: String,
    expected: String,
    actual: String,
}

/// How diagnostics name a version: `OCPP 1.6J`, `OCPP 2.0.1`, `OCPP 2.1`.
fn version_label(protocol: Protocol) -> String {
    match protocol {
        Protocol::V16 => "OCPP 1.6J".to_owned(),
        other => format!("OCPP {}", other.ocpp_version()),
    }
}

/// The protocol a station negotiated on its current (or last) connection: 1.6 when it
/// negotiated none or one this build does not know; `None` for an unknown station.
fn station_protocol(handle: &CsmsHandle, station: &str) -> Option<Protocol> {
    handle.station(station).map(|info| {
        info.subprotocol
            .as_deref()
            .and_then(Protocol::from_token)
            .unwrap_or(Protocol::V16)
    })
}

/// Why `wait_call` gave up.
enum WaitLost {
    Timeout,
    Lagged,
    /// The payload was cut by the event size limit and is no longer in the history.
    Truncated(u64),
}

/// What a `wait_call` or `expect_no_call` looks for.
struct Want<'a> {
    station: Option<&'a str>,
    /// Any of these actions.
    calls: &'a [String],
    contains: Option<&'a Value>,
    /// Only CALLs received at or after this time.
    since: Option<DateTime<Utc>>,
}

impl Want<'_> {
    fn fits(&self, seen: &Seen) -> bool {
        !seen.consumed
            && self.calls.contains(&seen.action)
            && self.station.is_none_or(|id| seen.station == id)
            && self.since.is_none_or(|since| seen.at >= since)
    }
}

/// When a step started, for `after` and the window of `expect_no_call`.
#[derive(Debug, Clone, Copy)]
struct Mark {
    at: DateTime<Utc>,
    /// A named authenticated boot also constrains the following wait to this connection.
    boot_session: Option<SessionId>,
    /// A named reply also carries the sequence and the connection of that frame.
    wire: Option<WirePosition>,
    instant: tokio::time::Instant,
    /// Keep observing for the full interval after confirmation or reconnection.
    window_extension: Duration,
    /// The event-loss count then.
    losses: u64,
}

/// A CALL that arrived inside the window of an `expect_no_call`.
struct Unwanted {
    station: String,
    action: String,
    /// The kept payload; `None` when it was cut by the event size limit.
    payload: Option<Value>,
    /// Milliseconds after the window opened.
    after_ms: i64,
}

/// What a timed-out wait saw instead of a match.
#[derive(Debug, PartialEq)]
enum Unmatched {
    /// The newest unconsumed CALL of a named action (station and `after` mark respected) whose
    /// payload did not match; `payload` is `None` when it was cut by the event size limit.
    Newest {
        station: String,
        action: String,
        payload: Option<Value>,
    },
    /// Such CALLs arrived, but earlier steps took every one.
    AllTaken,
    /// None arrived.
    None,
}

/// Why `expect_no_call` failed.
enum NoCallFailed {
    Arrived(Unwanted),
    Lagged,
    Evicted,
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
        for step in script.steps.iter().chain(&script.cleanup) {
            let (calls, needs_payload) = match &step.action {
                Action::CheckInventory(_) => {
                    wanted.insert("NotifyReport".to_owned(), true);
                    continue;
                }
                Action::RenewV2gCertificates { .. } => {
                    for call in ["NotifyReport", "SignCertificate"] {
                        wanted.insert(call.to_owned(), true);
                    }
                    continue;
                }
                // A CSR needs the signed request. An unexpected CALL is failure evidence.
                Action::WaitCall {
                    call, csr: Some(_), ..
                }
                | Action::WaitCall {
                    call,
                    boot: Some(_),
                    ..
                }
                | Action::ExpectNoCall { call, .. } => (call, true),
                Action::WaitCall {
                    call,
                    payload_contains,
                    capture,
                    ..
                }
                | Action::Manual {
                    call,
                    payload_contains,
                    capture,
                    ..
                } => (call, payload_contains.is_some() || !capture.is_empty()),
                _ => continue,
            };
            for call in calls {
                *wanted.entry(call.clone()).or_default() |= needs_payload;
            }
        }
        let mut backlog = Self::with_wanted(wanted, SEEN_BYTES);
        if script.check_schemas {
            match SchemaRegistry::for_protocol(script.protocol) {
                Ok(schemas) => backlog.schemas = Some(schemas),
                // Nothing can be checked: the first step that runs says so.
                Err(error) => backlog.push_finding(Finding {
                    reason: format!("check_schemas: {error}"),
                    expected: format!("the {} schemas", version_label(script.protocol)),
                    actual: error.to_string(),
                }),
            }
        }
        backlog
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
            schemas: None,
            findings: Mutex::new(VecDeque::new()),
            found: Notify::new(),
        }
    }

    fn push_finding(&self, finding: Finding) {
        let mut findings = self.findings.lock().unwrap_or_else(PoisonError::into_inner);
        if findings.len() < FINDINGS_CAP {
            findings.push_back(finding);
        }
        drop(findings);
        self.found.notify_one();
    }

    /// The oldest schema violation no step reported yet.
    fn take_finding(&self) -> Option<Finding> {
        self.findings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    /// Waits for the next schema violation.
    async fn next_finding(&self) -> Finding {
        loop {
            if let Some(finding) = self.take_finding() {
                return finding;
            }
            // `notify_one` keeps a permit when nobody waits, so a finding queued between the
            // check and this wait is not missed.
            self.found.notified().await;
        }
    }

    /// Whether the CALLs of `station` are checked: it negotiated the script's version. Without
    /// a handle (unit tests) every station is.
    fn checks_station(&self, schemas: &SchemaRegistry, station: &str) -> bool {
        self.handle.as_ref().is_none_or(|handle| {
            station_protocol(handle, station).is_none_or(|protocol| protocol == schemas.protocol())
        })
    }

    /// Validates an inbound CALL and queues a finding when it is invalid (or too large to
    /// check).
    fn check_request(
        &self,
        schemas: &SchemaRegistry,
        station: &str,
        action: &str,
        payload: &Value,
        truncated: Option<u64>,
    ) {
        let expected = format!(
            "a {} request valid against the {} schema",
            sanitize_call(action),
            version_label(schemas.protocol())
        );
        let finding = if let Some(bytes) = truncated {
            Finding {
                reason: format!(
                    "check_schemas: a {} CALL from {} ({bytes} bytes) was too large to check, and the frame history no longer holds it",
                    sanitize_call(action),
                    sanitize_call(station)
                ),
                expected,
                actual: format!("payload truncated ({bytes} bytes)"),
            }
        } else {
            let Err(violation) = schemas.validate_request(action, payload) else {
                return;
            };
            Finding {
                reason: format!(
                    "check_schemas: the {} CALL from {} is invalid: {}",
                    sanitize_call(action),
                    sanitize_call(station),
                    vars::clip_text(&violation.to_string())
                ),
                expected,
                actual: vars::clip_json(&redacted(payload)),
            }
        };
        self.push_finding(finding);
    }

    /// Waits for a matching CALL and returns its payload (`Null` unless the action's payload
    /// is kept). Fails at once when events were lost after this wait started and nothing matches:
    /// the CALL may be among the lost ones, so waiting out the timeout would only stall.
    #[cfg(test)]
    async fn wait_call(
        &self,
        station: Option<&str>,
        call: &str,
        payload_contains: Option<&Value>,
        end: tokio::time::Instant,
    ) -> Result<Value, WaitLost> {
        let calls = [call.to_owned()];
        let want = Want {
            station,
            calls: &calls,
            contains: payload_contains,
            since: None,
        };
        self.wait_for(&want, end).await.map(|(payload, ..)| payload)
    }

    /// [`Backlog::wait_call`] for any of several actions, optionally only CALLs received
    /// since a mark.
    async fn wait_for(
        &self,
        want: &Want<'_>,
        end: tokio::time::Instant,
    ) -> Result<(Value, DateTime<Utc>, Option<WirePosition>), WaitLost> {
        let started_at = self.losses.load(Ordering::Relaxed);
        loop {
            if let Some(found) = self.take(want) {
                return Ok(found);
            }
            if let Some(bytes) = self.take_truncated(want) {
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

    /// Waits until `within` after `mark` and fails as soon as a CALL that fits `want` arrives
    /// in that window (CALLs an earlier `wait_call` took do not count). `want.since` is the
    /// mark. Events lost since the mark fail it too: the CALL may be among them.
    async fn expect_none(
        &self,
        want: &Want<'_>,
        mark: Mark,
        within: Duration,
    ) -> Result<(), NoCallFailed> {
        let end = mark.instant + within;
        let until = TimeDelta::from_std(within)
            .ok()
            .and_then(|delta| mark.at.checked_add_signed(delta))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        loop {
            if let Some(failure) = self.find_unwanted(want, mark.at, until) {
                return Err(failure);
            }
            if self.losses.load(Ordering::Relaxed) != mark.losses {
                return Err(NoCallFailed::Lagged);
            }
            if tokio::time::Instant::now() >= end {
                return Ok(());
            }
            if self.closed.load(Ordering::Relaxed) {
                // Nothing can arrive any more: wait out the window.
                tokio::time::sleep_until(end).await;
            } else {
                let _ = self.next_event(end).await;
            }
        }
    }

    /// Find a matching CALL or report lost evidence. A truncated payload cannot
    /// establish that the CALL failed to match.
    fn find_unwanted(
        &self,
        want: &Want<'_>,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Option<NoCallFailed> {
        let store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        store
            .calls
            .iter()
            .find(|seen| {
                want.fits(seen)
                    && seen.at <= until
                    && (seen.truncated.is_some()
                        || want
                            .contains
                            .is_none_or(|pattern| match_json(pattern, &seen.payload)))
            })
            .map(|seen| Unwanted {
                station: seen.station.clone(),
                action: seen.action.clone(),
                payload: seen.truncated.is_none().then(|| seen.payload.clone()),
                after_ms: (seen.at - from).num_milliseconds(),
            })
            .map(NoCallFailed::Arrived)
            .or_else(|| {
                store
                    .lost_call(want, from, until)
                    .then_some(NoCallFailed::Evicted)
            })
    }

    /// Why nothing matched `want` when a wait timed out: the newest unconsumed CALL that fits
    /// it except for the payload, or whether fitting CALLs arrived but earlier steps took them.
    fn unmatched(&self, want: &Want<'_>) -> Unmatched {
        let store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(seen) = store.calls.iter().rev().find(|seen| want.fits(seen)) {
            return Unmatched::Newest {
                station: seen.station.clone(),
                action: seen.action.clone(),
                payload: seen.truncated.is_none().then(|| seen.payload.clone()),
            };
        }
        let taken = store.calls.iter().any(|seen| {
            seen.consumed
                && want.calls.contains(&seen.action)
                && want.station.is_none_or(|id| seen.station == id)
                && want.since.is_none_or(|since| seen.at >= since)
        });
        if taken {
            Unmatched::AllTaken
        } else {
            Unmatched::None
        }
    }

    fn record(&self, event: CsmsEvent) {
        // Malformed input has no parsed payload to redact or check in the frame history.
        if let CsmsEvent::Malformed { station, .. } = &event
            && let Some(schemas) = &self.schemas
            && self.checks_station(schemas, station)
        {
            self.push_finding(Finding {
                reason: format!(
                    "check_schemas: malformed message from {}",
                    sanitize_call(station)
                ),
                expected: format!("a valid {} message", version_label(schemas.protocol())),
                actual: "malformed message".to_owned(),
            });
            return;
        }
        if let CsmsEvent::Frame {
            station,
            ts,
            direction: Direction::In,
            frame:
                Frame::Call {
                    id,
                    action,
                    payload,
                    ..
                },
        } = event
        {
            let wanted = self.wanted.get(&action).copied();
            let schemas = self
                .schemas
                .as_deref()
                .filter(|schemas| self.checks_station(schemas, &station));
            if wanted.is_none() && schemas.is_none() {
                return;
            }
            let wire = wanted.and_then(|_| {
                let (seq, session, _) =
                    self.handle
                        .as_ref()?
                        .received_call(&station, ts, id.as_str())?;
                Some(WirePosition { seq, session })
            });
            let (payload, truncated) = if schemas.is_some() || wanted == Some(true) {
                self.full_payload(&station, ts, id.as_str(), payload)
            } else {
                (Value::Null, None)
            };
            // The finding is queued before the CALL is remembered: a step that takes the CALL
            // finds the violation too.
            if let Some(schemas) = schemas {
                self.check_request(schemas, &station, &action, &payload, truncated);
            }
            let Some(needs_payload) = wanted else {
                return;
            };
            let (payload, truncated) = if needs_payload {
                (payload, truncated)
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
                at: ts,
                wire,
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
                    store.evict(old);
                }
            }
        }
    }

    /// The payload of an event frame. Events carry `{"truncated":true,"originalBytes":N}` for
    /// frames above the event size limit; the full frame is then read from the station's
    /// history (written before the event is sent). When the history no longer holds it, the
    /// waiting step fails with the size instead of timing out.
    fn full_payload(
        &self,
        station: &str,
        ts: DateTime<Utc>,
        id: &str,
        payload: Value,
    ) -> (Value, Option<u64>) {
        let Some(bytes) = (payload["truncated"] == true)
            .then(|| payload["originalBytes"].as_u64())
            .flatten()
        else {
            return (payload, None);
        };
        let found = self
            .handle
            .as_ref()
            .and_then(|handle| handle.received_call(station, ts, id))
            .and_then(|(_, _, entry)| match &entry.frame {
                Frame::Call { payload, .. } if payload["truncated"] != true => {
                    Some(payload.clone())
                }
                _ => None,
            });
        match found {
            Some(full) => (full, None),
            None => (payload, Some(bytes)),
        }
    }

    /// Consumes the oldest unconsumed CALL that fits `want` (station, actions, mark; not the
    /// payload) and whose payload was cut and not recoverable; returns its original size.
    fn take_truncated(&self, want: &Want<'_>) -> Option<u64> {
        let mut store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let found = store
            .calls
            .iter_mut()
            .find(|seen| seen.truncated.is_some() && want.fits(seen))?;
        found.consumed = true;
        found.truncated
    }

    /// Consumes the oldest unconsumed CALL that matches `station` and `call` and returns its
    /// kept payload.
    #[cfg(test)]
    fn take_call(
        &self,
        station: Option<&str>,
        call: &str,
        contains: Option<&Value>,
    ) -> Option<Value> {
        let calls = [call.to_owned()];
        self.take(&Want {
            station,
            calls: &calls,
            contains,
            since: None,
        })
        .map(|(payload, ..)| payload)
    }

    /// Consumes the oldest unconsumed CALL that fits `want` and returns its kept payload and
    /// when the server received it.
    fn take(&self, want: &Want<'_>) -> Option<(Value, DateTime<Utc>, Option<WirePosition>)> {
        let mut store = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let found = store.calls.iter_mut().find(|seen| {
            seen.truncated.is_none()
                && want.fits(seen)
                && want
                    .contains
                    .is_none_or(|expected| match_json(expected, &seen.payload))
        });
        found.map(|seen| {
            seen.consumed = true;
            (seen.payload.clone(), seen.at, seen.wire)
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
    protocol: Protocol,
    handle: &'a CsmsHandle,
    backlog: Arc<Backlog>,
    vars: Vars,
    /// When each named step that ran started, for `after`.
    marks: HashMap<String, Mark>,
    /// The script's `name`, for `manual_action` prompts.
    script_name: String,
    /// `check_schemas`: schema violations fail steps.
    check_schemas: bool,
    /// The schemas of the script's version, with `check_schemas` (`None` when they failed to
    /// load; the first step then fails saying so).
    schemas: Option<Arc<SchemaRegistry>>,
    operator: Option<Arc<dyn Operator>>,
    confirmations: Option<crate::stdin_cmd::Confirmations>,
    output: Option<Arc<Output>>,
    /// The step that is running: its report index and name.
    current: (usize, String),
    /// Receipt of a matched CALL or the accepted boot of an authenticated wait.
    matched_at: Option<(DateTime<Utc>, Option<SessionId>)>,
    matched_wire: Option<WirePosition>,
    /// Every station id a station-scoped step that ran resolved to.
    stations: BTreeSet<String>,
    /// None blocks cleanup if the wait started but did not bind a connection.
    bound_calls: BTreeMap<String, Option<ConnectedSession>>,
    /// Dropping the run releases every station still held offline.
    offline: BTreeMap<String, OfflineHold>,
    deferred: BTreeMap<String, DeferredSigning>,
    /// Response rules the script set and did not clear, oldest first.
    rules: Vec<AddedRule>,
    /// Ids of the faults the script injected and did not remove, oldest first.
    faults: Vec<String>,
    _pump: Pump,
}

/// How a script run reaches the people (or the program) around it.
#[derive(Clone, Default)]
pub struct RunOptions {
    /// Carries out `manual_action` steps. Without one, the prompt asks a person and the run's
    /// deadline pauses while the step waits.
    pub operator: Option<Arc<dyn Operator>>,
    pub confirmations: Option<crate::stdin_cmd::Confirmations>,
    /// Where `manual_action` prompts go: the human line, or the JSON object with `--json`.
    /// Without one they are printed on stdout.
    pub output: Option<Arc<Output>>,
}

impl std::fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunOptions")
            .field("operator", &self.operator.as_ref().map(|_| "Operator"))
            .field("confirmations", &self.confirmations.is_some())
            .field("output", &self.output.is_some())
            .finish()
    }
}

/// A response rule a `respond` step set: clear it with [`commands::clear_rule`].
///
/// A rule without `station` and `protocol` replaced the engine-wide responder of the action;
/// clearing it restores the built-in answer, not a responder that was set before the script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedRule {
    pub scope: Scope,
    pub action: String,
}

/// The result of [`run_with`]: the report and what the script left behind on the server.
#[derive(Debug)]
pub struct RunOutcome {
    pub report: ScenarioReport,
    rules: Vec<AddedRule>,
    faults: Vec<String>,
}

impl RunOutcome {
    /// The response rules the script's `respond` steps set and its `clear_respond` steps did
    /// not clear, oldest first (one entry per scope and action). A single script run leaves
    /// them in place.
    pub fn added_rules(&self) -> &[AddedRule] {
        &self.rules
    }

    /// The ids of the faults the script's `inject_fault` steps stored and its `remove_fault`
    /// steps did not remove, oldest first. A fault that has fired `times` times is gone from
    /// the server already; removing its id then finds nothing. A single script run leaves
    /// them in place.
    pub fn added_faults(&self) -> &[String] {
        &self.faults
    }
}

/// Whether a step that the steps before it allow to run is skipped all the same: its `after`
/// step never ran, or (for cleanup steps) it uses a variable that was never set.
fn skipped(runner: &Runner<'_>, step: &Step, cleanup: bool) -> bool {
    if step
        .after()
        .is_some_and(|name| !runner.marks.contains_key(name))
    {
        return true;
    }
    cleanup && unset_variable(&step.params, &runner.vars).is_some()
}

/// [`run_with`] with the default options, for tests: the report only.
#[cfg(test)]
pub async fn run(
    script: &Script,
    handle: &CsmsHandle,
    events: broadcast::Receiver<CsmsEvent>,
    deadline: Instant,
) -> ScenarioReport {
    run_with(script, handle, events, deadline, RunOptions::default())
        .await
        .report
}

impl<'a> Runner<'a> {
    fn new(
        script: &Script,
        handle: &'a CsmsHandle,
        events: broadcast::Receiver<CsmsEvent>,
        options: RunOptions,
    ) -> Self {
        let mut backlog = Backlog::new(script);
        backlog.handle = Some(handle.clone());
        let backlog = Arc::new(backlog);
        Self {
            evidence: Evidence::default(),
            protocol: script.protocol,
            handle,
            vars: script.vars.clone(),
            marks: HashMap::new(),
            script_name: script.name.clone(),
            check_schemas: script.check_schemas,
            schemas: backlog.schemas.clone(),
            operator: options.operator,
            confirmations: options.confirmations,
            output: options.output,
            current: (0, String::new()),
            matched_at: None,
            matched_wire: None,
            stations: BTreeSet::new(),
            bound_calls: BTreeMap::new(),
            offline: BTreeMap::new(),
            deferred: BTreeMap::new(),
            rules: Vec::new(),
            faults: Vec::new(),
            _pump: Pump::spawn(events, Arc::clone(&backlog)),
            backlog,
        }
    }
}

/// Runs the script against the live server. `deadline` bounds the main steps: the step that is
/// running when it passes fails and the rest are skipped. The `[[cleanup]]` steps then run
/// until the later of `deadline` and [`CLEANUP_GRACE`] from their start. The outcome also
/// lists the rules and faults the script added.
///
/// `events` should come from a `subscribe()` made before the first CALL the script may wait
/// for (for the first script: before any station can connect), so no CALL is missed by
/// `wait_call`. `options` carries the [`Operator`] and the output of `manual_action` prompts.
///
/// A `manual_action` that waits for a person (no operator) does not use up `deadline`: the
/// time it waits is added to the deadline of the steps after it.
pub async fn run_with(
    script: &Script,
    handle: &CsmsHandle,
    events: broadcast::Receiver<CsmsEvent>,
    deadline: Instant,
    options: RunOptions,
) -> RunOutcome {
    let started = Instant::now();
    let started_at = now_rfc3339();
    let mut runner = Runner::new(script, handle, events, options);
    let mut steps = Vec::with_capacity(script.steps.len() + script.cleanup.len());
    let mut failed = false;
    let mut deadline = deadline;
    for step in &script.steps {
        let index = steps.len();
        let pending = if failed || skipped(&runner, step, false) {
            Pending::Skipped
        } else if runner.waits_for_person(step) {
            Pending::Run(None, "")
        } else {
            Pending::Run(Some(deadline), "the script --timeout was reached")
        };
        let paused = matches!(pending, Pending::Run(None, _));
        let began = Instant::now();
        let title = runner.title(step);
        let report = runner.step(index, title, step, pending).await;
        if paused {
            deadline = deadline.checked_add(began.elapsed()).unwrap_or(deadline);
        }
        failed |= matches!(report.status, StepStatus::Failed(_));
        steps.push(report);
    }
    // A failed step may have skipped a reconnect. Cleanup can now wait for the station.
    runner.offline.clear();
    runner.deferred.clear();
    let mut cleanup_deadline = Instant::now()
        .checked_add(CLEANUP_GRACE)
        .map_or(deadline, |grace| grace.max(deadline));
    let mut out_of_time = false;
    for step in &script.cleanup {
        let index = steps.len();
        let pending = if out_of_time || skipped(&runner, step, true) {
            Pending::Skipped
        } else if runner.waits_for_person(step) {
            Pending::Run(None, "")
        } else {
            Pending::Run(Some(cleanup_deadline), CLEANUP_TIMEOUT)
        };
        let paused = matches!(pending, Pending::Run(None, _));
        let began = Instant::now();
        let title = format!("cleanup: {}", runner.title(step));
        let report = runner.step(index, title, step, pending).await;
        if paused {
            cleanup_deadline = cleanup_deadline
                .checked_add(began.elapsed())
                .unwrap_or(cleanup_deadline);
        }
        if let StepStatus::Failed(reason) = &report.status {
            failed = true;
            out_of_time |= reason == CLEANUP_TIMEOUT;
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
    report.set_protocol(script.protocol, &script.tags);
    report.started_at = started_at;
    report.source.clone_from(&script.source);
    // One station for the whole run: the report names it.
    if runner.stations.len() == 1 {
        report.station = runner.stations.pop_first();
    }
    RunOutcome {
        report,
        rules: runner.rules,
        faults: runner.faults,
    }
}

/// The reason of the cleanup step that is running when the cleanup time runs out.
const CLEANUP_TIMEOUT: &str = "the cleanup time was reached";

/// Whether to run a step: until a deadline (failing with the reason then; `None` while a
/// person is asked), or not at all.
enum Pending {
    Run(Option<Instant>, &'static str),
    Skipped,
}

/// The first `${name}` in the substituted fields of a step's params whose variable is not set.
fn unset_variable(params: &Value, vars: &Vars) -> Option<String> {
    /// Fields that are never substituted.
    const LITERAL: &[&str] = &[
        "call",
        "after",
        "capture",
        "capture_id",
        "kind",
        "protocol",
        "expect_actions",
    ];
    fn walk(value: &Value, vars: &Vars) -> Option<String> {
        match value {
            Value::String(text) => unset_in(text, vars),
            Value::Array(items) => items.iter().find_map(|item| walk(item, vars)),
            Value::Object(fields) => fields.values().find_map(|item| walk(item, vars)),
            _ => None,
        }
    }
    fn unset_in(text: &str, vars: &Vars) -> Option<String> {
        let mut rest = text;
        while let Some(at) = rest.find('$') {
            let tail = rest.get(at..)?;
            if let Some(after) = tail.strip_prefix("$${") {
                rest = after;
            } else if let Some(after) = tail.strip_prefix("${") {
                let end = after.find('}')?;
                let name = after.get(..end)?;
                if vars::is_valid_name(name) && vars.get(name).is_none() {
                    return Some(name.to_owned());
                }
                rest = after.get(end + 1..)?;
            } else {
                rest = tail.get(1..)?;
            }
        }
        None
    }
    params.as_object()?.iter().find_map(|(key, value)| {
        if LITERAL.contains(&key.as_str()) {
            None
        } else {
            walk(value, vars)
        }
    })
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Runner<'_> {
    /// The display name of `step`: a default name with its variables substituted (the raw
    /// text when one is not set); a given name as written.
    fn title(&self, step: &Step) -> String {
        let title = step.title();
        if step.name.is_some() {
            return title;
        }
        vars::substitute_str(&title, &self.vars).unwrap_or(title)
    }

    /// Runs one step (unless it is skipped) and reports it.
    async fn step(
        &mut self,
        index: usize,
        name: String,
        step: &Step,
        pending: Pending,
    ) -> StepReport {
        let began = Instant::now();
        self.evidence = Evidence::default();
        let status = match pending {
            Pending::Skipped => StepStatus::Skipped,
            Pending::Run(deadline, timeout_reason) => {
                let start = self.mark();
                if let Some(name) = &step.name {
                    self.marks.insert(name.clone(), start);
                }
                self.matched_at = None;
                self.matched_wire = None;
                self.current = (index, name.clone());
                self.note_station(step);
                let backlog = Arc::clone(&self.backlog);
                let watch = self.check_schemas;
                let work = async {
                    match deadline {
                        Some(deadline) => timeout_at(
                            tokio::time::Instant::from_std(deadline),
                            self.execute(&step.action, start),
                        )
                        .await
                        .map_err(|_| ()),
                        None => Ok(self.execute(&step.action, start).await),
                    }
                };
                let outcome = if watch {
                    // A schema violation fails the step as soon as it is seen.
                    tokio::select! {
                        biased;
                        finding = backlog.next_finding() => Err(finding),
                        outcome = work => Ok(outcome),
                    }
                } else {
                    Ok(work.await)
                };
                // A violation queued while the step ran (also by the CALL it took) fails it.
                let outcome = match outcome {
                    Ok(Ok(Ok(()))) => backlog.take_finding().map_or(Ok(Ok(Ok(()))), Err),
                    other => other,
                };
                if matches!(outcome, Ok(Ok(Ok(())))) {
                    self.finish_mark(step, start);
                }
                match outcome {
                    Ok(Ok(Ok(()))) => StepStatus::Passed,
                    Ok(Ok(Err(reason))) => StepStatus::Failed(reason),
                    Ok(Err(())) => StepStatus::Failed(timeout_reason.to_owned()),
                    Err(finding) => {
                        self.evidence = Evidence {
                            expected: Some(Value::String(finding.expected)),
                            actual: Some(finding.actual),
                        };
                        StepStatus::Failed(finding.reason)
                    }
                }
            }
        };
        let step_failed = matches!(status, StepStatus::Failed(_));
        let mut report = StepReport::new(index, name, status, millis(began.elapsed()));
        step.action_name().clone_into(&mut report.detail.action);
        if step_failed {
            // The resolved values; the raw ones when a variable cannot be resolved.
            let mut params =
                vars::substitute(&step.params, &self.vars).unwrap_or_else(|_| step.params.clone());
            redact_params(&mut params);
            report.detail.params = Some(params);
            report.detail.expected = self.evidence.expected.take();
            report.detail.actual = self.evidence.actual.take();
        }
        report
    }

    /// Named waits anchor subsequent steps to the matching frame, which can
    /// arrive before the wait starts. Other steps keep their original start.
    fn finish_mark(&mut self, step: &Step, start: Mark) {
        let Some(name) = &step.name else {
            return;
        };
        let Some(mark) = self.marks.get_mut(name) else {
            return;
        };
        if let Some((at, boot_session)) = self.matched_at.take() {
            let ago = (Utc::now() - at).to_std().unwrap_or_default();
            mark.at = at;
            mark.boot_session = boot_session;
            mark.instant = tokio::time::Instant::now()
                .checked_sub(ago)
                .unwrap_or(start.instant);
            if !matches!(
                &step.action,
                Action::WaitCall {
                    csr: None,
                    boot: None,
                    ..
                } | Action::Manual { .. }
            ) {
                mark.wire = self.matched_wire;
            }
        }
        // Include traffic during the step without letting a slow prompt or
        // a long reconnect delay exhaust the observation window.
        if matches!(
            &step.action,
            Action::Manual { confirm: true, .. }
                | Action::Reconnect { .. }
                | Action::CheckBackoff { .. }
        ) {
            mark.window_extension = start.instant.elapsed();
        }
    }

    /// Now, as the start of a step.
    fn mark(&self) -> Mark {
        Mark {
            at: Utc::now(),
            boot_session: None,
            wire: None,
            instant: tokio::time::Instant::now(),
            window_extension: Duration::ZERO,
            losses: self.backlog.losses.load(Ordering::Relaxed),
        }
    }

    /// The start of the step `after` names (a step whose `after` step never ran is skipped
    /// before it gets here), or `start`.
    fn since(&self, after: Option<&str>, start: Mark) -> Mark {
        after
            .and_then(|name| self.marks.get(name).copied())
            .unwrap_or(start)
    }

    /// Whether the step asks a person and waits: a `manual_action` without an operator.
    fn waits_for_person(&self, step: &Step) -> bool {
        self.operator.is_none() && matches!(step.action, Action::Manual { .. })
    }

    /// Remembers the station a step that is about to run names, for the report's `station`.
    fn note_station(&mut self, step: &Step) {
        if let Some(Value::String(station)) = step.params.get("station")
            && let Ok(id) = vars::substitute_str(station, &self.vars)
        {
            if matches!(
                step.action,
                Action::WaitStation {
                    bind_calls: true,
                    ..
                }
            ) {
                self.bound_calls.entry(id.clone()).or_default();
            }
            self.stations.insert(id);
        }
    }

    /// Shows a `manual_action` prompt: through the run's output, or on stdout.
    fn announce(&self, prompt: &ManualPrompt) {
        let line = prompt.line(self.operator.is_some());
        match &self.output {
            Some(output) => output.event(&prompt.to_json(), &line),
            None => println!("{}", crate::headless::sanitize(&line)),
        }
    }

    /// With `check_schemas`: validates a CALLRESULT of `call` against the response schema.
    /// CALLERRORs, and answers to actions the schemas do not know (sent on purpose), are not
    /// checked.
    fn check_response(
        &mut self,
        station: &str,
        call: &str,
        result: &Result<Frame, kirby_csms_core::CsmsError>,
    ) -> Result<(), String> {
        let (Some(schemas), Ok(Frame::CallResult { payload, .. })) = (&self.schemas, result) else {
            return Ok(());
        };
        let label = version_label(schemas.protocol());
        if let Some(negotiated) = station_protocol(self.handle, station)
            && negotiated != schemas.protocol()
        {
            return Err(format!(
                "check_schemas: {} negotiated {}, but the script is checked against {label}; set `ocpp_version` to the version the station speaks",
                sanitize_call(station),
                version_label(negotiated)
            ));
        }
        if !schemas.knows_action(call) {
            return Ok(());
        }
        let Err(violation) = schemas.validate_response(call, payload) else {
            return Ok(());
        };
        self.evidence.expected = Some(Value::String(format!(
            "a {call} response valid against the {label} schema"
        )));
        self.evidence.actual = Some(vars::clip_json(&redacted(payload)));
        Err(format!(
            "check_schemas: the answer of {} is invalid: {}",
            sanitize_call(station),
            vars::clip_text(&violation.to_string())
        ))
    }

    /// Waits for a CALL that fits `want` until `end`. A timeout names the newest CALL of the
    /// actions that did not match (or says that none arrived); `window` describes the `since`
    /// mark for that message.
    async fn await_call(
        &mut self,
        want: &Want<'_>,
        end: tokio::time::Instant,
        timeout_ms: u64,
        window: Option<&str>,
    ) -> Result<Value, String> {
        let call = want.calls.join(" or ");
        let lost = match self.backlog.wait_for(want, end).await {
            Ok((payload, at, wire)) => {
                self.matched_wire = wire;
                self.matched_at = Some((at, None));
                return Ok(payload);
            }
            Err(lost) => lost,
        };
        match lost {
            WaitLost::Truncated(bytes) => Err(format!(
                "payload truncated ({bytes} bytes): a {call} CALL was too large to match, and the frame history no longer holds it"
            )),
            WaitLost::Lagged => Err(format!(
                "events were lost (the event stream lagged), so a {call} CALL may have been missed"
            )),
            WaitLost::Timeout => {
                let expected = want
                    .contains
                    .map_or_else(|| Value::String(format!("a {call} CALL")), redacted);
                let headline = format!("no matching {call} CALL within {timeout_ms} ms");
                let from = want
                    .station
                    .map_or_else(String::new, |id| format!(" from {}", sanitize_call(id)));
                let window = window.map_or_else(String::new, |text| format!(" {text}"));
                let (actual, reason) = match self.backlog.unmatched(want) {
                    Unmatched::Newest {
                        station,
                        action,
                        payload,
                    } => {
                        let shown = payload.as_ref().map_or_else(
                            || "(payload too large to check)".to_owned(),
                            |payload| vars::clip_json(&redacted(payload)),
                        );
                        let action = sanitize_call(&action);
                        (
                            format!("{action} {shown}"),
                            format!(
                                "{headline}; the newest {action} CALL from {} did not match: {shown}",
                                sanitize_call(&station)
                            ),
                        )
                    }
                    Unmatched::AllTaken => (
                        "taken by earlier steps".to_owned(),
                        format!(
                            "{headline}: every {call} CALL{from}{window} was taken by an earlier step"
                        ),
                    ),
                    Unmatched::None => (
                        "none arrived".to_owned(),
                        format!("{headline}: no {call} CALL arrived{from}{window}"),
                    ),
                };
                self.evidence.expected = Some(expected);
                self.evidence.actual = Some(actual);
                Err(reason)
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per script action")]
    async fn execute(&mut self, action: &Action, start: Mark) -> Result<(), String> {
        match action {
            Action::Disconnect {
                station,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let hold = self
                    .handle
                    .hold_offline(&station, Duration::from_millis(*timeout_ms))
                    .await
                    .map_err(|error| error.to_string())?;
                self.offline.insert(station, hold);
                Ok(())
            }
            Action::CheckProfileSwitch {
                station,
                mode,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let end = end_of(*timeout_ms);
                timeout_at(end, self.check_profile_switch(&station, *mode, end))
                    .await
                    .map_err(|_| {
                        format!("network profile change timed out after {timeout_ms} ms")
                    })?
            }
            Action::CheckInventory(check) => {
                let end = end_of(check.timeout_ms);
                timeout_at(end, self.check_inventory(check, end))
                    .await
                    .map_err(|_| format!("inventory timed out after {} ms", check.timeout_ms))?
            }
            Action::CheckBackoff {
                station,
                minimum_s,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let seconds = self.duration_field("minimum_s", minimum_s)?;
                check_retry_minimum(seconds, *timeout_ms)?;
                self.check_backoff(&station, Duration::from_secs(seconds), end_of(*timeout_ms))
                    .await
            }
            Action::Reconnect {
                station,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                self.take_hold(&station)?
                    .reconnect(Duration::from_millis(*timeout_ms))
                    .await
                    .map(drop)
                    .map_err(|error| error.to_string())
            }
            Action::WaitStation {
                station,
                count,
                booted,
                bind_calls,
                authentication,
                signing_ca,
                timeout_ms,
            } => {
                if let Some(expected) = signing_ca
                    && *expected != self.handle.signs_certificates()
                {
                    let state = if *expected { "enabled" } else { "disabled" };
                    return Err(format!(
                        "this check needs automatic certificate signing {state}"
                    ));
                }
                let booted = *booted;
                let end = end_of(*timeout_ms);
                let need = count.unwrap_or(1);
                let count = *count;
                let station = self.sub_opt(station.as_deref())?;
                if let Some(id) = station.as_deref()
                    && (authentication.is_some() || *bind_calls)
                {
                    if let Some(method) = authentication {
                        self.check_authentication(id, *method)?;
                    }
                    loop {
                        if let Some((session, at)) = self.handle.accepted_boot(id, self.protocol) {
                            if *bind_calls {
                                self.bind_calls(id, session)?;
                            }
                            self.matched_at = Some((at, Some(session)));
                            return Ok(());
                        }
                        if self.next_event(end).await.is_err() {
                            return Err(format!(
                                "station {id} needs an accepted {} boot on its current connection within {timeout_ms} ms",
                                version_label(self.protocol)
                            ));
                        }
                    }
                }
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
                call: calls,
                payload_contains,
                after,
                capture,
                csr,
                boot,
                timeout_ms,
            } => {
                let station = self.sub_opt(station.as_deref())?;
                let contains = self.pattern("payload_contains", payload_contains.as_ref())?;
                let end = end_of(*timeout_ms);
                let mark = self.since(after.as_deref(), start);
                self.check_boot_mark(mark, station.as_deref())?;
                let want = Want {
                    station: station.as_deref(),
                    calls,
                    contains: contains.as_ref(),
                    since: after.as_ref().map(|_| mark.at),
                };
                let window = after
                    .as_deref()
                    .map(|after| format!("after the step \"{}\" started", sanitize_call(after)));
                if let Some(check) = boot {
                    self.announce_boot(station.as_deref(), check)?;
                }
                let payload = self
                    .await_call(&want, end, *timeout_ms, window.as_deref())
                    .await?;
                self.check_boot_mark(mark, station.as_deref())?;
                if let Some(position) = mark.wire {
                    position.require_later(self.matched_wire)?;
                }
                if let Some(check) = boot {
                    let id = station.as_deref().ok_or("a boot check needs a station")?;
                    self.check_boot(id, &payload, check, end).await?;
                }
                if let Some(check) = csr {
                    let id = station.as_deref().ok_or("a CSR check needs a station")?;
                    self.check_csr(id, &payload, check, end).await?;
                }
                self.capture(capture, &payload)
            }
            Action::Manual {
                text,
                call: calls,
                confirm,
                station,
                payload_contains,
                capture,
                example,
                timeout_ms,
            } => {
                let station = self.sub_opt(station.as_deref())?;
                let text = self.sub_str("text", text)?;
                check_manual_text(&text, true)?;
                let example = example
                    .as_ref()
                    .map(|example| self.sub("example", example))
                    .transpose()?;
                let contains = self.pattern("payload_contains", payload_contains.as_ref())?;
                let end = end_of(*timeout_ms);
                let prompt = ManualPrompt {
                    scenario: self.script_name.clone(),
                    station: station.clone(),
                    step: self.current.0.saturating_add(1),
                    step_name: self.current.1.clone(),
                    text,
                    call: calls.clone(),
                    example,
                    timeout_ms: *timeout_ms,
                };
                let confirmation = self
                    .confirmations
                    .as_ref()
                    .filter(|_| *confirm)
                    .map(crate::stdin_cmd::Confirmations::ask);
                self.announce(&prompt);
                if let Some(operator) = self.operator.clone() {
                    match timeout_at(end, operator.act(&prompt)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(reason)) => {
                            return Err(format!(
                                "the manual action was not done: {}",
                                vars::clip_text(&reason)
                            ));
                        }
                        Err(_) => {
                            return Err(format!(
                                "the manual action was not done within {timeout_ms} ms"
                            ));
                        }
                    }
                } else if *confirm {
                    let answer = confirmation.ok_or("no input for manual confirmation")?;
                    let blank = timeout_at(end, answer).await
                        .map_err(|_| format!("the manual action was not confirmed within {timeout_ms} ms"))?
                        .map_err(|_| "stdin closed before confirmation. Press Enter after the action or use --on-manual-action")?;
                    if !blank {
                        return Err("the operator did not confirm the action".to_owned());
                    }
                }
                if *confirm {
                    return Ok(());
                }
                // Only CALLs the action caused: those received after the step started.
                let want = Want {
                    station: station.as_deref(),
                    calls,
                    contains: contains.as_ref(),
                    since: Some(start.at),
                };
                let payload = self
                    .await_call(&want, end, *timeout_ms, Some("after the step started"))
                    .await?;
                self.capture(capture, &payload)
            }
            Action::ExpectNoCall {
                station,
                call: calls,
                payload_contains,
                after,
                within_ms,
            } => {
                let within_ms = self.duration_field("within_ms", within_ms)?;
                let station = self.sub_opt(station.as_deref())?;
                let contains = self.pattern("payload_contains", payload_contains.as_ref())?;
                let mark = self.since(after.as_deref(), start);
                let want = Want {
                    station: station.as_deref(),
                    calls,
                    contains: contains.as_ref(),
                    since: Some(mark.at),
                };
                let call = calls.join(" or ");
                let within = mark.window_extension + Duration::from_millis(within_ms);
                let within_ms = within.as_millis();
                let failed = match self.backlog.expect_none(&want, mark, within).await {
                    Ok(()) => return self.check_boot_mark(mark, station.as_deref()),
                    Err(failed) => failed,
                };
                let unwanted = match failed {
                    NoCallFailed::Evicted => {
                        return Err(format!(
                            "the script discarded unconsumed CALLs at its memory limit and cannot rule out a {call} CALL"
                        ));
                    }
                    NoCallFailed::Lagged => {
                        return Err(format!(
                            "events were lost (the event stream lagged), so a {call} CALL may have arrived unseen"
                        ));
                    }
                    NoCallFailed::Arrived(unwanted) => unwanted,
                };
                let shown = unwanted.payload.as_ref().map_or_else(
                    || "(payload too large to check)".to_owned(),
                    |payload| vars::clip_json(&redacted(payload)),
                );
                self.evidence.expected = Some(Value::String(format!(
                    "no {call} CALL within {within_ms} ms"
                )));
                self.evidence.actual = Some(format!("{} {shown}", sanitize_call(&unwanted.action)));
                Err(format!(
                    "{} CALL from {} arrived {} ms into the {within_ms} ms window: {shown}",
                    sanitize_call(&unwanted.action),
                    sanitize_call(&unwanted.station),
                    unwanted.after_ms.max(0),
                ))
            }
            Action::Call {
                station,
                call,
                on_reconnect,
                mark_reply,
                generate_slot_password,
                payload,
                expect_status,
                expect_error,
                expect_payload,
                capture,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let mut payload = self.sub("payload", payload)?;
                let bound = match self.bound_calls.get(&station) {
                    Some(None) => {
                        return Err(format!(
                            "wait_station did not bind a connection for {station}"
                        ));
                    }
                    Some(Some(session)) => Some(session),
                    None => None,
                };
                if let Some(session) = bound
                    && (*on_reconnect
                        || self.handle.connected_session(&station).as_ref() != Some(session))
                {
                    return Err(format!(
                        "station {station} must use the connection bound by wait_station"
                    ));
                }
                let slot_session = generate_slot_password
                    .then(|| self.slot_password(&station, call, &mut payload))
                    .transpose()?;
                let expect_status = expect_status
                    .as_deref()
                    .map(|s| self.sub_str("expect_status", s))
                    .transpose()?;
                let expect_payload = self.pattern("expect_payload", expect_payload.as_ref())?;
                let timeout = Duration::from_millis(*timeout_ms);
                let cursor = mark_reply.then(|| self.handle.frame_cursor());
                let session = bound.cloned().or(slot_session);
                let held = on_reconnect.then(|| self.take_hold(&station)).transpose()?;
                let sent = async {
                    if let Some(hold) = held {
                        hold.reconnect_call(call, payload, timeout).await
                    } else if let Some(session) = session {
                        self.handle
                            .call_session_timeout(&session, call, payload, timeout)
                            .await
                    } else {
                        self.handle
                            .call_timeout(&station, call, payload, timeout)
                            .await
                    }
                };
                // The engine times the answer; this also bounds the time in the queue.
                let Ok(result) = tokio::time::timeout(timeout + Duration::from_secs(1), sent).await
                else {
                    return Err(format!("{call} did not finish within {timeout_ms} ms"));
                };
                self.check_response(&station, call, &result)?;
                if let (Some(cursor), Ok(frame)) = (cursor, &result) {
                    self.mark_response(&station, cursor, frame)?;
                }
                let answer = check_answer(
                    result,
                    call,
                    expect_status.as_deref(),
                    *expect_error,
                    &mut self.evidence,
                )?;
                if let Some(expected) = &expect_payload
                    && !match_json(expected, &answer)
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
            Action::RotateBasicPassword {
                station,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let end = end_of(*timeout_ms);
                timeout_at(end, self.rotate_basic_password(&station, end))
                    .await
                    .map_err(|_| {
                        format!("password change or reconnect timed out after {timeout_ms} ms")
                    })?
            }
            Action::RenewV2gCertificates {
                station,
                request_id,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let end = end_of(*timeout_ms);
                timeout_at(end, self.renew_v2g_certificates(&station, *request_id, end))
                    .await
                    .map_err(|_| {
                        format!("V2G certificate renewal timed out after {timeout_ms} ms")
                    })?
            }
            Action::DeferSigning { station } => {
                let station = self.sub_str("station", station)?;
                if self.deferred.contains_key(&station) {
                    return Err("this script already deferred signing for the station".to_owned());
                }
                let hold = self.handle.defer_signing(&station)?;
                self.deferred.insert(station, hold);
                Ok(())
            }
            Action::DeliverCertificates {
                station,
                count,
                min_accepted,
                timeout_ms,
            } => {
                let station = self.sub_str("station", station)?;
                let end = end_of(*timeout_ms);
                timeout_at(
                    end,
                    self.deliver_certificates(&station, *count, *min_accepted, end),
                )
                .await
                .map_err(|_| format!("certificate delivery timed out after {timeout_ms} ms"))?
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
                self.check_response(&station, "CertificateSigned", &result)?;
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
            Action::SetTime {
                var,
                offset_s,
                base,
            } => self.vars.set_time(var, offset_s, base.as_deref()),
            Action::Respond {
                call,
                payload,
                station,
                protocol,
            } => {
                let payload = self.sub("payload", payload)?;
                let scope = self.scope(station.as_deref(), protocol.as_deref())?;
                commands::set_rule(self.handle, &scope, call, payload)?;
                let rule = AddedRule {
                    scope,
                    action: call.clone(),
                };
                if !self.rules.contains(&rule) {
                    self.rules.push(rule);
                }
                Ok(())
            }
            Action::ClearRespond {
                call,
                station,
                protocol,
            } => {
                let scope = self.scope(station.as_deref(), protocol.as_deref())?;
                commands::clear_rule(self.handle, &scope, call);
                self.rules
                    .retain(|rule| !(rule.scope == scope && rule.action == *call));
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
                self.faults.push(id.clone());
                if let Some(name) = capture_id {
                    self.vars.insert(name, Value::String(id))?;
                }
                Ok(())
            }
            Action::RemoveFault { id } => {
                let id = self.sub_str("id", id)?;
                if self.handle.remove_fault(&id) {
                    self.faults.retain(|added| *added != id);
                    Ok(())
                } else {
                    Err(format!("no stored fault has the id {id}"))
                }
            }
            Action::Forget { station } => {
                let station = self.sub_str("station", station)?;
                match self.handle.forget_if_disconnected(&station) {
                    Some(true) => {
                        self.offline.remove(&station);
                        Ok(())
                    }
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

    /// A match pattern with its variables substituted and its operands checked again (a
    /// variable operand of the wrong kind fails the step).
    fn pattern(&self, field: &str, pattern: Option<&Value>) -> Result<Option<Value>, String> {
        let Some(pattern) = pattern else {
            return Ok(None);
        };
        let pattern = self.sub(field, pattern)?;
        validate_match(&pattern, false).map_err(|e| format!("`{field}`: {e}"))?;
        Ok(Some(pattern))
    }

    fn take_hold(&mut self, station: &str) -> Result<OfflineHold, String> {
        self.offline.remove(station).ok_or_else(|| {
            format!(
                "station {} has no matching `disconnect` in this script",
                sanitize_call(station)
            )
        })
    }

    fn sub_str(&self, field: &str, text: &str) -> Result<String, String> {
        vars::substitute_str(text, &self.vars).map_err(|e| format!("`{field}`: {e}"))
    }

    fn sub_opt(&self, station: Option<&str>) -> Result<Option<String>, String> {
        station.map(|s| self.sub_str("station", s)).transpose()
    }

    /// Whole seconds or milliseconds, including values supplied as decimal text.
    fn duration_field(&self, field: &str, window: &StepInteger<u64>) -> Result<u64, String> {
        let name = match window {
            StepInteger::Literal(ms) => return Ok(*ms),
            StepInteger::Var(name) => name,
        };
        let value = self
            .vars
            .get(name)
            .ok_or_else(|| format!("`{field}`: unknown variable `{name}`"))?;
        let ms = match value {
            Value::Number(number) => number.as_u64(),
            Value::String(text) => text.parse::<u64>().ok(),
            _ => None,
        };
        if field == "minimum_s" {
            return ms.ok_or_else(|| {
                format!("`minimum_s`: variable `{name}` must hold a whole number of seconds")
            });
        }
        ms.filter(|ms| (1..=MAX_WAIT_MS).contains(ms)).ok_or_else(|| {
            format!(
                "`within_ms`: variable `{name}` is {}, not a number of milliseconds from 1 to 86400000",
                vars::clip_json(value)
            )
        })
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

    fn bind_calls(&mut self, id: &str, session: SessionId) -> Result<(), String> {
        let current = self
            .handle
            .connected_session(id)
            .filter(|s| s.id() == session)
            .ok_or_else(|| format!("station {id} changed connection during wait_station"))?;
        let bound = self
            .bound_calls
            .entry(id.to_owned())
            .or_default()
            .get_or_insert(current);
        if bound.id() != session {
            return Err(format!("station {id} already bound to another connection"));
        }
        Ok(())
    }

    fn check_boot_mark(&self, mark: Mark, station: Option<&str>) -> Result<(), String> {
        if let Some(session) = mark.boot_session {
            let id = station.ok_or("a wait after an accepted boot needs `station`")?;
            if self.handle.accepted_boot(id, self.protocol) != Some((session, mark.at)) {
                return Err(format!(
                    "station {id} needs the same connection and accepted boot as the earlier wait"
                ));
            }
        }
        Ok(())
    }

    fn check_authentication(&self, id: &str, method: Authentication) -> Result<(), String> {
        let profile = self.handle.security_profile();
        match method {
            Authentication::Basic => {
                if !matches!(
                    profile,
                    SecurityProfile::BasicAuth | SecurityProfile::BasicAuthTls
                ) {
                    return Err("Basic authentication needs security profile 1 or 2".to_owned());
                }
                if self.protocol != Protocol::V16 && !self.handle.basic_password_for_a01(id) {
                    return Err(format!(
                        "A_01 needs a Basic password of 16 to 40 passwordString characters for station {id}"
                    ));
                }
            }
            Authentication::MutualTls if profile != SecurityProfile::MutualTls => {
                return Err("mutual TLS needs security profile 3".to_owned());
            }
            Authentication::MutualTls => {}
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
                        let shown = actual
                            .map_or_else(|| vars::clip_json(&redacted(&payload)), vars::clip_text);
                        let prefix = if actual.is_some() { "" } else { "payload " };
                        evidence.actual = Some(shown.clone());
                        Err(format!(
                            "{call}: expected status {expected}, got {prefix}{shown}"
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

#[cfg(test)]
mod run_tests;

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    fn err(text: &str) -> String {
        Script::from_toml(text).unwrap_err()
    }

    #[test]
    fn bind_calls_requires_a_single_booted_station() {
        let head = "name = 'check'\n[[steps]]\naction = 'wait_station'\nbind_calls = true\n";
        for fields in [
            "station = 'CP-1'",
            "booted = true",
            "station = 'CP-1'\nbooted = true\ncount = 1",
        ] {
            assert!(err(&format!("{head}{fields}")).contains("requires `station`"));
        }
        let valid = format!("{head}station = 'CP-1'\nbooted = true");
        assert!(Script::from_toml(&valid).is_ok());
    }

    #[test]
    fn authentication_is_scoped_to_one_booting_station() {
        let head = "name = 'check'\n[[steps]]\naction = 'wait_station'\nauthentication = 'basic'\n";
        for fields in [
            "station = 'CP-1'",
            "booted = true",
            "station = 'CP-1'\nbooted = true\ncount = 1",
        ] {
            assert!(err(&format!("{head}{fields}")).contains("requires `station`"));
        }
        let valid = format!("{head}station = 'CP-1'\nbooted = true");
        assert!(Script::from_toml(&valid).is_ok());
        assert!(Script::from_toml(&valid.replace("basic", "mutual_tls")).is_ok());
        assert!(Script::from_toml(&valid.replace("basic", "none")).is_err());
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
    fn a_var_override_keeps_a_string_default_as_text() {
        use serde_json::json;
        let mut script = Script::from_toml(
            "name = \"t\"\n[vars]\ninterval = \"10\"\nn = 5\n[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\n",
        )
        .unwrap();
        script.set_var("interval", json!(1), "1").unwrap();
        script.set_var("n", json!(1.5), "1.50").unwrap();
        script.set_var("fresh", json!(true), "true").unwrap();
        assert_eq!(script.vars.get("interval"), Some(&json!("1")));
        assert_eq!(script.vars.get("n"), Some(&json!(1.5)));
        assert_eq!(script.vars.written_text("n"), Some("1.50"));
        assert_eq!(script.vars.get("fresh"), Some(&json!(true)));
    }

    #[test]
    fn set_time_needs_a_variable_name_and_a_bounded_offset() {
        let load = |step: &str| {
            Script::from_toml(&format!(
                "name = \"t\"\n[[steps]]\naction = \"set_time\"\n{step}\n"
            ))
        };
        assert!(load("var = \"expiry\"\noffset_s = -60").is_ok());
        let error = load("var = \"1st\"").unwrap_err();
        assert!(error.contains("`var` must be a variable name"), "{error}");
        assert!(load("var = \"t\"\noffset_s = \"${delay}\"").is_ok());
        assert!(load("var = \"t\"\noffset_s = \"1${delay}\"").is_err());
        let error = load("var = \"t\"\noffset_s = 315360001").unwrap_err();
        assert!(
            error.contains("`offset_s` must be within 10 years"),
            "{error}"
        );
        let error = load("offset_s = 1").unwrap_err();
        assert!(error.contains("var"), "{error}");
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
    async fn a_quiet_window_cannot_pass_after_an_unconsumed_status_was_evicted() {
        let calls = ["StatusNotification".to_owned()];
        let backlog = Backlog::with_wanted(HashMap::from([(calls[0].clone(), true)]), 120);
        let at = DateTime::<Utc>::UNIX_EPOCH;
        let mut mark = Mark {
            at,
            boot_session: None,
            wire: None,
            instant: tokio::time::Instant::now() - Duration::from_secs(2),
            window_extension: Duration::ZERO,
            losses: 0,
        };
        let unchanged = serde_json::json!({"evseId": 2});
        let mut want = Want {
            station: Some("CP-1"),
            calls: &calls,
            contains: Some(&unchanged),
            since: Some(at),
        };
        backlog.record(inbound_at(&calls[0], unchanged.clone(), at));
        backlog.record(inbound_at(&calls[0], serde_json::json!({"evseId": 1}), at));
        assert_eq!(backlog.seen.lock().unwrap().calls.len(), 1);
        let within = Duration::from_secs(1);
        assert!(matches!(
            backlog.expect_none(&want, mark, within).await,
            Err(NoCallFailed::Evicted)
        ));
        want.station = Some("CP-2");
        assert!(backlog.expect_none(&want, mark, within).await.is_ok());
        want.station = Some("CP-1");
        mark.at += TimeDelta::seconds(1);
        want.since = Some(mark.at);
        assert!(backlog.expect_none(&want, mark, within).await.is_ok());
    }

    #[test]
    fn a_later_backlog_overflow_does_not_invalidate_an_earlier_quiet_window() {
        let calls = ["StatusNotification".to_owned()];
        let backlog = Backlog::with_wanted(HashMap::from([(calls[0].clone(), true)]), 120);
        let start = DateTime::<Utc>::UNIX_EPOCH;
        let end = start + TimeDelta::seconds(1);
        let later = end + TimeDelta::seconds(1);
        let want = Want {
            station: Some("CP-1"),
            calls: &calls,
            contains: None,
            since: Some(start),
        };
        for _ in 0..150 {
            backlog.record(inbound_at(&calls[0], Value::Null, later));
        }
        assert!(backlog.find_unwanted(&want, start, end).is_none());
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
    fn missing_status_redacts_the_answer_in_the_report_and_message() {
        let marker = "test-marker";
        let result = Frame::call_result(
            "1",
            serde_json::json!({"entries": [
                {"key": "AuthorizationKey", "value": marker},
            ]}),
        );
        let mut evidence = Evidence::default();
        let reason = check_answer(
            Ok(result),
            "GetConfiguration",
            Some("Accepted"),
            false,
            &mut evidence,
        )
        .unwrap_err();
        for shown in [reason, evidence.actual.unwrap()] {
            assert!(shown.contains("AuthorizationKey"));
            assert!(!shown.contains(marker));
        }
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
    fn match_operators_are_checked_at_load_naming_the_step() {
        let head = "name = \"t\"\n[[steps]]\naction = \"sleep\"\nms = 1\n";
        for (body, wanted) in [
            (
                "[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\npayload_contains = { idTag = { \"$bogus\" = 1 } }",
                "step 2: `payload_contains`: unknown match operator `$bogus`",
            ),
            (
                "[[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"GetVariables\"\nexpect_payload = { status = { \"$in\" = \"Accepted\" } }",
                "step 2: `expect_payload`: `$in` needs an array",
            ),
            (
                "[[steps]]\naction = \"expect_no_call\"\ncall = \"Authorize\"\nwithin_ms = 10\npayload_contains = { idTag = { \"$exists\" = \"yes\" } }",
                "step 2: `payload_contains`: `$exists` needs a boolean",
            ),
            (
                "[[steps]]\naction = \"wait_call\"\ncall = \"Authorize\"\npayload_contains = { idTag = { \"$gt\" = 1, plain = 2 } }",
                "cannot mix operators",
            ),
            (
                "[[cleanup]]\naction = \"wait_call\"\ncall = \"Authorize\"\npayload_contains = { \"$or\" = [1] }",
                "cleanup step 1: `payload_contains`: `$or` needs an array of 2 to 16 patterns",
            ),
        ] {
            let e = err(&format!("{head}{body}\n"));
            assert!(e.contains(wanted), "{e}");
            assert!(e.contains("line "), "{e}");
        }
        // Variable operands, `$or` at the top and plain patterns load.
        let script = Script::from_toml(&format!(
            "{head}[[steps]]\naction = \"wait_call\"\ncall = \"BootNotification\"\npayload_contains = {{ interval = {{ \"$gte\" = \"${{min}}\" }}, \"x\" = {{ \"$exists\" = false }} }}\n\
             [[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = \"GetVariables\"\nexpect_payload = {{ \"$or\" = [{{ status = \"A\" }}, {{ status = \"B\" }}] }}\n"
        ))
        .unwrap();
        assert_eq!(script.steps.len(), 3);
    }

    #[test]
    fn call_arrays_are_parsed_and_checked() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"wait_call\"\nstation = \"CP-1\"\ncall = [\"StatusNotification\", \"NotifyEvent\"]\n\
             [[steps]]\naction = \"expect_no_call\"\ncall = [\"Authorize\"]\nwithin_ms = 5\n",
        )
        .unwrap();
        assert_eq!(
            script.steps[0].title(),
            "wait_call CP-1 StatusNotification|NotifyEvent"
        );
        assert_eq!(script.steps[1].title(), "expect_no_call Authorize");
        assert_eq!(script.steps[1].action_name(), "expect_no_call");
        assert_eq!(
            script.steps[0].params["call"],
            serde_json::json!(["StatusNotification", "NotifyEvent"])
        );
        let step = |call: &str| {
            err(&format!(
                "name = \"t\"\n[[steps]]\naction = \"wait_call\"\ncall = {call}\n"
            ))
        };
        assert!(
            step("[]").contains("1 to 32 action names"),
            "{}",
            step("[]")
        );
        assert!(step("[\"A\", \"\"]").contains("must not be empty"));
        assert!(step("\"\"").contains("must not be empty"));
        let many = format!("[{}]", vec!["\"A\""; 33].join(", "));
        assert!(step(&many).contains("1 to 32"));
        for bad in ["5", "[1]", "{ a = 1 }"] {
            let e = step(bad);
            assert!(
                e.contains("step 1") && e.contains("an action name or an array of action names"),
                "{e}"
            );
        }
        // `call` of a `call` step stays one name.
        let e = err(
            "name = \"t\"\n[[steps]]\naction = \"call\"\nstation = \"CP-1\"\ncall = [\"Reset\"]\n",
        );
        assert!(e.contains("step 1"), "{e}");
    }

    #[test]
    fn expect_no_call_needs_a_bounded_window() {
        let step = |extra: &str| {
            Script::from_toml(&format!(
                "name = \"t\"\n[[steps]]\naction = \"expect_no_call\"\ncall = \"Authorize\"\n{extra}"
            ))
        };
        assert!(step("within_ms = 1\n").is_ok());
        assert!(step("within_ms = 86400000\n").is_ok());
        let e = step("").unwrap_err();
        assert!(e.contains("missing field `within_ms`"), "{e}");
        let e = step("within_ms = 0\n").unwrap_err();
        assert!(e.contains("`within_ms` must be positive"), "{e}");
        let e = step("within_ms = 86400001\n").unwrap_err();
        assert!(e.contains("at most 86400000"), "{e}");
        let e = step("within_ms = 5\ntimeout_ms = 5\n").unwrap_err();
        assert!(e.contains("unknown field `timeout_ms`"), "{e}");
        let e = step("within_ms = 5\nstation = \"\"\n").unwrap_err();
        assert!(e.contains("`station` must not be empty"), "{e}");
        let e = step("within_ms = 5\nafter = \"\"\n").unwrap_err();
        assert!(e.contains("`after` must not be empty"), "{e}");
        // One variable, read when the step runs.
        let script = step("within_ms = \"${window_ms}\"\n").unwrap();
        assert!(matches!(
            &script.steps[0].action,
            Action::ExpectNoCall { within_ms: StepInteger::Var(name), .. } if name == "window_ms"
        ));
        for bad in [
            "\"5000\"",
            "\"${a}${b}\"",
            "\"x${a}\"",
            "\"${}\"",
            "-1",
            "true",
        ] {
            let e = step(&format!("within_ms = {bad}\n")).unwrap_err();
            assert!(e.contains("one variable such as"), "{bad}: {e}");
        }
    }

    #[test]
    fn after_must_name_an_earlier_step() {
        let named =
            |name: &str| format!("[[steps]]\nname = \"{name}\"\naction = \"sleep\"\nms = 1\n");
        let wait = |table: &str, after: &str| {
            format!(
                "[[{table}]]\naction = \"wait_call\"\ncall = \"BootNotification\"\nafter = \"{after}\"\n"
            )
        };
        let load = |body: &str| Script::from_toml(&format!("name = \"t\"\n{body}"));
        // A main step, a cleanup step naming a main step and one naming an earlier cleanup step.
        let script = load(&format!(
            "{}{}[[cleanup]]\nname = \"undo\"\naction = \"sleep\"\nms = 1\n{}{}",
            named("reset"),
            wait("steps", "reset"),
            wait("cleanup", "reset"),
            wait("cleanup", "undo"),
        ))
        .unwrap();
        assert_eq!(script.steps[1].after(), Some("reset"));
        assert_eq!(script.cleanup.len(), 3);
        for (body, wanted) in [
            (
                format!("{}{}", named("a"), wait("steps", "nope")),
                "step 2: `after = \"nope\"` names no step of this script",
            ),
            (
                format!("{}{}", wait("steps", "later"), named("later")),
                "step 1: `after = \"later\"` names a later step",
            ),
            (
                "[[steps]]\nname = \"self\"\naction = \"wait_call\"\ncall = \"X\"\nafter = \"self\"\n"
                    .to_owned(),
                "step 1: `after` must name an earlier step, not this one",
            ),
            (
                format!(
                    "{}{}[[cleanup]]\nname = \"undo\"\naction = \"sleep\"\nms = 1\n",
                    named("a"),
                    wait("steps", "undo")
                ),
                "step 2: `after = \"undo\"` names a later step",
            ),
            (
                format!("{}{}{}", named("a"), named("a"), wait("steps", "a")),
                "step 2: another step is also named \"a\"",
            ),
            (
                format!(
                    "{}{}[[cleanup]]\nname = \"a\"\naction = \"sleep\"\nms = 1\n",
                    named("a"),
                    wait("steps", "a")
                ),
                "cleanup step 1: another step is also named \"a\"",
            ),
        ] {
            let e = load(&body).unwrap_err();
            assert!(e.contains(wanted), "{e}");
            assert!(e.contains("line "), "{e}");
        }
        // Without `after`, names may repeat as before.
        load(&format!("{}{}", named("a"), named("a"))).unwrap();
        // `after` belongs to `wait_call` and `expect_no_call` only.
        let e = load("[[steps]]\nname = \"a\"\naction = \"sleep\"\nms = 1\nafter = \"a\"\n")
            .unwrap_err();
        assert!(e.contains("unknown field `after`"), "{e}");
    }

    #[test]
    fn cleanup_steps_have_the_step_grammar() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"sleep\"\nms = 1\n[[cleanup]]\naction = \"respond\"\ncall = \"Authorize\"\npayload = { idTagInfo = { status = \"Accepted\" } }\n",
        )
        .unwrap();
        assert_eq!(script.cleanup[0].action_name(), "respond");
        let e = err(
            "name = \"t\"\n[[steps]]\naction = \"sleep\"\nms = 1\n[[cleanup]]\naction = \"slep\"\n",
        );
        assert!(e.contains("cleanup step 1") && e.contains("line 5"), "{e}");
        // Cleanup steps alone are not a script.
        let e = err("name = \"t\"\n[[cleanup]]\naction = \"sleep\"\nms = 1\n");
        assert!(e.contains("at least one `[[steps]]`"), "{e}");
    }

    #[test]
    fn the_backlog_remembers_every_named_action() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"wait_call\"\ncall = [\"StatusNotification\", \"NotifyEvent\"]\n\
             [[cleanup]]\naction = \"expect_no_call\"\ncall = \"Heartbeat\"\nwithin_ms = 5\n",
        )
        .unwrap();
        let backlog = Backlog::new(&script);
        for action in [
            "StatusNotification",
            "NotifyEvent",
            "Heartbeat",
            "Authorize",
        ] {
            backlog.record(inbound("CP-1", action, serde_json::json!({"a": action})));
        }
        let store = backlog.seen.lock().unwrap();
        let kept: Vec<&str> = store
            .calls
            .iter()
            .map(|seen| seen.action.as_str())
            .collect();
        assert_eq!(kept, ["StatusNotification", "NotifyEvent", "Heartbeat"]);
        // `wait_call` without a payload check keeps no payload; `expect_no_call` keeps it.
        assert_eq!(store.calls[0].payload, Value::Null);
        assert_eq!(store.calls[2].payload["a"], "Heartbeat");
    }

    fn inbound_at(action: &str, payload: Value, at: DateTime<Utc>) -> CsmsEvent {
        CsmsEvent::Frame {
            station: "CP-1".to_owned(),
            ts: at,
            direction: Direction::In,
            frame: Frame::call("1", action, payload),
        }
    }

    #[test]
    fn a_mark_hides_earlier_calls_from_take_and_find() {
        let wanted = HashMap::from([("A".to_owned(), true), ("B".to_owned(), true)]);
        let backlog = Backlog::with_wanted(wanted, 1_000_000);
        let t0 = DateTime::<Utc>::UNIX_EPOCH;
        let at = |ms: i64| t0 + TimeDelta::milliseconds(ms);
        backlog.record(inbound_at("A", serde_json::json!({"n": 1}), at(10)));
        backlog.record(inbound_at("B", serde_json::json!({"n": 2}), at(20)));
        backlog.record(inbound_at("A", serde_json::json!({"n": 3}), at(30)));
        let calls = ["A".to_owned(), "B".to_owned()];
        let want = |since: Option<i64>| Want {
            station: Some("CP-1"),
            calls: &calls,
            contains: None,
            since: since.map(at),
        };
        let pattern = serde_json::json!({"n": {"$gte": 2}});
        let NoCallFailed::Arrived(found) = backlog
            .find_unwanted(
                &Want {
                    contains: Some(&pattern),
                    ..want(Some(0))
                },
                at(0),
                at(25),
            )
            .unwrap()
        else {
            panic!("expected the matching CALL");
        };
        assert_eq!((found.action.as_str(), found.after_ms), ("B", 20));
        // The window ends before the third CALL.
        assert!(
            backlog
                .find_unwanted(&want(Some(21)), at(21), at(25))
                .is_none()
        );
        let (second, received, _) = backlog.take(&want(Some(15))).unwrap();
        assert_eq!(second["n"], 2);
        assert_eq!(received, at(20));
        assert_eq!(backlog.take(&want(Some(15))).unwrap().0["n"], 3);
        assert!(backlog.take(&want(Some(15))).is_none());
        // Taken CALLs do not count for `expect_no_call`; the first one is still there.
        assert!(
            backlog
                .find_unwanted(&want(Some(15)), at(15), at(99))
                .is_none()
        );
        assert_eq!(backlog.take(&want(None)).unwrap().0["n"], 1);
    }

    #[test]
    fn unset_variables_are_found_in_substituted_fields_only() {
        let mut vars = Vars::new();
        vars.insert("set", serde_json::json!(1)).unwrap();
        let params = |value: Value| unset_variable(&value, &vars);
        assert_eq!(
            params(serde_json::json!({"station": "CP-${set}", "payload": {"a": ["x", "${tx}"]}})),
            Some("tx".to_owned())
        );
        assert_eq!(
            params(serde_json::json!({"payload": {"a": "$${tx} ${set}"}})),
            None
        );
        assert_eq!(
            params(serde_json::json!({"call": "${x}", "after": "${y}", "capture": {"a": "${z}"}})),
            None
        );
        assert_eq!(params(serde_json::json!({"payload": {"${key}": 1}})), None);
    }

    /// The TOML blocks of the "CSMS scripts" section of `docs/scenarios.md` load: whole scripts
    /// alone, fragments (no `name`) together in their order.
    #[test]
    fn the_documented_script_examples_load() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/scenarios.md");
        let docs = std::fs::read_to_string(path).unwrap();
        let start = docs.find("\n## CSMS scripts").unwrap();
        let end = start + docs[start..].find("\n## Reports").unwrap();
        let mut fragments = String::from("name = \"docs\"\nocpp_version = \"2.0.1\"\n");
        let mut whole = 0;
        for block in docs[start..end].split("```toml\n").skip(1) {
            let block = &block[..block.find("```").unwrap()];
            if block.starts_with("name = ") {
                Script::from_toml(block).unwrap_or_else(|e| panic!("{e}\n{block}"));
                whole += 1;
            } else {
                fragments.push_str(block);
            }
        }
        let script = Script::from_toml(&fragments).unwrap_or_else(|e| panic!("{e}\n{fragments}"));
        assert!(whole >= 2 && !script.cleanup.is_empty(), "{whole}");
        assert!(script.steps.iter().any(|step| step.after().is_some()));
    }

    #[test]
    fn check_schemas_is_an_optional_boolean() {
        let step = "[[steps]]\naction = \"sleep\"\nms = 1\n";
        assert!(
            !Script::from_toml(&format!("name = \"t\"\n{step}"))
                .unwrap()
                .check_schemas
        );
        let script = Script::from_toml(&format!(
            "name = \"t\"\nocpp_version = \"2.0.1\"\ncheck_schemas = true\n{step}"
        ))
        .unwrap();
        assert!(script.check_schemas);
        let e = err(&format!("name = \"t\"\ncheck_schemas = \"yes\"\n{step}"));
        assert!(e.contains("check_schemas") || e.contains("bool"), "{e}");
    }

    #[test]
    fn manual_action_is_parsed_and_checked() {
        let script = Script::from_toml(
            "name = \"t\"\n[[steps]]\naction = \"manual_action\"\nstation = \"CP-1\"\ntext = \"Plug in on EVSE ${evse}.\"\n\
             call = [\"StatusNotification\", \"TransactionEvent\"]\npayload_contains = { evseId = { \"$exists\" = true } }\n\
             capture = { tx = \"/transactionInfo/transactionId\" }\nexample = { action = \"plug\", evse = \"${evse}\" }\n\
             [[steps]]\naction = \"manual_action\"\ntext = \"Reset it.\"\ncall = \"BootNotification\"\n",
        )
        .unwrap();
        assert_eq!(script.steps[0].action_name(), "manual_action");
        assert_eq!(
            script.steps[0].title(),
            "manual_action CP-1 StatusNotification|TransactionEvent"
        );
        assert_eq!(script.steps[1].title(), "manual_action BootNotification");
        let Action::Manual { timeout_ms, .. } = &script.steps[1].action else {
            panic!("{:?}", script.steps[1].action);
        };
        assert_eq!(*timeout_ms, 300_000);
        let step = |body: &str| {
            Script::from_toml(&format!(
                "name = \"t\"\n[[steps]]\naction = \"manual_action\"\n{body}\n"
            ))
        };
        let confirmation = step("text = \"Connect the vehicle.\"\nconfirm = true").unwrap();
        assert_eq!(confirmation.steps[0].title(), "manual_action confirm");
        for (body, wanted) in [
            ("call = \"Authorize\"", "missing field `text`"),
            ("text = \"x\"", "missing field `call`"),
            ("text = \"x\"\nconfirm = false", "missing field `call`"),
            (
                "text = \"x\"\nconfirm = true\ncall = \"Authorize\"",
                "cannot be combined",
            ),
            (
                "text = \"x\"\nconfirm = true\ncall = []",
                "1 to 32 action names",
            ),
            (
                "text = \"x\"\nconfirm = true\ncapture = { a = \"/field\" }",
                "cannot be combined",
            ),
            (
                "text = \"x\"\nconfirm = true\npayload_contains = {}",
                "cannot be combined",
            ),
            (
                "text = \"  \"\ncall = \"Authorize\"",
                "`text` must not be empty",
            ),
            ("text = \"x\"\ncall = []", "1 to 32 action names"),
            (
                "text = \"x\"\ncall = \"Authorize\"\ntimeout_ms = 0",
                "`timeout_ms` must be positive",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\ntimeout_ms = 86400001",
                "at most 86400000",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\nstation = \"\"",
                "`station` must not be empty",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\nexample = \"plug\"",
                "`example` must be a table",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\nexample = { evse = 1 }",
                "`example` needs an `action`",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\nexample = { action = 1 }",
                "`example.action` must be a string",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\npayload_contains = { a = { \"$bogus\" = 1 } }",
                "unknown match operator",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\ncapture = { \"a b\" = \"/x\" }",
                "a b",
            ),
            (
                "text = \"x\"\ncall = \"Authorize\"\nafter = \"y\"",
                "unknown field `after`",
            ),
        ] {
            let e = step(body).unwrap_err();
            assert!(e.contains("step 1") && e.contains(wanted), "{body}: {e}");
        }
        let long = "x".repeat(MAX_MANUAL_TEXT_CHARS + 1);
        let e = step(&format!("text = \"{long}\"\ncall = \"Authorize\"")).unwrap_err();
        assert!(e.contains("at most 1000 characters"), "{e}");
        // With a variable the length is checked when the step runs.
        step(&format!("text = \"{long}${{v}}\"\ncall = \"Authorize\"")).unwrap();
        // The backlog keeps the payload a manual_action matches on.
        let backlog = Backlog::new(&script);
        assert_eq!(backlog.wanted.get("StatusNotification"), Some(&true));
        assert_eq!(backlog.wanted.get("BootNotification"), Some(&false));
    }

    #[test]
    fn schema_checks_reject_malformed_input_without_copying_its_text() {
        let script = Script::from_toml(
            "name = 'incoming'\n[[steps]]\naction = 'wait_call'\ncall = 'BootNotification'\n",
        )
        .unwrap();
        let malformed = CsmsEvent::Malformed {
            station: "CP-1".to_owned(),
            text: "private frame body".to_owned(),
        };
        let unchecked = Backlog::new(&script);
        unchecked.record(malformed.clone());
        assert!(unchecked.take_finding().is_none());
        let checked = Backlog::new(&Script {
            check_schemas: true,
            ..script
        });
        checked.record(malformed);
        let finding = checked.take_finding().unwrap();
        assert!(finding.reason.contains("CP-1"));
        assert!(finding.reason.contains("malformed"));
        assert!(!format!("{finding:?}").contains("private frame body"));
    }

    #[test]
    fn an_invalid_inbound_call_queues_a_redacted_finding() {
        let script = Script::from_toml(
            "name = \"t\"\ncheck_schemas = true\n[[steps]]\naction = \"wait_call\"\ncall = \"Heartbeat\"\n",
        )
        .unwrap();
        let backlog = Backlog::new(&script);
        assert!(backlog.schemas.is_some());
        // Valid CALLs of any action, also ones no step names, leave nothing.
        backlog.record(inbound("CP-1", "Heartbeat", serde_json::json!({})));
        backlog.record(inbound(
            "CP-1",
            "Authorize",
            serde_json::json!({"idTag": "A"}),
        ));
        assert_eq!(backlog.take_finding(), None);
        backlog.record(inbound(
            "CP-1",
            "StatusNotification",
            serde_json::json!({"connectorId": 1, "errorCode": "NoError", "status": "Bogus"}),
        ));
        let finding = backlog.take_finding().unwrap();
        assert!(
            finding.reason.starts_with(
                "check_schemas: the StatusNotification CALL from CP-1 is invalid: StatusNotification request violates OCPP 1.6J schema"
            ) && finding.reason.contains("/status"),
            "{finding:?}"
        );
        assert_eq!(
            finding.expected,
            "a StatusNotification request valid against the OCPP 1.6J schema"
        );
        assert!(finding.actual.contains("Bogus"), "{finding:?}");
        // Only the wanted action is remembered, as before.
        assert_eq!(backlog.seen.lock().unwrap().calls.len(), 1);
        // An action the version does not have is a violation; a payload too large to check
        // is reported as such.
        backlog.record(inbound("CP-1", "TransactionEvent", serde_json::json!({})));
        assert!(
            backlog
                .take_finding()
                .unwrap()
                .reason
                .contains("is not an OCPP 1.6J action")
        );
        backlog.record(inbound(
            "CP-1",
            "Heartbeat",
            serde_json::json!({"truncated": true, "originalBytes": 70000}),
        ));
        let finding = backlog.take_finding().unwrap();
        assert!(finding.reason.contains("too large to check"), "{finding:?}");
        assert!(backlog.take_finding().is_none());
    }

    #[tokio::test]
    async fn findings_are_capped_and_wake_the_waiter() {
        let mut backlog = Backlog::with_wanted(HashMap::new(), 1000);
        backlog.schemas = Some(SchemaRegistry::for_protocol(Protocol::V16).unwrap());
        let backlog = Arc::new(backlog);
        let waiter = {
            let backlog = Arc::clone(&backlog);
            tokio::spawn(async move { backlog.next_finding().await })
        };
        backlog.record(inbound("CP-1", "Authorize", serde_json::json!({})));
        let finding = timeout(Duration::from_secs(5), waiter)
            .await
            .expect("the waiter must wake")
            .unwrap();
        assert!(finding.reason.contains("Authorize"), "{finding:?}");
        for _ in 0..FINDINGS_CAP + 5 {
            backlog.record(inbound("CP-1", "Authorize", serde_json::json!({})));
        }
        assert_eq!(backlog.findings.lock().unwrap().len(), FINDINGS_CAP);
    }

    #[test]
    fn a_timed_out_wait_learns_what_did_not_match() {
        let wanted = HashMap::from([("A".to_owned(), true), ("B".to_owned(), true)]);
        let backlog = Backlog::with_wanted(wanted, 1_000_000);
        let t0 = DateTime::<Utc>::UNIX_EPOCH;
        let at = |ms: i64| t0 + TimeDelta::milliseconds(ms);
        let calls = ["A".to_owned()];
        let pattern = serde_json::json!({"n": 9});
        let want = |since: Option<i64>| Want {
            station: Some("CP-1"),
            calls: &calls,
            contains: Some(&pattern),
            since: since.map(at),
        };
        assert_eq!(backlog.unmatched(&want(None)), Unmatched::None);
        backlog.record(inbound_at("A", serde_json::json!({"n": 1}), at(10)));
        backlog.record(inbound_at("B", serde_json::json!({"n": 2}), at(20)));
        backlog.record(inbound_at("A", serde_json::json!({"n": 3}), at(30)));
        let Unmatched::Newest {
            station,
            action,
            payload,
        } = backlog.unmatched(&want(None))
        else {
            panic!("no newest");
        };
        assert_eq!((station.as_str(), action.as_str()), ("CP-1", "A"));
        assert_eq!(payload, Some(serde_json::json!({"n": 3})));
        // Before the mark does not count.
        assert_eq!(backlog.unmatched(&want(Some(31))), Unmatched::None);
        // Taken ones are not shown, but said.
        let any = Want {
            contains: None,
            ..want(None)
        };
        assert!(backlog.take(&any).is_some() && backlog.take(&any).is_some());
        assert_eq!(backlog.unmatched(&want(None)), Unmatched::AllTaken);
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
