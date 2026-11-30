//! Runs steps against a station, one at a time, and keeps what came back for the screen: the
//! step report of each answer, or the readable reason the API refused the request.

use std::fmt::Write as _;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::form::{describe, request_timeout};
use crate::api::{ApiError, StepAnswer, StepReport, encode};
use crate::store::Store;
use crate::ui::{Empty, Glyph, Icon, Time};
use crate::util::{self, clean, clean_text, now_iso, pretty};

/// Results kept in the list.
const HISTORY_CAP: usize = 20;
/// A run shorter than this never shows as running: no button flickers for a step that answers
/// at once.
const BUSY_AFTER_MS: i32 = 300;
/// How long the toast of a passed run stays.
const TOAST_MS: i32 = 6000;

/// How a request ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The station ran the step; the report says how it went.
    Report(StepAnswer),
    /// The request did not run a step: the reason in words.
    Refused(String),
}

/// One step run, as the list shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub seq: u64,
    /// The action that ran the step, in words (`Plug in on connector 1`).
    pub label: String,
    /// The step as it was sent.
    pub step: Value,
    pub at: String,
    pub result: Ended,
    /// The whole answer, for the raw view.
    pub raw: String,
}

impl Outcome {
    /// `passed`, `failed`, `skipped` or `refused`.
    pub fn status(&self) -> &str {
        match &self.result {
            Ended::Report(answer) => answer.step.status.as_str(),
            Ended::Refused(_) => "refused",
        }
    }
}

/// How a whole run (one or more steps) ended, for the toast.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub seq: u64,
    pub label: String,
    /// `passed`, `failed`, `skipped` or `refused`.
    pub status: &'static str,
    /// The time of all steps together.
    pub ms: u64,
    /// Why the run failed.
    pub message: Option<String>,
    /// The steps as sent, one short line each.
    pub steps: Vec<String>,
}

impl RunSummary {
    pub fn passed(&self) -> bool {
        self.status == "passed"
    }

    /// `Present token on EVSE 1: passed in 2 ms`, `Stop transaction on connector 1: failed`.
    pub fn headline(&self) -> String {
        match self.status {
            "passed" => format!("{}: passed in {} ms", self.label, self.ms),
            "skipped" => format!("{}: skipped", self.label),
            "refused" => format!("{}: not run", self.label),
            _ => format!("{}: failed", self.label),
        }
    }
}

/// The words of a report status.
pub fn status_label(status: &str) -> &'static str {
    match status {
        "passed" => "Passed",
        "failed" => "Failed",
        "skipped" => "Skipped",
        "refused" => "Not run",
        _ => "Unknown",
    }
}

/// The chip color of a report status.
pub fn status_chip(status: &str) -> &'static str {
    match status {
        "passed" => "chip-ok",
        "failed" | "refused" => "chip-bad",
        _ => "chip-busy",
    }
}

/// The evidence a failed step carries, as `(name, text)` pairs in reading order.
pub fn evidence(report: &StepReport) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(expected) = &report.expected {
        rows.push(("Expected", pretty(expected)));
    }
    if let Some(actual) = &report.actual {
        rows.push(("Seen", actual.clone()));
    }
    if let Some(params) = &report.params {
        rows.push(("Step as run", pretty(params)));
    }
    rows
}

/// A message without the final full stop, for the toast. Its first word often names a step
/// (`stop_tx: ...`), so the case stays as it is.
fn message_text(text: &str) -> String {
    text.trim().trim_end_matches('.').to_owned()
}

/// What a screen needs to run steps on one station and to show what happened.
#[derive(Debug, Clone, Copy)]
pub struct Runner {
    station: StoredValue<String>,
    /// What runs right now (a step is one at a time per station).
    pub running: RwSignal<Option<String>>,
    /// The current run takes long enough to show: buttons wait and the toast names it.
    pub busy: RwSignal<bool>,
    pub history: RwSignal<Vec<Outcome>>,
    /// How the latest run ended.
    pub last: RwSignal<Option<RunSummary>>,
    seq: StoredValue<u64>,
    runs: StoredValue<u64>,
}

