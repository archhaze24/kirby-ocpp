//! Fleet mode (`--count N`): N stations in one process, with the terminal UI or headless.
//!
//! Output of a fleet is tagged with the station id: `[id] ` in front of every human
//! line, a `"station"` field in every JSON line (stdout and `--log-file` alike).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::{Either, join_all};
use kirby_ocpp_core::error::StationError;
use kirby_ocpp_core::fleet::{Fleet, FleetError, FleetEvents, FleetSpec};
use kirby_ocpp_core::fleet2::Fleet2;
use kirby_ocpp_core::ids::ConnectorId;
use kirby_ocpp_core::link_view::StationLike;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{
    CancelToken, JunitRun, JunitSuite, SCHEMA_VERSION, Scenario, ScenarioReport, ScenarioTarget,
    TOOL_VERSION, Vars, now_rfc3339,
};
use kirby_ocpp_core::stats::FleetLoad;
use kirby_ocpp_core::{Clock, Station2Handle, StationConfig, StationHandle, SystemClock};
use kirby_ocpp_tui::TuiError;
use kirby_ocpp_tui::text::sanitize;
use serde_json::{Value, json};

use crate::cli::RunArgs;
use crate::headless::{self, LinkWatch, Sink, stdout_line};
use crate::{
    EXIT_INTERRUPTED, EXIT_USAGE, check_output_paths, connect_and_run, load_scenario,
    override_vars, print_report, same_file, usage_error, write_junit, write_report,
};

enum AnyFleet {
    V16(Fleet),
    V2(Fleet2),
}

type Stations<'a, H> = &'a [(String, H)];

impl AnyFleet {
    fn spawn(config: &StationConfig, spec: &FleetSpec) -> Result<Self, FleetError> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        if config.protocol == Protocol::V16 {
            Fleet::spawn(config, spec, &clock).map(Self::V16)
        } else {
            Fleet2::spawn(config, spec, &clock).map(Self::V2)
        }
    }

    fn stations(&self) -> Either<Stations<'_, StationHandle>, Stations<'_, Station2Handle>> {
        match self {
            Self::V16(fleet) => Either::Left(fleet.stations()),
            Self::V2(fleet) => Either::Right(fleet.stations()),
        }
    }

    fn subscribe(&self) -> FleetEvents {
        match self {
            Self::V16(fleet) => fleet.subscribe(),
            Self::V2(fleet) => fleet.subscribe(),
        }
    }

    fn stagger(&self) -> Duration {
        match self {
            Self::V16(fleet) => fleet.stagger(),
            Self::V2(fleet) => fleet.stagger(),
        }
    }

    async fn connect_all(&self) -> Vec<(String, StationError)> {
        match self {
            Self::V16(fleet) => fleet.connect_all().await,
            Self::V2(fleet) => fleet.connect_all().await,
        }
    }

    async fn shutdown(&mut self) {
        match self {
            Self::V16(fleet) => fleet.shutdown().await,
            Self::V2(fleet) => fleet.shutdown().await,
        }
    }
}

/// Subscribes before connecting. The returned future resolves when every station gives up.
fn watch_stations<H: StationLike>(
    stations: Stations<'_, H>,
) -> impl Future<Output = Vec<(String, String)>> + use<H> {
    let watches: Vec<_> = stations
        .iter()
        .map(|(id, handle)| (id.clone(), LinkWatch::new(handle)))
        .collect();
    async move {
        join_all(
            watches
                .into_iter()
                .map(|(id, mut watch)| async move { (id, watch.dead().await) }),
        )
        .await
    }
}

/// The terminal UI of the fleet: the 1.6 UI or the 2.x one, by the protocol of the stations.
fn run_ui(fleet: &AnyFleet) -> Pin<Box<dyn Future<Output = Result<(), TuiError>>>> {
    let options = headless::tui_options();
    match fleet.stations() {
        Either::Left(stations) => {
            let handles: Vec<_> = stations.iter().map(|(_, h)| h.clone()).collect();
            Box::pin(async move { kirby_ocpp_tui::run_fleet(&handles, options).await })
        }
        Either::Right(stations) => {
            let handles: Vec<_> = stations.iter().map(|(_, h)| h.clone()).collect();
            Box::pin(async move { kirby_ocpp_tui::v2::run_fleet2(&handles, options).await })
        }
    }
}

