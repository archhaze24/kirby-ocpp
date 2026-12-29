//! Pure building blocks of a suite run (several scenarios or scripts, one report): the
//! `*.toml` files of a directory, the selection options (`--filter`, `--skip`, `--tag`,
//! `--skip-tag`), the per-row outcome with its retries, the `suite_report` JSON, and the CI
//! outputs (GitHub workflow commands and the Markdown summary).
//!
//! Nothing here starts a station or prints: the binaries run the suite and decide where the
//! texts go. File access is limited to listing a directory and reading a scenario file to find
//! the line of a failed step.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::scenario::{SCHEMA_VERSION, ScenarioReport, StepStatus, TOOL_VERSION};
use crate::text::escape_unsafe;

mod source;

/// The `*.toml` files directly inside `dir`, sorted by file name.
pub fn toml_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    toml_files_noting(dir).map(|(files, _)| files)
}

/// The `*.toml` files of a directory, plus the `*.toml` entries that are not regular files
/// (dangling symlinks, directories) and were skipped.
pub fn toml_files_noting(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let read =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read `{}`: {e}", dir.display()))?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for item in read {
        let path = item
            .map_err(|e| format!("cannot read `{}`: {e}", dir.display()))?
            .path();
        let is_toml = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
        if is_toml && path.is_file() {
            files.push(path);
        } else if is_toml {
            skipped.push(path);
        }
    }
    files.sort();
    skipped.sort();
    Ok((files, skipped))
}

/// Whether `text` matches `pattern`, where `*` stands for any run of characters (also none)
/// and `?` for exactly one. Every other character matches itself, case-sensitively.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    // Position of the last `*` and the text position it currently covers up to.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == '?' || Some(&c) == text.get(t) => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    pattern
        .get(p..)
        .is_some_and(|rest| rest.iter().all(|&c| c == '*'))
}

/// The selection options of a suite.
#[derive(Debug, Clone, Copy, Default)]
pub struct Selection<'a> {
    pub filter: &'a [String],
    pub skip: &'a [String],
    pub tag: &'a [String],
    pub skip_tag: &'a [String],
}

impl Selection<'_> {
    /// Whether any option is set.
    pub fn is_active(&self) -> bool {
        !(self.filter.is_empty()
            && self.skip.is_empty()
            && self.tag.is_empty()
            && self.skip_tag.is_empty())
    }

    /// Applies the options in order: `--filter` (any glob matches; no glob selects all), then
    /// `--skip` (any glob drops), then `--tag` (every tag is needed), then `--skip-tag`
    /// (any tag drops).
    pub fn selects(&self, name: &str, tags: &[String]) -> bool {
        (self.filter.is_empty() || self.filter.iter().any(|glob| glob_match(glob, name)))
            && !self.skip.iter().any(|glob| glob_match(glob, name))
            && self.tag.iter().all(|wanted| tags.contains(wanted))
            && !self.skip_tag.iter().any(|unwanted| tags.contains(unwanted))
    }
}

/// How one attempt of a scenario ended.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// The scenario ran to a report (which may be a failure or a timeout).
    Done(ScenarioReport),
    /// The station never connected or booted, or the run was cut short.
    Error(String),
    /// Not started (`--fail-fast` or a signal).
    Skipped,
}

/// A failed attempt of a scenario that was run again.
#[derive(Debug, Clone)]
pub struct Earlier {
    pub outcome: Outcome,
    pub duration_ms: u64,
}

/// One scenario of a finished suite.
#[derive(Debug, Clone)]
pub struct Row {
    pub name: String,
    /// File path or `builtin:NAME` of the scenario.
    pub source: Option<String>,
    pub outcome: Outcome,
    /// RFC 3339 UTC start time of the first attempt; `None` for a scenario that never started.
    pub started_at: Option<String>,
    /// Duration of the final attempt.
    pub duration_ms: u64,
    /// The failed attempts that a retry followed, oldest first.
    pub earlier: Vec<Earlier>,
}

