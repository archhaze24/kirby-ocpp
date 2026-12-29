//! `kirby-csms`: terminal OCPP 1.6J, 2.0.1 and 2.1 central system for charge point firmware
//! development and load tests. A terminal UI on an interactive terminal, headless otherwise.

mod api;
mod automation;
mod cli;
mod commands;
mod ctl;
mod headless;
mod operator;
mod record;
mod replay;
mod script;
mod settings;
mod stdin_cmd;
mod suite;

use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use kirby_csms_core::{
    CsmsConfig, CsmsEvent, CsmsHandle, CsmsServer, server_config_from_pem,
    server_config_with_client_ca,
};
use kirby_ocpp_core::scenario::{
    JunitRun, JunitSuite, ScenarioReport, StepStatus, junit_xml, junit_xml_runs_for,
};
use tokio::sync::broadcast;

use crate::cli::{Cli, PrintFormat};
use crate::headless::{Output, Sink, sanitize};
use crate::script::{RunOptions, Script};
use crate::suite::Plan;

/// Project license line and third-party notices (`--licenses`).
const LICENSES: &str = concat!(
    "kirby-csms is distributed under the MIT license (see LICENSE in the source repository).\n\n",
    include_str!("../THIRD_PARTY_NOTICES.md")
);

/// Bad usage or configuration.
const EXIT_USAGE: u8 = 2;
/// A script run stopped by SIGINT (128 + 2, the shell convention).
const EXIT_INTERRUPTED: u8 = 130;

/// Stack of the thread that runs the async main: the Windows default of 1 MiB is too small for debug builds.
const MAIN_STACK: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let thread = std::thread::Builder::new()
        .name("main".into())
        .stack_size(MAIN_STACK)
        .spawn(|| {
            match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(async_main()),
                Err(error) => {
                    eprintln!("error: cannot start the async runtime: {error}");
                    ExitCode::FAILURE
                }
            }
        });
    let thread = match thread {
        Ok(thread) => thread,
        Err(error) => {
            eprintln!("error: cannot start the main thread: {error}");
            return ExitCode::FAILURE;
        }
    };
    match thread.join() {
        Ok(code) => code,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the startup sequence reads best in one place"
)]
async fn async_main() -> ExitCode {
    // `ctl` is a client of a running server. It is dispatched before the server flags are
    // parsed, so the server's environment variables and flag rules never apply to it.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "ctl") {
        return ctl::run().await;
    }
    let mut cli = Cli::parse_args();
    if cli.licenses {
        print!("{LICENSES}");
        return ExitCode::SUCCESS;
    }
    if cli.print_config.is_some() {
        return print_config(&mut cli);
    }
    // Everything that can be wrong with the input is found before the server binds.
    let script = match suite::load(&cli) {
        Ok(script) => script,
        Err(error) => return usage_error(&error),
    };
    let replay = match cli
        .replay
        .as_deref()
        .map(|path| replay::Replay::load(path, cli.timeout))
        .transpose()
    {
        Ok(replay) => replay,
        Err(error) => return usage_error(&error),
    };
    let mut config = match build_config(&mut cli) {
        Ok(config) => config,
        Err(error) => return usage_error(&error),
    };
    config.upstream = match upstream_config(&cli).await {
        Ok(upstream) => upstream,
        Err(error) => return usage_error(&error),
    };
    if cli.check_config {
        return check_config(&cli);
    }
    let target = match record::target(&cli) {
        Ok(target) => target,
        Err(error) => return usage_error(&error),
    };
    record::scope(target, |sink| run_server(cli, script, replay, config, sink)).await
}