/// Connects every station and shows them in the terminal UI, or logs tagged events until
/// interrupted.
pub async fn interactive(
    config: StationConfig,
    spec: FleetSpec,
    tui: bool,
    json: bool,
    log_file: Option<&Path>,
    api: Option<crate::api::Plan>,
) -> ExitCode {
    let mut fleet = match AnyFleet::spawn(&config, &spec) {
        Ok(fleet) => fleet,
        Err(error) => return usage_error(&error.to_string()),
    };
    let api = api.map(|plan| match fleet.stations() {
        Either::Left(stations) => {
            plan.spawn(stations.iter().map(|(_, handle)| handle.clone()), json)
        }
        Either::Right(stations) => {
            plan.spawn(stations.iter().map(|(_, handle)| handle.clone()), json)
        }
    });
    let code = interactive_fleet(&mut fleet, tui, json, log_file).await;
    if let Some(api) = api {
        api.finish().await;
    }
    code
}

#[allow(clippy::too_many_lines)]
async fn interactive_fleet(
    fleet: &mut AnyFleet,
    tui: bool,
    json: bool,
    log_file: Option<&Path>,
) -> ExitCode {
    // One watcher per station, subscribed before anything connects (also before the terminal UI
    // does). When every station has given up reconnecting the headless run ends with code 1
    // instead of idling.
    let dead = match fleet.stations() {
        Either::Left(stations) => Either::Left(watch_stations(stations)),
        Either::Right(stations) => Either::Right(watch_stations(stations)),
    };
    let mut sink = None;
    if tui {
        if log_file.is_some() {
            match Sink::spawn_fleet(fleet.subscribe(), json, log_file, false) {
                Ok(started) => sink = Some(started),
                Err(error) => {
                    fleet.shutdown().await;
                    eprintln!("error: cannot open the log file: {error}");
                    return ExitCode::from(EXIT_USAGE);
                }
            }
        }
        let mut ui = run_ui(fleet);
        // Like the single station: connect at startup (staggered), while the UI is up.
        // Connect failures are printed after the UI ends (stderr would garble the screen).
        let mut connect_failures = Vec::new();
        let result = {
            let mut connecting = std::pin::pin!(fleet.connect_all());
            // Biased: the UI future runs first, up to the point where it has subscribed to
            // every station, before `connect_all` is polled for the first time; otherwise
            // the first station's boot events could be sent before anyone listens.
            tokio::select! {
                biased;
                result = &mut ui => Some(result),
                failed = &mut connecting => {
                    connect_failures = failed;
                    None
                }
            }
        };
        let result = match result {
            Some(result) => result,
            None => ui.await,
        };
        for (id, error) in connect_failures {
            eprintln!("error: [{id}] {}", sanitize(&error.to_string()));
        }
        match result {
            Ok(()) => {
                fleet.shutdown().await;
                if let Some(sink) = sink {
                    sink.finish().await;
                }
                return ExitCode::SUCCESS;
            }
            Err(error @ TuiError::Terminal(_)) => {
                eprintln!("note: {error}; running headless (pass --no-tui to hide this)");
                if let Some(sink) = &sink {
                    sink.enable_stdout();
                }
            }
            Err(error) => {
                fleet.shutdown().await;
                if let Some(sink) = sink {
                    sink.finish().await;
                }
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let sink = match sink {
        Some(sink) => sink,
        None => match Sink::spawn_fleet(fleet.subscribe(), json, log_file, true) {
            Ok(sink) => sink,
            Err(error) => {
                fleet.shutdown().await;
                eprintln!("error: cannot open the log file: {error}");
                return ExitCode::from(EXIT_USAGE);
            }
        },
    };
    let mut dead = std::pin::pin!(dead);
    let mut shutdown = crate::Shutdown::new();
    let interrupted = tokio::select! {
        failed = fleet.connect_all() => {
            for (id, error) in failed {
                eprintln!("error: [{id}] {}", sanitize(&error.to_string()));
            }
            false
        }
        _ = shutdown.recv() => true,
    };
    let gave_up = if interrupted {
        None
    } else {
        tokio::select! {
            _ = shutdown.recv() => None,
            gave_up = &mut dead => Some(gave_up),
        }
    };
    fleet.shutdown().await;
    sink.finish().await;
    if let Some(gave_up) = gave_up {
        for (id, reason) in gave_up {
            eprintln!("error: [{id}] {}", sanitize(&reason));
        }
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Runs one scenario on every station at once; exit 0 only if all of them pass.
#[allow(clippy::too_many_lines)]
pub async fn run(
    config: StationConfig,
    spec: FleetSpec,
    args: &RunArgs,
    connector: ConnectorId,
    json: bool,
    log_file: Option<&Path>,
) -> ExitCode {
    let scenario = match load_scenario(
        &args.scenario,
        config.protocol,
        connector,
        args.id_tag.as_deref(),
        &args.vars,
    ) {
        Ok(scenario) => scenario,
        Err(error) => return usage_error(&error),
    };
    // The per-station reports are `<stem>.<id>.<ext>` next to `--report`: that directory is
    // the one checked.
    if let Err(error) = check_output_paths(
        args.report.as_deref(),
        args.junit.as_deref(),
        scenario.source.as_deref().as_slice(),
    ) {
        return usage_error(&error);
    }
    if let Some(report) = args.report.as_deref() {
        let tls = [
            &config.tls.ca_file,
            &config.tls.cert_file,
            &config.tls.key_file,
        ];
        let sources: Vec<&str> = scenario
            .source
            .as_deref()
            .into_iter()
            .chain(tls.into_iter().filter_map(|file| file.as_deref()?.to_str()))
            .collect();
        if let Err(error) = check_station_reports(report, args.junit.as_deref(), &spec, &sources) {
            return usage_error(&error);
        }
    }
    let mut fleet = match AnyFleet::spawn(&config, &spec) {
        Ok(fleet) => fleet,
        Err(error) => return usage_error(&error.to_string()),
    };
    let stdout = headless::events_on_stdout(json);
    let sink = match Sink::spawn_fleet(fleet.subscribe(), json, log_file, stdout) {
        Ok(sink) => sink,
        Err(error) => {
            fleet.shutdown().await;
            eprintln!("error: cannot open the log file: {error}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    let cancel = CancelToken::new();
    let limit = Duration::from_secs(args.timeout);
    let timer = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            cancel.cancel();
        })
    };

    let started_at = now_rfc3339();
    let started = Instant::now();
    let stagger = fleet.stagger();
    let overrides = override_vars(&args.vars);
    let first_index = u64::from(spec.first_index);
    let runs = match fleet.stations() {
        Either::Left(stations) => Either::Left(run_stations(
            stations,
            &scenario,
            &cancel,
            &overrides,
            stagger,
            first_index,
        )),
        Either::Right(stations) => Either::Right(run_stations(
            stations,
            &scenario,
            &cancel,
            &overrides,
            stagger,
            first_index,
        )),
    };
    let mut interrupted = false;
    let mut shutdown = crate::Shutdown::new();
    let outcomes = tokio::select! {
        outcomes = runs => Some(outcomes),
        sigint = shutdown.recv() => {
            interrupted = sigint;
            cancel.cancel();
            None
        }
    };
    timer.abort();
    let (ids, loads): (Vec<_>, Vec<_>) = match fleet.stations() {
        Either::Left(stations) => stations
            .iter()
            .map(|(id, h)| (id.clone(), h.load_stats()))
            .unzip(),
        Either::Right(stations) => stations
            .iter()
            .map(|(id, h)| (id.clone(), h.load_stats()))
            .unzip(),
    };
    fleet.shutdown().await;
    sink.finish().await;

    let Some(outcomes) = outcomes else {
        eprintln!("error: interrupted");
        return if interrupted {
            ExitCode::from(EXIT_INTERRUPTED)
        } else {
            ExitCode::FAILURE
        };
    };

    let total_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let identity = json!({
        "scenario": scenario.name,
        "source": scenario.source,
    });
    let mut write_failed = false;
    let mut failed: Vec<&str> = Vec::new();
    let mut stations = Vec::with_capacity(ids.len());
    for ((id, outcome), load) in ids.iter().zip(&outcomes).zip(&loads) {
        match outcome {
            Ok(report) => {
                if let Some(path) = &args.report
                    && let Err(error) = write_report(&station_report_path(path, id), report)
                {
                    eprintln!("error: [{id}] cannot write the report: {error}");
                    write_failed = true;
                }
                if !report.passed {
                    failed.push(id);
                }
                let mut entry = json!({
                    "station": id,
                    "schema": SCHEMA_VERSION,
                    "ocpp_version": report.ocpp_version,
                    "tool_version": TOOL_VERSION,
                    "scenario": identity["scenario"],
                    "source": identity["source"],
                    "started_at": report.started_at,
                    "duration_ms": report.duration_ms,
                    "status": report.status.as_str(),
                    "passed": report.passed,
                    "load": load,
                });
                if let Some(case) = &report.test_case {
                    entry["test_case"] = json!(case);
                }
                stations.push(entry);
            }
            Err(error) => {
                // The text may come from the peer (handshake and close reasons).
                let error = sanitize(error);
                eprintln!("error: [{id}] {error}");
                failed.push(id);
                stations.push(json!({
                    "station": id,
                    "schema": SCHEMA_VERSION,
                    "ocpp_version": config.protocol.ocpp_version(),
                    "tool_version": TOOL_VERSION,
                    "scenario": identity["scenario"],
                    "source": identity["source"],
                    "started_at": started_at,
                    "duration_ms": total_ms,
                    "status": "error",
                    "passed": false,
                    "error": error,
                    "load": load,
                }));
            }
        }
    }
    write_failed |= args.junit.as_ref().is_some_and(|path| {
        !write_fleet_junit(
            path,
            config.protocol.ocpp_version(),
            &scenario.name,
            scenario.source.as_deref(),
            total_ms,
            &ids,
            &outcomes,
        )
    });
    // Files first: a closed stdout must not cost the machine-readable reports.
    for (id, outcome) in ids.iter().zip(&outcomes) {
        if let Ok(report) = outcome {
            print_report(report, json, Some(id));
        }
    }
    let head = FleetHead {
        ocpp_version: config.protocol.ocpp_version(),
        scenario: &scenario.name,
        source: scenario.source.as_deref(),
        started_at: &started_at,
        duration_ms: total_ms,
    };
    let load = FleetLoad::from_snapshots(&loads);
    print_aggregate(&failed, &stations, &head, &load, json);

    if write_failed || !failed.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

async fn run_stations<H: StationLike + ScenarioTarget>(
    stations: Stations<'_, H>,
    scenario: &Scenario,
    cancel: &CancelToken,
    overrides: &Vars,
    stagger: Duration,
    first_index: u64,
) -> Vec<Result<ScenarioReport, String>> {
    join_all(
        stations
            .iter()
            .enumerate()
            .map(|(index, (_, handle))| async move {
                let delay = stagger.saturating_mul(u32::try_from(index).unwrap_or(u32::MAX));
                wait_or_cancel(delay, cancel).await;
                let index = first_index.saturating_add(index as u64);
                connect_and_run(handle, scenario, cancel, overrides, index, None).await
            }),
    )
    .await
}

/// Sleeps for `delay`, or until the run is cancelled.
async fn wait_or_cancel(delay: Duration, cancel: &CancelToken) {
    if !delay.is_zero() {
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = cancel.cancelled() => {}
        }
    }
}

/// Writes one JUnit file with a suite per station; `false` if it could not be written.
fn write_fleet_junit(
    path: &Path,
    ocpp_version: &str,
    scenario: &str,
    source: Option<&str>,
    duration_ms: u64,
    ids: &[String],
    outcomes: &[Result<ScenarioReport, String>],
) -> bool {
    let suites: Vec<JunitRun<'_>> = ids
        .iter()
        .zip(outcomes)
        .map(|(id, outcome)| JunitRun {
            suite: JunitSuite {
                station: Some(id),
                scenario,
                outcome: outcome.as_ref().map_err(String::as_str),
            },
            source,
            duration_ms,
        })
        .collect();
    match write_junit(path, ocpp_version, &suites) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("error: cannot write the JUnit report: {error}");
            false
        }
    }
}

/// Run-level fields of the fleet report.
struct FleetHead<'a> {
    ocpp_version: &'a str,
    scenario: &'a str,
    source: Option<&'a str>,
    started_at: &'a str,
    duration_ms: u64,
}

fn names_with_status<'a>(stations: &'a [Value], status: &str) -> Vec<&'a str> {
    stations
        .iter()
        .filter(|s| s["status"] == status)
        .filter_map(|s| s["station"].as_str())
        .collect()
}