/// `passed`, `failed`, `error` or `skipped`.
pub fn outcome_status(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Done(report) if report.passed => "passed",
        Outcome::Done(_) => "failed",
        Outcome::Error(_) => "error",
        Outcome::Skipped => "skipped",
    }
}

/// Why an attempt failed, in one line; `None` for a pass or a scenario that did not run.
pub fn failure_reason(outcome: &Outcome) -> Option<String> {
    match outcome {
        Outcome::Done(report) if !report.passed => Some(
            report
                .steps
                .iter()
                .find_map(|step| match &step.status {
                    StepStatus::Failed(reason) => {
                        // A reason that starts with the step's own name says it once.
                        let rest = reason
                            .strip_prefix(step.name.as_str())
                            .and_then(|rest| rest.strip_prefix(": "))
                            .unwrap_or(reason);
                        let mut message = format!("step {} {}: {rest}", step.index + 1, step.name);
                        if let Some(case) = &report.test_case {
                            let _ = write!(message, " | {case}");
                        }
                        message.push_str(&step.comparison());
                        Some(message)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    if report.cancelled {
                        "timed out or cancelled".to_owned()
                    } else {
                        "failed".to_owned()
                    }
                }),
        ),
        Outcome::Error(error) => Some(error.clone()),
        Outcome::Done(_) | Outcome::Skipped => None,
    }
}

/// Largest scenario file for which annotations can include line numbers.
pub const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024;

/// The 1-based line numbers of the top-level `[[steps]]` headers of a scenario file, in order.
pub fn step_header_lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            line.trim().strip_prefix("[[steps]]").is_some_and(|rest| {
                rest.trim_start().is_empty() || rest.trim_start().starts_with('#')
            })
        })
        .map(|(index, _)| index + 1)
        .collect()
}

/// The line of the scenario file where the first failed step starts, when the file can be
/// read and its expanded steps still match the length of the report.
pub fn failed_step_line(file: &str, outcome: &Outcome) -> Option<usize> {
    use std::io::Read as _;
    let Outcome::Done(report) = outcome else {
        return None;
    };
    let index = report
        .steps
        .iter()
        .position(|step| matches!(step.status, StepStatus::Failed(_)))?;
    let mut text = String::new();
    std::fs::File::open(file)
        .ok()?
        .take(MAX_SCAN_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if u64::try_from(text.len()).ok()? > MAX_SCAN_BYTES {
        return None;
    }
    source::step_line(&text, index, report.steps.len())
}

impl Row {
    /// A row for a scenario that never started.
    pub fn skipped(name: &str, source: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            source,
            outcome: Outcome::Skipped,
            started_at: None,
            duration_ms: 0,
            earlier: Vec::new(),
        }
    }

    /// Attempts made: 0 for a scenario that never started.
    pub fn attempts(&self) -> u32 {
        if matches!(self.outcome, Outcome::Skipped) {
            0
        } else {
            u32::try_from(self.earlier.len())
                .unwrap_or(u32::MAX)
                .saturating_add(1)
        }
    }

    /// Passed after at least one failed attempt.
    pub fn flaky(&self) -> bool {
        self.status() == "passed" && !self.earlier.is_empty()
    }

    /// What the CI outputs need to know about this row. The failed step's line is looked up in
    /// the scenario file (built-ins have none).
    pub fn ci(&self) -> CiRow {
        let file = self
            .source
            .as_deref()
            .filter(|source| !source.starts_with("builtin:"))
            .map(str::to_owned);
        // A flaky pass explains its first failure; a failure explains itself.
        let explained = if failure_reason(&self.outcome).is_some() {
            Some(&self.outcome)
        } else {
            self.earlier.first().map(|earlier| &earlier.outcome)
        };
        let message = explained.and_then(failure_reason);
        let line = file
            .as_deref()
            .zip(explained)
            .and_then(|(file, outcome)| failed_step_line(file, outcome));
        CiRow {
            name: self.name.clone(),
            file,
            line,
            status: self.status(),
            duration_ms: self.duration_ms,
            attempts: self.attempts(),
            flaky: self.flaky(),
            message,
        }
    }

    /// The final attempt failed or ended in an error.
    pub fn failed(&self) -> bool {
        match &self.outcome {
            Outcome::Done(report) => !report.passed,
            Outcome::Error(_) => true,
            Outcome::Skipped => false,
        }
    }

    /// The status of the final attempt (see [`outcome_status`]).
    pub fn status(&self) -> &'static str {
        outcome_status(&self.outcome)
    }
}

