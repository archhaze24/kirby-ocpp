//! `--script` with a directory or several paths: a suite of scripts run one after another in
//! this process, against the stations that are connected.
//!
//! Every script gets its own event subscription (CALLs that arrived before it started cannot
//! match its waits), its own `--timeout` and, when it ends, loses the response rules and faults
//! it added. The selection flags, the suite report, the JUnit file and the CI outputs are those
//! of `kirby-ocpp suite` (`kirby_ocpp_core::suite_report`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsEvent, CsmsHandle};
use kirby_ocpp_core::scenario::{JunitRun, JunitSuite, junit_xml_runs_for, now_rfc3339};
use kirby_ocpp_core::suite_report::{
    self, CiRow, Outcome, Row, Selection, SummaryLabels, names_with, summary_json, toml_files,
};
use tokio::sync::broadcast;

use crate::cli::Cli;
use crate::headless::Output;
use crate::script::{RunOptions, RunOutcome, Script};
use crate::{EXIT_INTERRUPTED, Shutdown, commands, print_report, wait_shutdown};

/// The wording of the Markdown summary.
const LABELS: SummaryLabels<'static> = SummaryLabels {
    heading: "kirby-csms suite",
    items: "scripts",
    column: "Script",
};

/// What `--script` runs.
pub enum Plan {
    /// One file without suite flags: the report of one script, as before suites existed.
    Single(Box<Script>),
    /// The selected scripts of a suite, in run order.
    Suite(Vec<Entry>),
}

impl Plan {
    pub fn needs_confirmation(&self) -> bool {
        match self {
            Self::Single(script) => script.needs_confirmation(),
            Self::Suite(entries) => entries
                .iter()
                .any(|entry| entry.script.needs_confirmation()),
        }
    }
}

/// One script of a suite.
pub struct Entry {
    pub script: Script,
    /// The row name: the script name, with the file appended when two scripts share a name.
    pub name: String,
}

/// Loads the `--script` paths and applies the `--var` values; a suite also applies the
/// selection. Every problem is found here, before the server binds.
pub fn load(cli: &Cli) -> Result<Option<Plan>, String> {
    if cli.script.is_empty() {
        return Ok(None);
    }
    if !cli.is_suite() {
        let Some(path) = cli.script.first() else {
            return Ok(None);
        };
        let mut script = Script::load(path)?;
        check_stdin(cli, &script)?;
        set_vars(&mut script, &cli.vars)?;
        return Ok(Some(Plan::Single(Box::new(script))));
    }
    if cli.json && cli.github_annotations {
        return Err(
            "--github-annotations prints workflow commands to stdout and cannot be combined with --json"
                .to_owned(),
        );
    }
    let scripts = load_files(&cli.script)?;
    let sources: Vec<PathBuf> = scripts
        .iter()
        .filter_map(|script| script.source.as_deref().map(PathBuf::from))
        .collect();
    check_outputs(cli, &sources)?;
    let loaded = scripts.len();
    let selection = Selection {
        filter: &cli.filter,
        skip: &cli.skip,
        tag: &cli.tag,
        skip_tag: &cli.skip_tag,
    };
    // Row names come from the full list, so a selection never renames a row.
    let names = unique_names(&scripts);
    let mut entries: Vec<Entry> = scripts
        .into_iter()
        .zip(names)
        .filter(|(script, _)| selection.selects(&script.name, &script.tags))
        .map(|(script, name)| Entry { script, name })
        .collect();
    if entries.is_empty() {
        return Err(format!(
            "the selection (--filter, --skip, --tag, --skip-tag) matches none of the {loaded} scripts"
        ));
    }
    for entry in &mut entries {
        for (name, _, _) in &cli.vars {
            if !entry.script.uses_variable(name) {
                crate::stderr_line(&format!(
                    "warning: script `{}` does not use the variable `{name}` (--var ignored)",
                    entry.name
                ));
            }
        }
        check_stdin(cli, &entry.script)?;
        set_vars(&mut entry.script, &cli.vars)?;
    }
    Ok(Some(Plan::Suite(entries)))
}

/// Command input and a person confirming an action cannot share the same pipe.
fn check_stdin(cli: &Cli, script: &Script) -> Result<(), String> {
    if cli.stdin && cli.on_manual_action.is_none() && script.needs_confirmation() {
        return Err(
            "manual confirmation needs stdin. Omit --stdin or use --on-manual-action".to_owned(),
        );
    }
    Ok(())
}