fn print_aggregate(
    failed: &[&str],
    stations: &[Value],
    head: &FleetHead<'_>,
    load: &FleetLoad,
    json: bool,
) {
    let total = load.stations;
    let passed = total - failed.len();
    if json {
        let count = |status: &str| stations.iter().filter(|s| s["status"] == status).count();
        let value = json!({
            "type": "fleet_report",
            "schema": SCHEMA_VERSION,
            "ocpp_version": head.ocpp_version,
            "tool_version": TOOL_VERSION,
            "scenario": head.scenario,
            "source": head.source,
            "started_at": head.started_at,
            "duration_ms": head.duration_ms,
            "status": if failed.is_empty() { "passed" } else { "failed" },
            "counts": {
                "passed": count("passed"),
                "failed": count("failed"),
                "error": count("error"),
                "skipped": count("skipped"),
            },
            "passed": failed.is_empty(),
            "total": total,
            "passed_count": passed,
            "failed": failed,
            "failed_names": names_with_status(stations, "failed"),
            "error_names": names_with_status(stations, "error"),
            "stations": stations,
            "load": load,
        });
        stdout_line(&value.to_string(), true);
    } else if failed.is_empty() {
        stdout_line(&format!("fleet: {passed}/{total} stations PASSED"), false);
    } else {
        stdout_line(
            &format!(
                "fleet: {passed}/{total} stations passed, FAILED: {}",
                failed.join(", ")
            ),
            false,
        );
    }
    // `-q` keeps the verdict alone; `--json` carries the load in the report.
    if !json && crate::headless::level() != crate::headless::Level::Quiet {
        stdout_line(&load_line(load), false);
    }
}