/// The names of the rows that `keep` accepts, in row order.
pub fn names_with(rows: &[Row], keep: impl Fn(&Row) -> bool) -> Vec<&str> {
    rows.iter()
        .filter(|row| keep(row))
        .map(|row| row.name.as_str())
        .collect()
}

/// The `attempt_results` of a scenario: every attempt, oldest first.
fn attempt_results(row: &Row) -> Vec<Value> {
    let last =
        (!matches!(row.outcome, Outcome::Skipped)).then_some((&row.outcome, row.duration_ms));
    row.earlier
        .iter()
        .map(|attempt| (&attempt.outcome, attempt.duration_ms))
        .chain(last)
        .enumerate()
        .map(|(position, (outcome, duration_ms))| {
            let mut value = json!({
                "attempt": position + 1,
                "status": outcome_status(outcome),
                "duration_ms": duration_ms,
            });
            if let Some(message) = failure_reason(outcome) {
                value["message"] = json!(message);
            }
            value
        })
        .collect()
}

/// The `suite_report` JSON of a finished suite. `ocpp_version` is the suite's version, used
/// for rows without a report of their own.
pub fn summary_json(
    rows: &[Row],
    ocpp_version: &str,
    duration_ms: u64,
    started_at: &str,
    retries: u32,
) -> Value {
    let passed_count = rows.iter().filter(|r| r.status() == "passed").count();
    let failed = names_with(rows, Row::failed);
    let failed_names = names_with(rows, |r| r.status() == "failed");
    let error_names = names_with(rows, |r| r.status() == "error");
    let skipped = names_with(rows, |r| matches!(r.outcome, Outcome::Skipped));
    let flaky_names = names_with(rows, Row::flaky);
    let scenarios: Vec<Value> = rows
        .iter()
        .map(|row| {
            let ocpp_version = match &row.outcome {
                Outcome::Done(report) => report.ocpp_version.as_str(),
                _ => ocpp_version,
            };
            let mut value = json!({
                "name": row.name,
                "scenario": row.name,
                "status": row.status(),
                "ocpp_version": ocpp_version,
                "duration_ms": row.duration_ms,
                "attempts": row.attempts(),
                "flaky": row.flaky(),
                "attempt_results": attempt_results(row),
            });
            let started_at = match &row.outcome {
                Outcome::Done(report) if row.earlier.is_empty() => Some(&report.started_at),
                _ => row.started_at.as_ref(),
            };
            if let Some(started_at) = started_at {
                value["started_at"] = json!(started_at);
            }
            if let Some(source) = &row.source {
                value["source"] = json!(source);
            }
            match &row.outcome {
                Outcome::Done(report) => {
                    value["station"] = json!(report.station);
                    value["report"] = serde_json::to_value(report).unwrap_or_default();
                }
                Outcome::Error(error) => value["error"] = json!(error),
                Outcome::Skipped => {}
            }
            value
        })
        .collect();
    let count = |status: &str| rows.iter().filter(|r| r.status() == status).count();
    let passed = failed.is_empty() && skipped.is_empty();
    let status = if passed {
        "passed"
    } else if failed.is_empty() {
        "skipped"
    } else {
        "failed"
    };
    json!({
        "type": "suite_report",
        "schema": SCHEMA_VERSION,
        "ocpp_version": ocpp_version,
        "tool_version": TOOL_VERSION,
        "started_at": started_at,
        "status": status,
        "counts": {
            "passed": count("passed"),
            "failed": count("failed"),
            "error": count("error"),
            "skipped": count("skipped"),
        },
        "passed": passed,
        "total": rows.len(),
        "passed_count": passed_count,
        "failed": failed,
        "failed_names": failed_names,
        "error_names": error_names,
        "skipped": skipped,
        "flaky_names": flaky_names,
        "retries": retries,
        "scenarios": scenarios,
        "duration_ms": duration_ms,
    })
}