fn set_vars(
    script: &mut Script,
    vars: &[(String, serde_json::Value, String)],
) -> Result<(), String> {
    for (name, value, written) in vars {
        script
            .set_var(name, value.clone(), written)
            .map_err(|error| format!("--var {name}: {error}"))?;
    }
    Ok(())
}

/// Every script of the paths, in order: a directory adds its `*.toml` files sorted by name
/// (subdirectories such as `manual/` are not entered). A file named twice, or a file and its
/// directory, is loaded once.
fn load_files(paths: &[PathBuf]) -> Result<Vec<Script>, String> {
    let mut scripts = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for path in paths {
        let files = match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                let files = toml_files(path)?;
                if files.is_empty() {
                    return Err(format!("no `*.toml` script files in `{}`", path.display()));
                }
                files
            }
            Ok(meta) if !meta.is_file() => {
                return Err(format!(
                    "`{}` is not a regular file or a directory",
                    path.display()
                ));
            }
            // A missing file is reported by `Script::load`.
            _ => vec![path.clone()],
        };
        for file in files {
            let canonical = std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            if seen.insert(canonical) {
                scripts.push(Script::load(&file)?);
            }
        }
    }
    Ok(scripts)
}

/// Row names: the script name, with the file appended when two scripts share a name.
fn unique_names(scripts: &[Script]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for script in scripts {
        *counts.entry(script.name.as_str()).or_default() += 1;
    }
    scripts
        .iter()
        .map(|script| {
            if counts.get(script.name.as_str()).copied().unwrap_or(0) > 1 {
                format!(
                    "{} ({})",
                    script.name,
                    script.source.as_deref().unwrap_or_default()
                )
            } else {
                script.name.clone()
            }
        })
        .collect()
}