fn load_line(load: &FleetLoad) -> String {
    use std::fmt::Write as _;

    let plural = |count| if count == 1 { "" } else { "s" };
    let mut line = format!("load: {}/{} booted", load.accepted, load.stations);
    if let Some(ms) = load.ramp_up_ms.accepted_max {
        let seconds = Duration::from_millis(ms).as_secs_f64();
        let _ = write!(line, " in {seconds:.1} s");
    }
    let calls = &load.calls.overall.counts;
    let _ = write!(line, ", {} CALL{}", calls.sent, plural(calls.sent));
    let rtt = &load.calls.overall.rtt_ms;
    if let (Some(p50), Some(p95), Some(max)) = (rtt.p50, rtt.p95, rtt.max) {
        let _ = write!(
            line,
            ", round trip p50 {p50:.1} ms, p95 {p95:.1} ms, max {max:.1} ms"
        );
    }
    let _ = write!(
        line,
        ", {} CALLERROR{}, {} timeout{}, {} disconnect{}, {} reconnect{}",
        calls.errors,
        plural(calls.errors),
        calls.timeouts,
        plural(calls.timeouts),
        load.disconnects,
        plural(load.disconnects),
        load.reconnects,
        plural(load.reconnects),
    );
    line
}

/// Refuses a run whose per-station report file (see [`station_report_path`]) is an input
/// file of the run, the JUnit file, or the report of another station.
fn check_station_reports(
    report: &Path,
    junit: Option<&Path>,
    spec: &FleetSpec,
    sources: &[&str],
) -> Result<(), String> {
    let Ok(ids) = spec.ids() else {
        // The fleet spawn reports a bad spec.
        return Ok(());
    };
    // The derived files share one directory, so file names tell them apart (compared without
    // case, for case-insensitive file systems).
    let mut seen: HashMap<String, &str> = HashMap::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        let derived = station_report_path(report, id);
        if index == 0 {
            // Checks the directory once, then each file against the inputs.
            check_output_paths(Some(&derived), junit, sources)?;
        } else if let Some(input) = sources
            .iter()
            .map(Path::new)
            .chain(junit)
            .find(|input| same_file(input, &derived))
        {
            return Err(format!(
                "--report {}: the report of station {id} ({}) would overwrite {}",
                report.display(),
                derived.display(),
                input.display()
            ));
        }
        let name = derived
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if let Some(other) = seen.insert(name, id) {
            return Err(format!(
                "--report {}: the reports of stations {other} and {id} name the same file ({})",
                report.display(),
                derived.display()
            ));
        }
    }
    Ok(())
}

/// `--report out.json` for station `CP-1` becomes `out.CP-1.json` (id sanitised for file names).
fn station_report_path(path: &Path, station: &str) -> PathBuf {
    let safe: String = station
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(ext) => format!("{stem}.{safe}.{}", ext.to_string_lossy()),
        None => format!("{stem}.{safe}"),
    };
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_path_gets_the_station_id() {
        assert_eq!(
            station_report_path(Path::new("out/report.json"), "CP-001"),
            Path::new("out/report.CP-001.json")
        );
        assert_eq!(
            station_report_path(Path::new("report"), "a/b c"),
            Path::new("report.a_b_c")
        );
    }
}