async fn run_server(
    cli: Cli,
    script: Option<Plan>,
    replay: Option<replay::Replay>,
    config: kirby_csms_core::CsmsConfig,
    recording: Option<kirby_ocpp_core::recording::RecordSink>,
) -> ExitCode {
    let api_plan = match prepare_api(&cli).await {
        Ok(plan) => plan,
        Err(code) => return code,
    };
    headless::init_time(cli.time.mode());
    let out = match Output::open(cli.json, cli.log_file.as_deref()) {
        Ok(out) => out,
        Err(error) => return usage_error(&format!("cannot open the log file: {error}")),
    };

    // The rules and the event receivers of the log and the script exist before the first
    // station is accepted: no reply is decided without them and no event is missed.
    let (handle, observer, startup) = match start_server(
        config,
        recording,
        replay.is_some(),
        &cli.blocks.rules,
        script.is_some(),
    )
    .await
    {
        Ok(started) => started,
        Err(code) => return code,
    };
    let (sink_events, script_events, api_events) = (startup.sink, startup.script, startup.api);
    let session = open_tui(&cli, &handle, api_plan.as_ref());
    if session.is_some() {
        // The screen belongs to the UI; `--log-file` still gets every event.
        out.set_stdout(false);
    }
    // Headless runs: register the signal handlers before `listening` is printed, so a signal
    // sent after that line is never lost to the default action.
    let mut shutdown = session.is_none().then(Shutdown::install);
    let options = run_options(&cli, script.as_ref(), &out).await;
    // The event receivers already exist. Print the listener address before any events.
    headless::announce(&out, &handle);
    if let Some(plan) = &api_plan {
        headless::announce_api(&out, plan.addr, plan.tls.is_some(), plan.web);
    }
    startup_notes(&handle, &cli, Some(&out));
    let limits = commands::new_limits();
    let web_url = api_plan.as_ref().and_then(ApiPlan::web_url);
    let api = api_plan.map(|plan| plan.spawn(&handle, &limits, api_events));
    let scheduler = start_automation(&handle, &cli, &limits, &out);
    let sink = (session.is_none() || cli.log_file.is_some())
        .then(|| Sink::spawn(&handle, sink_events, out.clone()));

    // Stdin commands: on request, or by default when stdin is a pipe or a file and no script
    // is running. Never on a terminal by default (nobody types JSON lines unasked).
    let stdin =
        cli.stdin || (script.is_none() && replay.is_none() && !std::io::stdin().is_terminal());
    if stdin {
        stdin_cmd::spawn(handle.clone(), out.clone(), limits);
    }

    let code = if let Some(session) = session {
        match session
            .run(handle.clone(), tui_options(&cli, web_url))
            .await
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                // The terminal may be gone (SIGHUP): `eprintln!` would panic and skip the
                // shutdown below.
                use std::io::Write as _;
                let _ = writeln!(std::io::stderr(), "error: {error}");
                ExitCode::FAILURE
            }
        }
    } else if let (Some(plan), Some(events)) = (&script, script_events) {
        run_plan(
            &cli,
            plan,
            &handle,
            events,
            &out,
            &options,
            shutdown.as_mut(),
        )
        .await
    } else if let (Some(replay), Some(mut observer)) = (&replay, observer) {
        run_replay(
            &cli,
            replay,
            &handle,
            &mut observer,
            &out,
            shutdown.as_mut(),
        )
        .await
    } else {
        let _ = wait_shutdown(shutdown.as_mut()).await;
        ExitCode::SUCCESS
    };
    // The API stops last: event streams then still get the closing `disconnected` events.
    scheduler.finish().await;
    handle.shutdown().await;
    if let Some(api) = api {
        api.finish().await;
    }
    if let Some(sink) = sink {
        sink.finish().await;
    }
    out.finish();
    code
}

/// Print the listener addresses before entering the alternate screen so they
/// remain in the scrollback after the terminal UI closes.
fn open_tui(
    cli: &Cli,
    handle: &CsmsHandle,
    api_plan: Option<&ApiPlan>,
) -> Option<kirby_csms_tui::Session> {
    if !cli.wants_tui(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        return None;
    }
    eprintln!("listening on {}", handle.url());
    if let Some(plan) = api_plan {
        plan.print_urls();
    }
    startup_notes(handle, cli, None);
    match kirby_csms_tui::Session::enter() {
        Ok(session) => Some(session),
        Err(error) => {
            eprintln!("note: terminal UI unavailable ({error}); running headless");
            None
        }
    }
}