/// `--report`, `--junit` and `--summary-md` must be files that the suite neither reads nor
/// writes twice.
fn check_outputs(cli: &Cli, sources: &[PathBuf]) -> Result<(), String> {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let outputs = [
        ("--report", cli.report.as_deref()),
        ("--junit", cli.junit.as_deref()),
        ("--summary-md", cli.summary_md.as_deref()),
    ];
    for (at, (flag, path)) in outputs.iter().enumerate() {
        let Some(path) = path else { continue };
        if path.is_dir() {
            return Err(format!("{flag} {}: is a directory", path.display()));
        }
        let Some(mine) = real(path) else { continue };
        if sources
            .iter()
            .any(|source| real(source).is_some_and(|other| other == mine))
        {
            return Err(format!(
                "{flag} {}: is a script of this suite; it would be overwritten",
                path.display()
            ));
        }
        let clash = outputs
            .iter()
            .skip(at + 1)
            .find(|(_, other)| other.and_then(real).is_some_and(|other| other == mine));
        if let Some((other, _)) = clash {
            return Err(format!(
                "{flag} and {other} name the same file {}",
                path.display()
            ));
        }
    }
    // Two outputs that do not exist yet but are spelled alike.
    for (at, (flag, path)) in outputs.iter().enumerate() {
        let Some(path) = path else { continue };
        if let Some((other, _)) = outputs
            .iter()
            .skip(at + 1)
            .find(|(_, other)| *other == Some(*path))
        {
            return Err(format!(
                "{flag} and {other} name the same file {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Removes what a finished script left on the server: its response rules (in the scope it set
/// them) and its faults that have not fired out.
fn remove_leftovers(handle: &CsmsHandle, outcome: &RunOutcome) {
    for rule in outcome.added_rules() {
        commands::clear_rule(handle, &rule.scope, &rule.action);
    }
    for id in outcome.added_faults() {
        handle.remove_fault(id);
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The suite's OCPP version, the `ocpp_version` of the suite report: that of the first script.
/// Every row carries the version of its own script.
fn suite_version(entries: &[Entry]) -> &'static str {
    entries
        .first()
        .map_or("1.6", |entry| entry.script.protocol.ocpp_version())
}

/// Runs the scripts one after another, prints each report and the summary, and writes the
/// suite report, the JUnit file and the Markdown summary. `first` is the event subscription
/// made before the server accepted a station: the first script uses it, so it sees the CALLs of
/// stations that connected at startup.
pub async fn run(
    cli: &Cli,
    entries: &[Entry],
    handle: &CsmsHandle,
    first: broadcast::Receiver<CsmsEvent>,
    out: &Arc<Output>,
    options: &RunOptions,
    mut shutdown: Option<&mut Shutdown>,
) -> ExitCode {
    let started = Instant::now();
    let started_at = now_rfc3339();
    let mut first = Some(first);
    let mut rows: Vec<Row> = Vec::with_capacity(entries.len());
    let mut stopped = false;
    let mut interrupted = false;
    let mut failed = false;
    for entry in entries {
        let source = entry.script.source.clone();
        if stopped || (cli.fail_fast && failed) {
            rows.push(Row::skipped(&entry.name, source));
            continue;
        }
        let events = first.take().unwrap_or_else(|| handle.subscribe());
        let begun = Instant::now();
        let row_started = now_rfc3339();
        // `--timeout` is range-checked by clap; `checked_add` keeps a change from panicking.
        let deadline = begun
            .checked_add(Duration::from_secs(cli.timeout))
            .unwrap_or_else(|| begun + Duration::from_secs(86_400));
        let finished = tokio::select! {
            outcome = crate::script::run_with(&entry.script, handle, events, deadline, options.clone()) => Some(outcome),
            sigint = wait_shutdown(shutdown.as_deref_mut()) => {
                stopped = true;
                interrupted = sigint;
                None
            }
        };
        let outcome = if let Some(outcome) = finished {
            remove_leftovers(handle, &outcome);
            print_report(&outcome.report, out);
            Outcome::Done(outcome.report)
        } else {
            crate::stderr_line("error: interrupted");
            Outcome::Error("interrupted".to_owned())
        };
        let row = Row {
            name: entry.name.clone(),
            source,
            outcome,
            started_at: Some(row_started),
            duration_ms: millis(begun.elapsed()),
            earlier: Vec::new(),
        };
        failed |= row.failed();
        rows.push(row);
    }
    let total_ms = millis(started.elapsed());
    let version = suite_version(entries);
    let summary = summary_json(&rows, version, total_ms, &started_at, 0);
    let ci_rows: Vec<CiRow> = rows.iter().map(Row::ci).collect();
    // Files first, also after a signal (for what finished): a closed stdout must not cost the
    // machine-readable reports.
    let mut write_failed = false;
    if let Some(path) = &cli.report {
        let text = serde_json::to_string_pretty(&summary).unwrap_or_default() + "\n";
        if let Err(error) = std::fs::write(path, text) {
            crate::stderr_line(&format!("error: cannot write the report: {error}"));
            write_failed = true;
        }
    }
    if let Some(path) = &cli.junit
        && let Err(error) = std::fs::write(path, junit(entries, &rows, version))
    {
        crate::stderr_line(&format!("error: cannot write the JUnit report: {error}"));
        write_failed = true;
    }
    let markdown = suite_report::summary_markdown(&LABELS, &ci_rows, total_ms);
    write_failed |= write_summary_md(cli.summary_md.as_deref(), &markdown);
    if cli.github_annotations {
        for line in suite_report::annotations(&ci_rows) {
            out.event(
                &serde_json::json!({"type": "annotation", "text": line}),
                &line,
            );
        }
    }
    out.event(&summary, &summary_line(&rows));
    if write_failed {
        ExitCode::FAILURE
    } else if interrupted {
        ExitCode::from(EXIT_INTERRUPTED)
    } else if summary["passed"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The JUnit document: one test suite per script that ran, classname
/// `ocpp<version>.<script name>`, one test case per step.
fn junit(entries: &[Entry], rows: &[Row], version: &str) -> String {
    // A row without a report (the script that a signal cut short; at most one) is named
    // with the version of its own script.
    let version = rows
        .iter()
        .zip(entries)
        .find(|(row, _)| matches!(row.outcome, Outcome::Error(_)))
        .map_or(version, |(_, entry)| entry.script.protocol.ocpp_version());
    let runs: Vec<JunitRun<'_>> = rows
        .iter()
        .filter_map(|row| {
            let outcome = match &row.outcome {
                Outcome::Done(report) => Ok(report),
                Outcome::Error(error) => Err(error.as_str()),
                Outcome::Skipped => return None,
            };
            Some(JunitRun {
                suite: JunitSuite {
                    station: None,
                    scenario: &row.name,
                    outcome,
                },
                source: row.source.as_deref(),
                duration_ms: row.duration_ms,
            })
        })
        .collect();
    junit_xml_runs_for(version, &runs)
}

/// Writes the Markdown summary to `--summary-md` and appends it to `$GITHUB_STEP_SUMMARY`.
/// Returns whether the explicitly requested file could not be written.
fn write_summary_md(path: Option<&Path>, markdown: &str) -> bool {
    use std::io::Write as _;
    let mut failed = false;
    if let Some(path) = path
        && let Err(error) = std::fs::write(path, markdown)
    {
        crate::stderr_line(&format!("error: cannot write the summary: {error}"));
        failed = true;
    }
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|path| !path.is_empty()) {
        let appended = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .and_then(|mut file| file.write_all(format!("{markdown}\n").as_bytes()));
        if let Err(error) = appended {
            crate::stderr_line(&format!(
                "warning: cannot append to $GITHUB_STEP_SUMMARY: {error}"
            ));
        }
    }
    failed
}

/// `suite: 2/3 scripts passed, FAILED: a, SKIPPED: c`.
fn summary_line(rows: &[Row]) -> String {
    let passed = rows.iter().filter(|r| r.status() == "passed").count();
    let mut line = format!("suite: {passed}/{} scripts passed", rows.len());
    let failed = names_with(rows, Row::failed);
    if !failed.is_empty() {
        let _ = write!(line, ", FAILED: {}", failed.join(", "));
    }
    let skipped = names_with(rows, |r| matches!(r.outcome, Outcome::Skipped));
    if !skipped.is_empty() {
        let _ = write!(line, ", SKIPPED: {}", skipped.join(", "));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirby_ocpp_core::scenario::ScenarioReport;

    fn script(name: &str, version: &str, source: &str) -> Script {
        let mut script = Script::from_toml(&format!(
            "name = \"{name}\"\nocpp_version = \"{version}\"\n[[steps]]\naction = \"sleep\"\nms = 1\n"
        ))
        .unwrap();
        script.source = Some(source.to_owned());
        script
    }

    #[test]
    fn equal_names_get_their_file_appended() {
        let scripts = [
            script("a", "1.6", "x/a.toml"),
            script("a", "1.6", "y/a.toml"),
            script("b", "1.6", "b.toml"),
        ];
        assert_eq!(
            unique_names(&scripts),
            ["a (x/a.toml)", "a (y/a.toml)", "b"]
        );
    }

    #[test]
    fn the_suite_version_is_the_first_scripts() {
        let entries = |versions: &[&str]| -> Vec<Entry> {
            versions
                .iter()
                .map(|version| Entry {
                    script: script("s", version, "s.toml"),
                    name: "s".to_owned(),
                })
                .collect()
        };
        assert_eq!(suite_version(&entries(&["2.0.1", "2.0.1"])), "2.0.1");
        assert_eq!(suite_version(&entries(&["2.1", "1.6"])), "2.1");
    }

    #[test]
    fn the_summary_line_names_failed_and_skipped_scripts() {
        let done = |name: &str, passed: bool| Row {
            name: name.to_owned(),
            source: None,
            outcome: Outcome::Done(ScenarioReport::new(
                name.to_owned(),
                passed,
                false,
                Vec::new(),
                1,
            )),
            started_at: None,
            duration_ms: 1,
            earlier: Vec::new(),
        };
        let rows = [done("a", true), done("b", false), Row::skipped("c", None)];
        assert_eq!(
            summary_line(&rows),
            "suite: 1/3 scripts passed, FAILED: b, SKIPPED: c"
        );
        assert_eq!(summary_line(&rows[..1]), "suite: 1/1 scripts passed");
    }

    #[test]
    fn junit_suites_carry_each_scripts_version() {
        let entries = [
            Entry {
                script: script("TC_G_18_CS", "2.0.1", "g.toml"),
                name: "TC_G_18_CS".to_owned(),
            },
            Entry {
                script: script("legacy", "1.6", "l.toml"),
                name: "legacy".to_owned(),
            },
        ];
        let report = |name: &str, version: &str| {
            let mut report = ScenarioReport::new(name.to_owned(), true, false, Vec::new(), 1);
            version.clone_into(&mut report.ocpp_version);
            Outcome::Done(report)
        };
        let rows = [
            Row {
                name: "TC_G_18_CS".to_owned(),
                source: Some("g.toml".to_owned()),
                outcome: report("TC_G_18_CS", "2.0.1"),
                started_at: None,
                duration_ms: 1,
                earlier: Vec::new(),
            },
            Row {
                name: "legacy".to_owned(),
                source: Some("l.toml".to_owned()),
                outcome: Outcome::Error("interrupted".to_owned()),
                started_at: None,
                duration_ms: 1,
                earlier: Vec::new(),
            },
        ];
        let xml = junit(&entries, &rows, "2.0.1");
        // The report names its own version; the interrupted row that of its script.
        let suites: Vec<&str> = xml.split("<testsuite ").skip(1).collect();
        assert_eq!(suites.len(), 2, "{xml}");
        assert!(
            suites[0].contains("<property name=\"ocpp_version\" value=\"2.0.1\"/>"),
            "{xml}"
        );
        assert!(
            suites[1].contains("classname=\"ocpp1.6.legacy\" name=\"setup\""),
            "{xml}"
        );
    }
}