impl Runner {
    pub fn new(station: &str) -> Self {
        Self {
            station: StoredValue::new(station.to_owned()),
            running: RwSignal::new(None),
            busy: RwSignal::new(false),
            history: RwSignal::new(Vec::new()),
            last: RwSignal::new(None),
            seq: StoredValue::new(0),
            runs: StoredValue::new(0),
        }
    }

    fn record(&self, label: &str, step: Value, result: Ended, raw: String) {
        let Some(seq) = self.seq.try_update_value(|n| {
            *n += 1;
            *n - 1
        }) else {
            return;
        };
        self.history.try_update(|list| {
            list.insert(
                0,
                Outcome {
                    seq,
                    label: label.to_owned(),
                    step,
                    at: now_iso(),
                    result,
                    raw,
                },
            );
            list.truncate(HISTORY_CAP);
        });
    }

    /// Runs `steps` in order, each after the one before passed. `label` names the action in
    /// words (`Plug in on connector 1`). Nothing starts while another run is going.
    pub fn run(self, store: Store, label: String, steps: Vec<Value>) {
        if self.running.get_untracked().is_some() {
            return;
        }
        let Some(run) = self.runs.try_update_value(|n| {
            *n += 1;
            *n
        }) else {
            return;
        };
        self.running.set(Some(label.clone()));
        spawn_local(async move {
            util::sleep(BUSY_AFTER_MS).await;
            if self.runs.try_get_value() == Some(run)
                && self.running.try_get_untracked().flatten().is_some()
            {
                self.busy.try_set(true);
            }
        });
        spawn_local(async move {
            let id = self.station.get_value();
            let mut total_ms = 0;
            let mut described = Vec::new();
            let mut end: Option<(&'static str, Option<String>)> = None;
            for step in steps {
                described.push(describe(&step));
                let mut path = format!("/v1/stations/{}/steps", encode(&id));
                if let Some(ms) = request_timeout(&step) {
                    let _ = write!(path, "?timeout_ms={ms}");
                }
                let body = step.to_string();
                match store.send("POST", &path, Some(&body)).await {
                    Ok(text) => {
                        let raw = serde_json::from_str::<Value>(&text)
                            .map_or_else(|_| text.clone(), |value| pretty(&value));
                        match serde_json::from_str::<StepAnswer>(&text) {
                            Ok(answer) => {
                                let ok = answer.ok;
                                total_ms += answer.step.duration_ms;
                                if !ok {
                                    let status = if answer.step.status == "skipped" {
                                        "skipped"
                                    } else {
                                        "failed"
                                    };
                                    end = Some((status, answer.step.reason.clone()));
                                }
                                self.record(&label, step, Ended::Report(answer), raw);
                                if !ok {
                                    break;
                                }
                            }
                            Err(e) => {
                                let reason =
                                    ApiError::Network(format!("unexpected answer: {e}")).explain();
                                end = Some(("refused", Some(reason.clone())));
                                self.record(&label, step, Ended::Refused(reason), raw);
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        let reason = error.explain();
                        end = Some(("refused", Some(reason.clone())));
                        self.record(&label, step, Ended::Refused(reason.clone()), reason);
                        break;
                    }
                }
            }
            let (status, message) = end.unwrap_or(("passed", None));
            self.last.try_set(Some(RunSummary {
                seq: run,
                label,
                status,
                ms: total_ms,
                message,
                steps: described,
            }));
            self.running.try_set(None);
            self.busy.try_set(false);
            store.bump();
        });
    }
}

/// Shorthand for the runner of the open station.
pub fn use_runner() -> Runner {
    expect_context::<Runner>()
}

/// What the toast shows.
#[derive(Debug, Clone, PartialEq)]
enum Toast {
    Running(String),
    Done(RunSummary),
}

/// The result of the latest action as a toast in a corner of the window: it covers nothing that
/// matters and moves nothing. A passed run leaves by itself; a failure stays until it is
/// dismissed or the next run ends.
#[component]
pub fn RunToast() -> impl IntoView {
    let runner = use_runner();
    let dismissed = RwSignal::new(None::<u64>);
    Effect::new(move |_| {
        if let Some(summary) = runner.last.get()
            && summary.passed()
        {
            let seq = summary.seq;
            spawn_local(async move {
                util::sleep(TOAST_MS).await;
                if runner
                    .last
                    .try_get_untracked()
                    .flatten()
                    .is_some_and(|s| s.seq == seq)
                {
                    dismissed.try_set(Some(seq));
                }
            });
        }
    });
    let shown = Memo::new(move |_| {
        if runner.busy.get()
            && let Some(label) = runner.running.get()
        {
            return Some(Toast::Running(label));
        }
        runner
            .last
            .get()
            .filter(|s| dismissed.get() != Some(s.seq))
            .map(Toast::Done)
    });
    view! {
        <div class="toast-region" aria-live="polite">
            {move || shown.get().map(|toast| match toast {
                Toast::Running(label) => view! {
                    <div class="toast toast-busy" role="status">
                        <span class="spinner" aria-hidden="true"></span>
                        <div class="toast-body">
                            <p class="toast-title">{format!("{}: running…", clean(&label))}</p>
                        </div>
                    </div>
                }
                .into_any(),
                Toast::Done(summary) => {
                    let seq = summary.seq;
                    let passed = summary.passed();
                    let steps = clean(&summary.steps.join(" · "));
                    view! {
                        <div
                            class=if passed { "toast toast-ok" } else { "toast toast-bad" }
                            role=if passed { "status" } else { "alert" }
                        >
                            <span class="toast-icon">
                                <Icon glyph=if passed { Glyph::Check } else { Glyph::Alert }/>
                            </span>
                            <div class="toast-body">
                                <p class="toast-title">{clean(&summary.headline())}</p>
                                {summary.message.as_deref().map(|m| view! {
                                    <p class="toast-message">{clean(&message_text(m))}</p>
                                })}
                                <p class="toast-step mono" title=steps.clone()>{steps.clone()}</p>
                            </div>
                            <button
                                class="toast-close"
                                type="button"
                                title="Dismiss"
                                aria-label="Dismiss"
                                on:click=move |_| dismissed.set(Some(seq))
                            >
                                <Icon glyph=Glyph::Close/>
                            </button>
                        </div>
                    }
                    .into_any()
                }
            })}
        </div>
    }
}

/// The results of this session, newest first, each with its report.
#[component]
pub fn Results() -> impl IntoView {
    let runner = use_runner();
    view! {
        <section class="results" aria-label="Results">
            <header class="section-head">
                <h4>"Results"</h4>
                <button
                    class="button small"
                    type="button"
                    on:click=move |_| runner.history.set(Vec::new())
                    disabled=move || runner.history.with(Vec::is_empty)
                >"Clear"</button>
            </header>
            <div class="results-list">
                <Show when=move || runner.history.with(Vec::is_empty)>
                    <Empty>"Each step you run reports here, newest first: status, message, duration and, for a failure, what was expected and what was seen."</Empty>
                </Show>
                <For
                    each=move || runner.history.get()
                    key=|outcome| outcome.seq
                    children=move |outcome| view! { <OutcomeItem outcome=outcome/> }
                />
            </div>
        </section>
    }
}

#[component]
fn OutcomeItem(outcome: Outcome) -> impl IntoView {
    let raw_on = RwSignal::new(false);
    let status = outcome.status().to_owned();
    let label = clean(&outcome.label);
    let step_line = clean(&describe(&outcome.step));
    let step_json = pretty(&outcome.step);
    let raw_text = outcome.raw.clone();
    let shown = outcome.result.clone();
    let detail = move || match &shown {
        Ended::Report(answer) => {
            let report = &answer.step;
            let lines = evidence(report);
            let line = match (&report.reason, answer.ok) {
                (Some(reason), _) => Some(clean(reason)),
                (None, true) => None,
                (None, false) => Some(format!("The step {}.", report.status)),
            };
            view! {
                {line.map(|line| view! { <p class="outcome-line">{line}</p> })}
                {lines
                    .into_iter()
                    .map(|(name, text)| view! {
                        <div class="evidence">
                            <h5>{name}</h5>
                            <pre class="json scroll">{clean_text(&text)}</pre>
                        </div>
                    })
                    .collect_view()}
            }
            .into_any()
        }
        Ended::Refused(reason) => view! {
            <p class="outcome-line">{clean(reason)}</p>
            <div class="evidence">
                <h5>"Step as sent"</h5>
                <pre class="json scroll">{step_json.clone()}</pre>
            </div>
        }
        .into_any(),
    };
    let duration = match &outcome.result {
        Ended::Report(answer) => Some(answer.step.duration_ms),
        Ended::Refused(_) => None,
    };
    view! {
        <article class="outcome">
            <header>
                <span class=format!("chip {}", status_chip(&status))>{status_label(&status)}</span>
                <strong class="outcome-label">{label}</strong>
                <span class="spacer"></span>
                <span class="muted outcome-meta">
                    <Time ts=outcome.at.clone()/>
                    {duration.map(|ms| format!(" · {ms} ms"))}
                </span>
                <button
                    class="button small"
                    type="button"
                    title="Show the whole answer of the API"
                    aria-pressed=move || raw_on.get().to_string()
                    on:click=move |_| raw_on.update(|on| *on = !*on)
                >"Raw"</button>
            </header>
            <p class="outcome-step mono" title=step_line.clone()>{step_line.clone()}</p>
            {move || if raw_on.get() {
                view! { <pre class="json scroll">{clean_text(&raw_text)}</pre> }.into_any()
            } else {
                detail()
            }}
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(status: &'static str, message: Option<&str>) -> RunSummary {
        RunSummary {
            seq: 1,
            label: "Present token on EVSE 1".to_owned(),
            status,
            ms: 2,
            message: message.map(str::to_owned),
            steps: vec!["present_token evse 1 id_token T".to_owned()],
        }
    }

    #[test]
    fn a_passed_run_says_how_long_it_took() {
        let passed = summary("passed", None);
        assert!(passed.passed());
        assert_eq!(passed.headline(), "Present token on EVSE 1: passed in 2 ms");
    }

    #[test]
    fn a_failed_or_refused_run_names_its_end() {
        let failed = summary(
            "failed",
            Some("authorize: expected status Accepted, got Invalid"),
        );
        assert!(!failed.passed());
        assert_eq!(failed.headline(), "Present token on EVSE 1: failed");
        assert_eq!(
            summary("refused", None).headline(),
            "Present token on EVSE 1: not run"
        );
        assert_eq!(
            summary("skipped", None).headline(),
            "Present token on EVSE 1: skipped"
        );
        assert_eq!(status_label("refused"), "Not run");
        assert_eq!(status_chip("refused"), "chip-bad");
    }

    #[test]
    fn messages_lose_the_final_stop_and_keep_their_case() {
        assert_eq!(
            message_text("stop_tx: connector 1: has no transaction. "),
            "stop_tx: connector 1: has no transaction"
        );
        assert_eq!(message_text(""), "");
    }

    #[test]
    fn failure_evidence_reads_in_order() {
        let report = StepReport {
            expected: Some(serde_json::json!({"status": "Accepted"})),
            actual: Some("Invalid".to_owned()),
            ..StepReport::default()
        };
        let rows = evidence(&report);
        let names: Vec<_> = rows.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["Expected", "Seen"]);
        assert!(rows[0].1.contains("\"status\": \"Accepted\""));
        assert_eq!(rows[1].1, "Invalid");
        assert!(evidence(&StepReport::default()).is_empty());
    }
}