fn start_automation(
    handle: &CsmsHandle,
    cli: &Cli,
    limits: &commands::CommandLimits,
    out: &std::sync::Arc<Output>,
) -> automation::Scheduler {
    automation::Scheduler::spawn(
        handle.clone(),
        cli.blocks.commands.clone(),
        limits.clone(),
        out.clone(),
        Duration::from_secs(cli.call_timeout),
    )
}

/// Runs one script or a suite against the live server.
async fn run_plan(
    cli: &Cli,
    plan: &Plan,
    handle: &CsmsHandle,
    events: broadcast::Receiver<CsmsEvent>,
    out: &std::sync::Arc<Output>,
    options: &RunOptions,
    shutdown: Option<&mut Shutdown>,
) -> ExitCode {
    match plan {
        Plan::Single(script) => {
            run_script(cli, script, handle, events, out, options, shutdown).await
        }
        Plan::Suite(entries) => {
            suite::run(cli, entries, handle, events, out, options, shutdown).await
        }
    }
}

/// How script runs reach the operator and the output: the `--on-manual-action` command, and
/// the prompts through `out` (they follow `--json` and reach the log file).
async fn run_options(cli: &Cli, plan: Option<&Plan>, out: &std::sync::Arc<Output>) -> RunOptions {
    let confirmations =
        if cli.on_manual_action.is_none() && plan.is_some_and(Plan::needs_confirmation) {
            Some(stdin_cmd::Confirmations::start().await)
        } else {
            None
        };
    RunOptions {
        operator: cli.on_manual_action.clone().map(|command| {
            std::sync::Arc::new(operator::HookOperator::new(command))
                as std::sync::Arc<dyn script::Operator>
        }),
        output: Some(out.clone()),
        confirmations,
    }
}