/// What the CI outputs need to know about one scenario row.
#[derive(Debug, Clone)]
pub struct CiRow {
    pub name: String,
    /// File path of the scenario; `None` for built-ins and rows without a file.
    pub file: Option<String>,
    /// The line of `file` where the failed step starts, when it is known.
    pub line: Option<usize>,
    /// `passed`, `failed`, `error` or `skipped`.
    pub status: &'static str,
    pub duration_ms: u64,
    pub attempts: u32,
    pub flaky: bool,
    /// Why the scenario failed, or why an earlier attempt of a flaky one failed.
    pub message: Option<String>,
}

/// Escapes the message of a workflow command (`%`, CR and LF).
fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escapes a property of a workflow command: the message escapes plus `:` and `,`.
fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

/// One GitHub Actions workflow command. Control characters and invisible marks in the
/// untrusted texts are written as `\u{XXXX}` first.
pub fn workflow_command(
    level: &str,
    file: Option<&str>,
    at: Option<usize>,
    title: &str,
    message: &str,
) -> String {
    let mut line = format!("::{level} ");
    if let Some(file) = file {
        let _ = write!(line, "file={},", escape_property(&escape_unsafe(file)));
        if let Some(at) = at {
            let _ = write!(line, "line={at},");
        }
    }
    let _ = write!(
        line,
        "title={}::{}",
        escape_property(&escape_unsafe(title)),
        escape_data(&escape_unsafe(message))
    );
    line
}

/// The workflow commands for the rows that failed (`error`) or passed after a failure
/// (`warning`), in row order.
pub fn annotations(rows: &[CiRow]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| {
            let file = row.file.as_deref();
            match row.status {
                "failed" | "error" => Some(workflow_command(
                    "error",
                    file,
                    row.line,
                    &row.name,
                    row.message.as_deref().unwrap_or("failed"),
                )),
                "passed" if row.flaky => Some(workflow_command(
                    "warning",
                    file,
                    row.line,
                    &row.name,
                    &format!(
                        "flaky: passed on attempt {} after a failure ({})",
                        row.attempts,
                        row.message.as_deref().unwrap_or("failed")
                    ),
                )),
                _ => None,
            }
        })
        .collect()
}

/// The wording of a Markdown summary: its heading, the plural noun of the headline and the
/// title of the name column.
#[derive(Debug, Clone, Copy)]
pub struct SummaryLabels<'a> {
    /// `## {heading}`.
    pub heading: &'a str,
    /// `N of M {items} passed`.
    pub items: &'a str,
    /// The first column of the table.
    pub column: &'a str,
}

impl SummaryLabels<'static> {
    /// The labels of `kirby-ocpp suite`.
    pub const SCENARIOS: Self = Self {
        heading: "kirby-ocpp suite",
        items: "scenarios",
        column: "Scenario",
    };
}

/// Longest failure message in a summary cell, in characters.
const CELL_LIMIT: usize = 300;