/// `--print-config`: the effective settings, without reading any file the settings point to.
fn print_config(cli: &mut Cli) -> ExitCode {
    use std::io::Write as _;
    let checked = cli
        .apply_env_auth_keys(std::env::var("KIRBY_CSMS_AUTH_KEY").ok().as_deref())
        .and_then(|()| cli.parse_upstream())
        .and_then(|()| cli.validate_security());
    if let Err(error) = checked {
        return usage_error(&error);
    }
    let text = match cli.print_config {
        Some(PrintFormat::Toml) => cli.config_toml(),
        _ => match serde_json::to_string_pretty(&cli.config_json()) {
            Ok(json) => format!("{json}\n"),
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        },
    };
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

/// `--check-config`: everything that is checked before the server binds has passed.
fn check_config(cli: &Cli) -> ExitCode {
    if let Err(error) = cli.api_token() {
        return usage_error(&error);
    }
    if let Err(error) = load_api_tls(cli) {
        return usage_error(&error);
    }
    for warning in cli::subprotocol_warnings(&cli.subprotocol) {
        stderr_line(&format!("warning: {warning}"));
    }
    let source = match (&cli.config, &cli.profile) {
        (Some(path), Some(profile)) => {
            format!("{}, profile {profile}", settings::absolute_text(path))
        }
        (Some(path), None) => settings::absolute_text(path),
        _ => "no configuration file".to_owned(),
    };
    println!("OK: configuration is valid ({source})");
    ExitCode::SUCCESS
}

/// Installs the `[[rule]]` blocks of the configuration file: response rules and faults, for
/// all stations or, with `station` and `protocol`, for one station and protocol.
fn apply_rules(handle: &CsmsHandle, rules: &[settings::RuleBlock]) -> Result<(), String> {
    for rule in rules {
        let scope = commands::scope_of(rule.station.as_deref(), rule.protocol.as_deref())
            .map_err(|error| format!("rule for {}: {error}", sanitize(&rule.action)))?;
        match rule.behavior {
            settings::RuleBehavior::Respond => {
                let payload = rule.payload.clone().unwrap_or_default();
                commands::set_rule(handle, &scope, &rule.action, payload)
                    .map_err(|error| format!("rule for {}: {error}", sanitize(&rule.action)))?;
            }
            settings::RuleBehavior::Fault(kind) => {
                let payload = rule.payload.clone();
                commands::inject_fault(handle, &rule.action, kind, payload, rule.times, scope)
                    .map_err(|error| format!("rule for {}: {error}", sanitize(&rule.action)))?;
            }
        }
    }
    Ok(())
}

/// Adds the keys of the `[[station]]` blocks; entries given on the command line win.
fn merge_station_keys(
    config: &mut CsmsConfig,
    stations: &[settings::StationBlock],
) -> Result<(), String> {
    for station in stations {
        if let Some(path) = &station.auth_key_file {
            let key = cli::read_key_file(
                path,
                &format!("station `{}` auth_key_file", sanitize(&station.id)),
            )?;
            config
                .security
                .keys
                .entry(station.id.clone())
                .or_insert(key);
        }
    }
    Ok(())
}

/// Applies the security flags and builds the engine configuration.
fn build_config(cli: &mut Cli) -> Result<CsmsConfig, String> {
    cli.apply_env_auth_keys(std::env::var("KIRBY_CSMS_AUTH_KEY").ok().as_deref())?;
    cli.parse_upstream()?;
    cli.validate_security()?;
    cli.load_default_key_file()?;
    let mut config = cli.csms_config();
    merge_station_keys(&mut config, &cli.blocks.stations)?;
    if let Some(path) = &cli.auth_keys_file {
        merge_auth_keys_file(&mut config, path)?;
    }
    cli.require_keys(&config)?;
    if let (Some(cert), Some(key)) = (&cli.tls_cert, &cli.tls_key) {
        load_tls(&mut config, cert, key, cli.tls_client_ca.as_deref())?;
    }
    config.signing_ca = cli.load_signing_ca()?;
    Ok(config)
}

/// The relay target of `--upstream`, with the TLS client configuration of `--upstream-ca`,
/// `--upstream-cert` and `--upstream-key` read now (without them a wss:// upstream is checked
/// against the system roots). Wildcard server certificates are accepted: refusing them is a
/// rule for charge points, not for a relay.
async fn upstream_config(cli: &Cli) -> Result<Option<kirby_csms_core::UpstreamConfig>, String> {
    let Some(url) = &cli.upstream else {
        return Ok(None);
    };
    let mut upstream = kirby_csms_core::UpstreamConfig::new(url.clone());
    if cli.upstream_ca.is_some() || cli.upstream_cert.is_some() {
        let tls = kirby_ocpp_core::config::TlsConfig {
            ca_file: cli.upstream_ca.clone(),
            cert_file: cli.upstream_cert.clone(),
            key_file: cli.upstream_key.clone(),
            allow_wildcard_certificates: true,
            ..kirby_ocpp_core::config::TlsConfig::default()
        };
        let client = kirby_ocpp_core::ws::tls_client_config(&tls)
            .await
            .map_err(|e| format!("upstream: {e}"))?;
        upstream.tls = Some(client);
    }
    Ok(Some(upstream))
}

/// The bound API listener with its address and token.
struct ApiPlan {
    listener: tokio::net::TcpListener,
    addr: std::net::SocketAddr,
    token: Option<String>,
    tls: Option<std::sync::Arc<api::TlsConfig>>,
    /// Whether the listener also serves the web UI.
    web: bool,
}

impl ApiPlan {
    /// The URL of the web UI, when it is on.
    fn web_url(&self) -> Option<String> {
        self.web
            .then(|| headless::web_url(self.addr, self.tls.is_some()))
    }

    /// Prints the `api listening` line, and with the web UI the `web UI on` line, on stderr.
    fn print_urls(&self) {
        let tls = self.tls.is_some();
        eprintln!("api listening on {}", headless::api_url(self.addr, tls));
        if self.web {
            eprintln!("web UI on {}", headless::web_url(self.addr, tls));
        }
    }

    /// Starts serving on the bound listener.
    fn spawn(
        self,
        handle: &CsmsHandle,
        limits: &commands::CommandLimits,
        events: broadcast::Receiver<CsmsEvent>,
    ) -> api::Api {
        let access = api::Access {
            token: self.token,
            tls: self.tls,
            web: self.web,
        };
        api::spawn_with_events(
            self.listener,
            handle.clone(),
            limits.clone(),
            access,
            events,
        )
    }
}

/// Loads the certificate, key and optional client CA of the API (`--api-tls-cert`).
fn load_api_tls(cli: &Cli) -> Result<Option<std::sync::Arc<api::TlsConfig>>, String> {
    let (Some(cert), Some(key)) = (&cli.api_tls_cert, &cli.api_tls_key) else {
        return Ok(None);
    };
    read_tls(cert, key, cli.api_tls_client_ca.as_deref())
        .map(Some)
        .map_err(|error| format!("API TLS: {error}"))
}

/// Validates the API flags and binds its listener (before the CSMS starts, so a busy port
/// fails early). `None` when neither `--api-listen` nor `--web` is given.
async fn prepare_api(cli: &Cli) -> Result<Option<ApiPlan>, ExitCode> {
    let token = cli.api_token().map_err(|error| usage_error(&error))?;
    let tls = load_api_tls(cli).map_err(|error| usage_error(&error))?;
    let Some(addr) = cli.api_addr() else {
        return Ok(None);
    };
    let listener = api::bind(addr).await.map_err(|error| {
        let hint = if cli.api_listen.is_none() {
            " (the default of --web); pass --api-listen ADDR to use another address"
        } else {
            ""
        };
        eprintln!("error: cannot bind the API listener {addr}: {error}{hint}");
        ExitCode::FAILURE
    })?;
    let addr = listener.local_addr().unwrap_or(addr);
    Ok(Some(ApiPlan {
        listener,
        addr,
        token,
        tls,
        web: cli.web,
    }))
}

/// Adds the keys of an `--auth-keys-file`; entries given on the command line win.
fn merge_auth_keys_file(config: &mut CsmsConfig, path: &Path) -> Result<(), String> {
    use std::io::Read as _;
    cli::warn_if_shared(path);
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(cli::AUTH_KEYS_FILE_MAX + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() as u64 > cli::AUTH_KEYS_FILE_MAX {
        return Err(format!(
            "{} is larger than {} bytes",
            path.display(),
            cli::AUTH_KEYS_FILE_MAX
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("cannot read {}: not valid UTF-8", path.display()))?;
    let keys = cli::parse_auth_keys_text(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    for (id, key) in keys {
        config.security.keys.entry(id).or_insert(key);
    }
    Ok(())
}

/// The terminal UI settings that come from the output flags: color (`--color`, `NO_COLOR`) and
/// the clock of the log rows (`--time`).
fn tui_options(cli: &cli::Cli, web_url: Option<String>) -> kirby_csms_tui::TuiOptions {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    kirby_csms_tui::TuiOptions {
        monochrome: cli.color.monochrome(no_color),
        time: cli.time.mode(),
        web_url,
        upstream: cli.upstream.as_ref().map(cli::upstream_example),
        signing_ca: cli.signing_ca_cert.is_some() && cli.signing_ca_key.is_some(),
        ..kirby_csms_tui::TuiOptions::default()
    }
}

/// Extra startup lines on stderr, after the `listening` line: a warning for an open profile 0
/// listener on a non-loopback address, how stations connect (omitted with `--json`) and where
/// they are relayed with `--upstream`.
/// Printed once, whichever path reaches it first (the TUI path prints before the screen opens).
fn startup_notes(handle: &kirby_csms_core::CsmsHandle, cli: &Cli, out: Option<&Output>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| print_startup_notes(handle, cli, out));
}

/// Headless runs print the notes through `out` (the same ordered queue as the `listening`
/// line, so the lines are whole and in order on one stream); the terminal UI path prints them
/// on stderr before the screen opens. Each line goes out in one write.
fn print_startup_notes(handle: &kirby_csms_core::CsmsHandle, cli: &Cli, out: Option<&Output>) {
    let note = |text: &str| match out {
        Some(out) => out.event(
            &serde_json::json!({"type": "note", "text": text}),
            &format!("note: {text}"),
        ),
        None => stderr_line(&format!("note: {text}")),
    };
    let warn = |text: &str| match out {
        Some(out) => out.event(
            &serde_json::json!({"type": "warning", "text": text}),
            &format!("warning: {text}"),
        ),
        None => stderr_line(&format!("warning: {text}")),
    };
    let addr = handle.local_addr();
    if handle.security_profile().number() == 0 && !addr.ip().is_loopback() {
        warn(
            "security profile 0 on a non-loopback address: any peer can connect and take over a station id; see docs/security.md",
        );
    }
    for text in cli::subprotocol_warnings(&cli.subprotocol) {
        warn(&text);
    }
    if !cli.json {
        note(&format!(
            "stations connect to {}",
            kirby_csms_tui::ui::station_url_example(&handle.url(), true)
        ));
    }
    if let Some(url) = &cli.upstream {
        note(&format!(
            "stations are relayed to {}",
            cli::upstream_example(url)
        ));
    }
}

/// Writes one line to stderr in a single write, so it cannot be split by another writer.
fn stderr_line(line: &str) {
    use std::io::Write as _;
    let _ = std::io::stderr().write_all(format!("{line}\n").as_bytes());
}

/// What exists before the server accepts its first connection, besides the rules.
struct Startup {
    /// Events for the log sink.
    sink: broadcast::Receiver<CsmsEvent>,
    /// Events for the script run, when there is a script.
    script: Option<broadcast::Receiver<CsmsEvent>>,
    /// Events for the API ring, including connections made during startup.
    api: broadcast::Receiver<CsmsEvent>,
}

/// Starts the server and, before it accepts a connection, installs the `[[rule]]` blocks and
/// takes the event receivers. A bind error names the address that could not be bound; a bad
/// rule is a usage error (the listener is closed again without accepting anything).
async fn start_server(
    config: kirby_csms_core::CsmsConfig,
    recording: Option<kirby_ocpp_core::recording::RecordSink>,
    observe: bool,
    rules: &[settings::RuleBlock],
    wants_script_events: bool,
) -> Result<
    (
        kirby_csms_core::CsmsHandle,
        Option<kirby_csms_core::Observer>,
        Startup,
    ),
    ExitCode,
> {
    let listen = config.listen;
    let options = kirby_csms_core::StartOptions {
        recording,
        observe: observe.then_some(replay::OBSERVER_CAPACITY),
    };
    let started = CsmsServer::start_initialized(config, options, |handle| {
        apply_rules(handle, rules)?;
        Ok::<_, String>(Startup {
            sink: handle.subscribe(),
            script: wants_script_events.then(|| handle.subscribe()),
            api: handle.subscribe(),
        })
    })
    .await;
    match started {
        Ok(started) => Ok(started),
        Err(kirby_csms_core::InitError::Init(error)) => Err(usage_error(&error)),
        Err(kirby_csms_core::InitError::Start(kirby_csms_core::CsmsError::Bind(error))) => {
            eprintln!("error: failed to bind the CSMS listener {listen}: {error}");
            Err(ExitCode::FAILURE)
        }
        Err(kirby_csms_core::InitError::Start(error)) => {
            eprintln!("error: {error}");
            Err(ExitCode::FAILURE)
        }
    }
}

fn usage_error(error: &str) -> ExitCode {
    eprintln!("error: {error}");
    ExitCode::from(EXIT_USAGE)
}

fn load_tls(
    config: &mut CsmsConfig,
    cert: &Path,
    key: &Path,
    client_ca: Option<&Path>,
) -> Result<(), String> {
    config.tls = Some(read_tls(cert, key, client_ca)?);
    Ok(())
}

/// Reads the PEM files and builds the rustls configuration (shared by the OCPP listener and
/// the API); a client CA turns on mutual TLS.
fn read_tls(
    cert: &Path,
    key: &Path,
    client_ca: Option<&Path>,
) -> Result<std::sync::Arc<api::TlsConfig>, String> {
    let read = |path: &Path| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let (cert, key) = (read(cert)?, read(key)?);
    let tls = match client_ca {
        Some(ca) => server_config_with_client_ca(&cert, &key, &read(ca)?),
        None => server_config_from_pem(&cert, &key),
    };
    tls.map_err(|e| e.to_string())
}

/// SIGINT, SIGTERM and SIGHUP (Ctrl-C and a closed console window on Windows), registered up
/// front so no signal is lost between startup and the wait.
struct Shutdown {
    #[cfg(unix)]
    term: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    int: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    hup: Option<tokio::signal::unix::Signal>,
    #[cfg(windows)]
    close: Option<tokio::signal::windows::CtrlClose>,
}

impl Shutdown {
    fn install() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Self {
                term: signal(SignalKind::terminate()).ok(),
                int: signal(SignalKind::interrupt()).ok(),
                hup: signal(SignalKind::hangup()).ok(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                #[cfg(windows)]
                close: tokio::signal::windows::ctrl_close().ok(),
            }
        }
    }

    /// Resolves on the next signal; `true` means SIGINT (Ctrl-C). SIGHUP and a closed console
    /// window are handled like SIGTERM.
    #[cfg_attr(not(unix), allow(clippy::unused_self))]
    async fn wait(&mut self) -> bool {
        #[cfg(unix)]
        {
            async fn recv(signal: &mut Option<tokio::signal::unix::Signal>) {
                match signal {
                    Some(signal) => {
                        signal.recv().await;
                    }
                    None => std::future::pending().await,
                }
            }
            if self.int.is_none() {
                // No SIGINT stream: fall back to the lazy Ctrl-C future.
                return tokio::select! {
                    _ = tokio::signal::ctrl_c() => true,
                    () = recv(&mut self.term) => false,
                    () = recv(&mut self.hup) => false,
                };
            }
            tokio::select! {
                () = recv(&mut self.int) => true,
                () = recv(&mut self.term) => false,
                () = recv(&mut self.hup) => false,
            }
        }
        #[cfg(not(unix))]
        {
            #[cfg(windows)]
            {
                async fn closed(close: &mut Option<tokio::signal::windows::CtrlClose>) {
                    match close {
                        Some(close) => {
                            close.recv().await;
                        }
                        None => std::future::pending().await,
                    }
                }
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => true,
                    () = closed(&mut self.close) => false,
                }
            }
            #[cfg(not(windows))]
            {
                let _ = tokio::signal::ctrl_c().await;
                true
            }
        }
    }
}

/// Waits for a signal; never resolves without handlers (the terminal UI owns the signals then).
async fn wait_shutdown(shutdown: Option<&mut Shutdown>) -> bool {
    match shutdown {
        Some(shutdown) => shutdown.wait().await,
        None => std::future::pending().await,
    }
}

/// Runs the script against the live server, prints and writes the reports.
async fn run_script(
    cli: &Cli,
    script: &Script,
    handle: &CsmsHandle,
    events: broadcast::Receiver<CsmsEvent>,
    out: &Output,
    options: &RunOptions,
    shutdown: Option<&mut Shutdown>,
) -> ExitCode {
    // `--timeout` is range-checked by clap; `checked_add` keeps a future change from panicking.
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(cli.timeout))
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));
    let mut interrupted = false;
    let report = tokio::select! {
        outcome = script::run_with(script, handle, events, deadline, options.clone()) => Some(outcome.report),
        sigint = wait_shutdown(shutdown) => {
            interrupted = sigint;
            None
        }
    };
    let Some(report) = report else {
        eprintln!("error: interrupted");
        // Like `kirby-ocpp run`: SIGTERM (a CI cancel) still leaves a JUnit file saying why;
        // Ctrl-C is a deliberate abort and leaves nothing.
        if !interrupted && let Some(path) = &cli.junit {
            let run = JunitRun {
                suite: JunitSuite {
                    station: None,
                    scenario: &script.name,
                    outcome: Err("interrupted"),
                },
                source: script.source.as_deref(),
                duration_ms: 0,
            };
            let xml = junit_xml_runs_for(script.protocol.ocpp_version(), &[run]);
            if let Err(error) = std::fs::write(path, xml) {
                eprintln!("error: cannot write the JUnit report: {error}");
            }
        }
        return ExitCode::from(if interrupted { EXIT_INTERRUPTED } else { 1 });
    };
    print_report(&report, out);
    let mut write_failed = false;
    if let Some(path) = &cli.report
        && let Err(error) = write_report(path, &report)
    {
        eprintln!("error: cannot write the report: {error}");
        write_failed = true;
    }
    if let Some(path) = &cli.junit {
        let suite = JunitSuite {
            station: None,
            scenario: &report.scenario,
            outcome: Ok(&report),
        };
        if let Err(error) = std::fs::write(path, junit_xml(&[suite])) {
            eprintln!("error: cannot write the JUnit report: {error}");
            write_failed = true;
        }
    }
    if write_failed || !report.passed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Sends the recorded CALLs to the live stations and reports the verdict.