/// Text for a Markdown table cell: unsafe characters escaped, clipped, `<`, `>` and `&`
/// neutralized, and Markdown specials (`| [ ] ( ) ! * _ ~ \`, `@`) escaped so server text
/// cannot render images, links, emphasis or mentions.
fn cell(text: &str) -> String {
    let clean = escape_unsafe(text);
    let clipped: String = if clean.chars().count() > CELL_LIMIT {
        let mut short: String = clean.chars().take(CELL_LIMIT).collect();
        short.push_str("...");
        short
    } else {
        clean
    };
    let html_safe = clipped
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('`', "'");
    let mut out = String::with_capacity(html_safe.len());
    for c in html_safe.chars() {
        match c {
            '\\' | '|' | '[' | ']' | '(' | ')' | '!' | '*' | '_' | '~' => {
                out.push('\\');
                out.push(c);
            }
            // A zero-width space after `@` keeps a name from becoming a mention.
            '@' => out.push_str("@&#8203;"),
            _ => out.push(c),
        }
    }
    out
}

/// A duration: milliseconds below one second, else seconds with one decimal.
fn secs(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
    }
}

/// The Markdown summary of a suite: a headline and one table row per scenario.
pub fn summary_markdown(labels: &SummaryLabels<'_>, rows: &[CiRow], duration_ms: u64) -> String {
    let count = |status: &str| rows.iter().filter(|row| row.status == status).count();
    let passed = count("passed");
    let flaky = rows.iter().filter(|row| row.flaky).count();
    let mut out = format!("## {}\n\n", labels.heading);
    let _ = write!(out, "{passed} of {} {} passed", rows.len(), labels.items);
    let failed = count("failed") + count("error");
    if failed > 0 {
        let _ = write!(out, ", {failed} failed");
    }
    if flaky > 0 {
        let _ = write!(out, ", {flaky} flaky");
    }
    if count("skipped") > 0 {
        let _ = write!(out, ", {} skipped", count("skipped"));
    }
    let _ = write!(out, " ({}).\n\n", secs(duration_ms));
    let _ = writeln!(
        out,
        "| {} | Status | Time | Attempts | Message |",
        labels.column
    );
    out.push_str("| --- | --- | --- | --- | --- |\n");
    for row in rows {
        let status = if row.flaky { "flaky" } else { row.status };
        let _ = writeln!(
            out,
            "| {} | {status} | {} | {} | {} |",
            cell(&row.name),
            secs(row.duration_ms),
            row.attempts,
            row.message.as_deref().map(cell).unwrap_or_default()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::now_rfc3339;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cells_cannot_render_images_links_or_mentions() {
        let out = cell("![](https://evil/x.png) [a](b) @user *bold* a|b\nc");
        assert!(!out.contains("!["), "{out}");
        assert!(!out.contains("]("), "{out}");
        assert!(!out.contains("@user"), "{out}");
        assert!(out.contains(r"\!\[\]\(https://evil/x.png\)"), "{out}");
        assert!(out.contains(r"\*bold\*"), "{out}");
        assert!(out.contains(r"a\|b"), "{out}");
        assert!(!out.contains('\n'), "{out}");
    }

    #[test]
    fn globs_match_star_and_question_mark() {
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("charge-*", "charge-session"));
        assert!(!glob_match("charge-*", "uncharge-session"));
        assert!(glob_match("*-session", "charge-session"));
        assert!(glob_match("c*e-s*n", "charge-session"));
        assert!(glob_match("h?artbeat", "heartbeat"));
        assert!(!glob_match("h?artbeat", "hartbeat"));
        assert!(glob_match("a*b*c", "aXbYbZc"));
        assert!(!glob_match("a*b*c", "aXbYbZ"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exact "));
        assert!(!glob_match("", "x"));
        assert!(glob_match("", ""));
        assert!(!glob_match("Charge", "charge"), "case-sensitive");
        assert!(glob_match("**x", "ax"));
    }

    #[test]
    fn selection_applies_filter_skip_tag_and_skip_tag_in_order() {
        let tags = strings(&["smoke", "slow"]);
        let none: Vec<String> = Vec::new();
        let sel = |filter: &[&str], skip: &[&str], tag: &[&str], skip_tag: &[&str]| {
            let (filter, skip, tag, skip_tag) = (
                strings(filter),
                strings(skip),
                strings(tag),
                strings(skip_tag),
            );
            Selection {
                filter: &filter,
                skip: &skip,
                tag: &tag,
                skip_tag: &skip_tag,
            }
            .selects("charge-session", &tags)
        };
        assert!(sel(&[], &[], &[], &[]));
        assert!(sel(&["heartbeat", "charge-*"], &[], &[], &[]));
        assert!(!sel(&["heartbeat"], &[], &[], &[]));
        assert!(
            !sel(&["charge-*"], &["*session"], &[], &[]),
            "skip wins over filter"
        );
        assert!(sel(&[], &[], &["smoke", "slow"], &[]));
        assert!(
            !sel(&[], &[], &["smoke", "other"], &[]),
            "every --tag is needed"
        );
        assert!(
            !sel(&[], &[], &[], &["slow", "other"]),
            "any --skip-tag drops"
        );
        assert!(sel(&[], &[], &[], &["other"]));
        let default = Selection::default();
        assert!(!default.is_active());
        assert!(default.selects("x", &none));
        assert!(
            Selection {
                tag: &strings(&["a"]),
                ..Selection::default()
            }
            .is_active()
        );
        assert!(
            !Selection {
                tag: &strings(&["a"]),
                ..Selection::default()
            }
            .selects("x", &none),
            "a scenario without tags fails --tag"
        );
    }

    #[test]
    fn workflow_commands_escape_the_special_characters() {
        let line = workflow_command(
            "error",
            Some("dir/a,b:c.toml"),
            None,
            "100% a,b:c",
            "line one\nline two\r100%",
        );
        // Control characters are written out before the percent escapes apply, so the
        // message cannot start a second workflow command.
        assert_eq!(
            line,
            "::error file=dir/a%2Cb%3Ac.toml,title=100%25 a%2Cb%3Ac::line one\\u{000a}line two\\u{000d}100%25"
        );
        assert!(!line.contains('\n') && !line.contains('\r'));
        assert_eq!(escape_data("a\r\nb%"), "a%0D%0Ab%25");
        assert_eq!(escape_property("a:b,c"), "a%3Ab%2Cc");
    }

    fn ci(name: &str, status: &'static str, flaky: bool, message: Option<&str>) -> CiRow {
        CiRow {
            name: name.to_owned(),
            file: Some(format!("{name}.toml")),
            line: None,
            status,
            duration_ms: 1234,
            attempts: if flaky { 2 } else { 1 },
            flaky,
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn step_headers_are_found_by_line() {
        let text = "name = \"x\"\n\n[[steps]]\naction = \"plug\"\n  [[steps]]  # second\n\
                    action = \"authorize\"\n[[steps.steps]]\n# [[steps]]\nnote = \"[[steps]]\"\n";
        assert_eq!(step_header_lines(text), [3, 5]);
        let inline = step_header_lines("steps = [{action = \"plug\"}]\n");
        assert_eq!(inline, Vec::<usize>::new());
    }

    #[test]
    fn annotations_do_not_trust_a_valid_prefix_of_an_oversized_file() {
        use crate::scenario::StepReport;
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        let step = StepReport::new(
            0,
            "check".to_owned(),
            StepStatus::Failed("failed".to_owned()),
            1,
        );
        let report = Outcome::Done(ScenarioReport::new("x".into(), false, false, vec![step], 1));
        let mut text = "[[steps]]\naction = 'heartbeat'\n#".to_owned();
        let limit = usize::try_from(MAX_SCAN_BYTES).unwrap();
        text.push_str(&" ".repeat(limit - text.len()));
        std::fs::write(path, &text).unwrap();
        assert_eq!(failed_step_line(path, &report), Some(1));
        text.push('\n');
        std::fs::write(path, text).unwrap();
        assert_eq!(failed_step_line(path, &report), None);
    }

    #[test]
    fn an_annotation_names_the_line_of_the_failed_step() {
        let message = "step 2 authorize: expected Accepted";
        let mut row = ci("bad", "failed", false, Some(message));
        row.line = Some(8);
        assert_eq!(
            annotations(&[row])[0],
            "::error file=bad.toml,line=8,title=bad::step 2 authorize: expected Accepted"
        );
        // Without a file there is no line either.
        let mut row = ci("builtin", "failed", false, Some("x"));
        row.file = None;
        row.line = Some(3);
        assert_eq!(annotations(&[row])[0], "::error title=builtin::x");
    }

    #[test]
    fn annotations_cover_failures_and_flaky_passes_only() {
        let rows = vec![
            ci("ok", "passed", false, None),
            ci(
                "bad",
                "failed",
                false,
                Some("authorize - expected Accepted"),
            ),
            ci("down", "error", false, Some("no boot")),
            ci("wobbly", "passed", true, Some("heartbeat - timeout")),
            ci("later", "skipped", false, None),
        ];
        let lines = annotations(&rows);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(
            lines[0],
            "::error file=bad.toml,title=bad::authorize - expected Accepted"
        );
        assert!(lines[1].starts_with("::error file=down.toml,title=down::no boot"));
        assert!(lines[2].starts_with(
            "::warning file=wobbly.toml,title=wobbly::flaky: passed on attempt 2 after a failure"
        ));
    }

    #[test]
    fn summary_table_lists_every_row_and_neutralizes_markup() {
        let rows = vec![
            ci("ok", "passed", false, None),
            ci("a|b <x>", "failed", false, Some("step - `x` | y\nz")),
            ci("wobbly", "passed", true, Some("late")),
            ci("later", "skipped", false, None),
        ];
        let md = summary_markdown(&SummaryLabels::SCENARIOS, &rows, 61_500);
        assert!(md.starts_with("## kirby-ocpp suite\n\n2 of 4 scenarios passed, 1 failed, 1 flaky, 1 skipped (61.5 s).\n"));
        assert!(md.contains("| Scenario | Status | Time | Attempts | Message |\n| --- |"));
        assert!(md.contains("| ok | passed | 1.2 s | 1 |  |"), "{md}");
        assert!(
            md.contains("| a\\|b &lt;x&gt; | failed | 1.2 s | 1 | step - 'x' \\| y\\\\u{000a}z |"),
            "{md}"
        );
        assert!(md.contains("| wobbly | flaky | 1.2 s | 2 | late |"), "{md}");
        assert!(md.contains("| later | skipped |"), "{md}");
        let long = vec![ci("long", "failed", false, Some(&"x".repeat(1000)))];
        let md = summary_markdown(&SummaryLabels::SCENARIOS, &long, 1);
        assert!(md.contains(&format!("{}...", "x".repeat(CELL_LIMIT))));
        assert!(!md.contains(&"x".repeat(CELL_LIMIT + 1)));
        let labels = SummaryLabels {
            heading: "other suite",
            items: "scripts",
            column: "Script",
        };
        let md = summary_markdown(&labels, &rows[..1], 5);
        assert!(
            md.starts_with(
                "## other suite\n\n1 of 1 scripts passed (5 ms).\n\n| Script | Status |"
            ),
            "{md}"
        );
    }

    fn row(name: &str, outcome: Outcome) -> Row {
        let started_at = (!matches!(outcome, Outcome::Skipped)).then(now_rfc3339);
        Row {
            name: name.to_owned(),
            source: None,
            outcome,
            started_at,
            duration_ms: 1,
            earlier: Vec::new(),
        }
    }

    fn done(name: &str, passed: bool) -> Outcome {
        Outcome::Done(ScenarioReport::new(
            name.to_owned(),
            passed,
            false,
            Vec::new(),
            1,
        ))
    }

    #[test]
    fn summary_arrays_agree_with_the_counts() {
        let rows = vec![
            row("p", done("p", true)),
            row("f", done("f", false)),
            row("e", Outcome::Error("no boot".to_owned())),
            row("s", Outcome::Skipped),
        ];
        let summary = summary_json(&rows, "1.6", 5, "2026-01-01T00:00:00Z", 0);
        let names = |key: &str| -> Vec<String> {
            summary[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(names("failed"), ["f", "e"]);
        assert_eq!(names("failed_names"), ["f"]);
        assert_eq!(names("error_names"), ["e"]);
        assert_eq!(names("skipped"), ["s"]);
        assert_eq!(summary["flaky_names"], json!([]));
        let counts = &summary["counts"];
        assert_eq!(counts["failed"], 1);
        assert_eq!(counts["error"], 1);
        assert_eq!(counts["skipped"], 1);
        assert_eq!(
            summary["failed"].as_array().unwrap().len() as u64,
            counts["failed"].as_u64().unwrap() + counts["error"].as_u64().unwrap()
        );
        for entry in summary["scenarios"].as_array().unwrap() {
            assert_eq!(entry["scenario"], entry["name"]);
            assert_eq!(
                entry["started_at"].is_string(),
                entry["status"] != "skipped"
            );
        }
    }

    #[test]
    fn retry_bookkeeping_marks_a_pass_after_a_failure_as_flaky() {
        let mut flaky = row("w", done("w", true));
        flaky.earlier = vec![
            Earlier {
                outcome: Outcome::Error("no boot".to_owned()),
                duration_ms: 7,
            },
            Earlier {
                outcome: done("w", false),
                duration_ms: 9,
            },
        ];
        let mut stubborn = row("s", done("s", false));
        stubborn.earlier = vec![Earlier {
            outcome: done("s", false),
            duration_ms: 3,
        }];
        let plain = row("p", done("p", true));
        let skipped = row("k", Outcome::Skipped);
        assert_eq!(flaky.attempts(), 3);
        assert!(flaky.flaky() && !flaky.failed());
        assert_eq!(flaky.status(), "passed", "status is the last attempt's");
        assert!(!stubborn.flaky() && stubborn.failed());
        assert_eq!(stubborn.attempts(), 2);
        assert!(!plain.flaky());
        assert_eq!((plain.attempts(), skipped.attempts()), (1, 0));
        assert_eq!(flaky.ci().message.as_deref(), Some("no boot"));

        let rows = vec![flaky, stubborn, plain, skipped];
        let summary = summary_json(&rows, "1.6", 5, "2026-01-01T00:00:00Z", 2);
        assert_eq!(summary["flaky_names"], json!(["w"]));
        assert_eq!(summary["retries"], 2);
        assert_eq!(
            summary["counts"]["passed"], 2,
            "a flaky pass counts as passed"
        );
        let scenarios = summary["scenarios"].as_array().unwrap();
        assert_eq!(scenarios[0]["attempts"], 3);
        assert_eq!(scenarios[0]["flaky"], true);
        let results = scenarios[0]["attempt_results"].as_array().unwrap();
        let statuses: Vec<&str> = results
            .iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect();
        assert_eq!(statuses, ["error", "failed", "passed"]);
        assert_eq!(results[0]["message"], "no boot");
        assert_eq!(results[2].get("message"), None);
        assert_eq!(scenarios[1]["flaky"], false);
        assert_eq!(scenarios[3]["attempt_results"], json!([]));
        assert_eq!(names_with(&rows, Row::failed), ["s"]);
    }

    #[test]
    fn directory_lists_toml_files_sorted_and_notes_the_others() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.toml"), "").unwrap();
        std::fs::write(dir.path().join("a.TOML"), "").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "").unwrap();
        std::fs::create_dir(dir.path().join("sub.toml")).unwrap();
        let (files, skipped) = toml_files_noting(dir.path()).unwrap();
        let names = |paths: &[PathBuf]| -> Vec<String> {
            paths
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(&files), ["a.TOML", "b.toml"]);
        assert_eq!(names(&skipped), ["sub.toml"]);
        assert_eq!(toml_files(dir.path()).unwrap(), files);
        assert!(
            toml_files(&dir.path().join("missing"))
                .unwrap_err()
                .starts_with("cannot read `")
        );
    }
}