async fn run_replay(
    cli: &Cli,
    replay: &replay::Replay,
    handle: &CsmsHandle,
    observer: &mut kirby_csms_core::Observer,
    out: &Output,
    shutdown: Option<&mut Shutdown>,
) -> ExitCode {
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_secs(cli.timeout))
        .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
    let call_timeout = Duration::from_secs(cli.call_timeout);
    let (calls, stations) = replay.size();
    let started = Instant::now();
    let result = tokio::select! {
        result = replay.run(handle, observer, call_timeout, deadline) => Some(result),
        sigint = wait_shutdown(shutdown) => {
            eprintln!("error: interrupted");
            return ExitCode::from(if sigint { EXIT_INTERRUPTED } else { 1 });
        }
    };
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match result {
        Some(Ok(sent)) => {
            out.event(
                &serde_json::json!({
                    "type": "replay", "status": "passed", "calls": calls,
                    "stations": stations, "sent": sent, "duration_ms": duration_ms,
                }),
                &format!("replay PASSED: {sent} CALLs to {stations} stations in {duration_ms} ms"),
            );
            ExitCode::SUCCESS
        }
        Some(Err((sent, reason))) => {
            out.event(
                &serde_json::json!({
                    "type": "replay", "status": "failed", "calls": calls,
                    "stations": stations, "sent": sent, "duration_ms": duration_ms,
                    "error": reason,
                }),
                &format!("replay FAILED after {sent} of {calls} CALLs: {reason}"),
            );
            ExitCode::FAILURE
        }
        None => ExitCode::FAILURE,
    }
}

/// Prints a script report like `kirby-ocpp run` does.
fn print_report(report: &ScenarioReport, out: &Output) {
    let mut value = serde_json::to_value(report).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert("type".to_owned(), "report".into());
    }
    // Texts from stations (CALLERROR descriptions) end up in step names and reasons: one line
    // each, so a station cannot forge `PASS` lines.
    let mut human = format!(
        "script {}",
        report
            .test_case
            .as_ref()
            .map_or_else(|| sanitize(&report.scenario), ToString::to_string)
    );
    for step in &report.steps {
        let (mark, detail) = match &step.status {
            StepStatus::Passed => ("PASS", String::new()),
            StepStatus::Failed(reason) => (
                "FAIL",
                format!(": {}{}", sanitize(reason), step.comparison()),
            ),
            StepStatus::Skipped => ("SKIP", String::new()),
        };
        let _ = write!(
            human,
            "\n  {mark} {:>2} {} ({} ms){detail}",
            step.index + 1,
            sanitize(&step.name),
            step.duration_ms
        );
    }
    let _ = write!(
        human,
        "\n{} in {} ms",
        if report.passed { "PASSED" } else { "FAILED" },
        report.duration_ms
    );
    out.event(&value, &human);
}

fn write_report(path: &Path, report: &ScenarioReport) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(report).map_err(std::io::Error::other)?;
    std::fs::write(path, text + "\n")
}
