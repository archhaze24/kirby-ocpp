//! Runs steps against a station, one at a time, and keeps what came back for the screen: the
//! step report of each answer, or the readable reason the API refused the request.

use std::fmt::Write as _;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::form::{describe, request_timeout};
use crate::api::{ApiError, StepAnswer, StepReport, encode};
use crate::store::Store;
use crate::ui::{Empty, Time};
use crate::util::{clean, clean_text, now_iso, pretty};

/// Results kept in the list.
const HISTORY_CAP: usize = 20;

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

    pub fn passed(&self) -> bool {
        matches!(&self.result, Ended::Report(answer) if answer.ok)
    }

    /// One sentence for the status line above the cards.
    pub fn headline(&self) -> String {
        let step = describe(&self.step);
        match &self.result {
            Ended::Report(answer) if answer.ok => {
                format!("{step}: passed in {} ms.", answer.step.duration_ms)
            }
            Ended::Report(answer) => format!(
                "{step}: {}.",
                answer
                    .step
                    .reason
                    .as_deref()
                    .map_or_else(|| answer.step.status.clone(), trim_stop)
            ),
            Ended::Refused(reason) => format!("{step}: {reason}"),
        }
    }
}

fn trim_stop(text: &str) -> String {
    text.trim().trim_end_matches('.').to_owned()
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

/// What a screen needs to run steps on one station and to show what happened.
#[derive(Debug, Clone, Copy)]
pub struct Runner {
    station: StoredValue<String>,
    /// What runs right now (a step is one at a time per station).
    pub running: RwSignal<Option<String>>,
    pub history: RwSignal<Vec<Outcome>>,
    seq: StoredValue<u64>,
}

impl Runner {
    pub fn new(station: &str) -> Self {
        Self {
            station: StoredValue::new(station.to_owned()),
            running: RwSignal::new(None),
            history: RwSignal::new(Vec::new()),
            seq: StoredValue::new(0),
        }
    }

    pub fn latest(&self) -> Option<Outcome> {
        self.history.with(|list| list.first().cloned())
    }

    fn record(&self, step: Value, result: Ended, raw: String) {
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
                    step,
                    at: now_iso(),
                    result,
                    raw,
                },
            );
            list.truncate(HISTORY_CAP);
        });
    }

    /// Runs `steps` in order, each after the one before passed. `label` names the action while
    /// it runs. Nothing starts while another run is going.
    pub fn run(self, store: Store, label: String, steps: Vec<Value>) {
        if self.running.get_untracked().is_some() {
            return;
        }
        self.running.set(Some(label));
        spawn_local(async move {
            let id = self.station.get_value();
            for step in steps {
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
                                self.record(step, Ended::Report(answer), raw);
                                if !ok {
                                    break;
                                }
                            }
                            Err(e) => {
                                let reason =
                                    ApiError::Network(format!("unexpected answer: {e}")).explain();
                                self.record(step, Ended::Refused(reason), raw);
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        let reason = error.explain();
                        self.record(step, Ended::Refused(reason.clone()), reason);
                        break;
                    }
                }
            }
            self.running.try_set(None);
            store.bump();
        });
    }
}

/// Shorthand for the runner of the open station.
pub fn use_runner() -> Runner {
    expect_context::<Runner>()
}

/// The line under the header that says how the latest step went. It keeps its height whether
/// or not there is a result, so a new result moves nothing.
#[component]
pub fn LastResult() -> impl IntoView {
    let runner = use_runner();
    view! {
        <p
            class="last-result"
            class:ok=move || runner.latest().is_some_and(|o| o.passed()) && runner.running.get().is_none()
            class:bad=move || runner.latest().is_some_and(|o| !o.passed()) && runner.running.get().is_none()
            role="status"
        >
            {move || match (runner.running.get(), runner.latest()) {
                (Some(label), _) => format!("Running {label}…"),
                (None, Some(outcome)) => clean(&outcome.headline()),
                (None, None) => "Actions show their result here.".to_owned(),
            }}
        </p>
    }
}

/// The results of this session, newest first, each with its report.
#[component]
pub fn Results() -> impl IntoView {
    let runner = use_runner();
    view! {
        <section class="results" aria-label="Results">
            <header class="section-head">
                <h3>"Results"</h3>
                <button
                    class="button small"
                    type="button"
                    on:click=move |_| runner.history.set(Vec::new())
                    disabled=move || runner.history.with(Vec::is_empty)
                >"Clear"</button>
            </header>
            <Show when=move || runner.history.with(Vec::is_empty)>
                <Empty>"The report of each step appears here: status, message, duration and, for a failure, what was expected and what was seen."</Empty>
            </Show>
            <For
                each=move || runner.history.get()
                key=|outcome| outcome.seq
                children=move |outcome| view! { <OutcomeItem outcome=outcome/> }
            />
        </section>
    }
}

#[component]
fn OutcomeItem(outcome: Outcome) -> impl IntoView {
    let raw_on = RwSignal::new(false);
    let status = outcome.status().to_owned();
    let title = clean(&describe(&outcome.step));
    let step_json = pretty(&outcome.step);
    let raw_text = outcome.raw.clone();
    let shown = outcome.result.clone();
    let detail = move || match &shown {
        Ended::Report(answer) => {
            let report = &answer.step;
            let lines = evidence(report);
            view! {
                <p class="outcome-line">
                    {match (&report.reason, answer.ok) {
                        (Some(reason), _) => clean(reason),
                        (None, true) => "The step passed.".to_owned(),
                        (None, false) => format!("The step {}.", report.status),
                    }}
                </p>
                {lines
                    .into_iter()
                    .map(|(name, text)| view! {
                        <div class="evidence">
                            <h4>{name}</h4>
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
                <h4>"Step as sent"</h4>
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
                <strong class="mono">{title}</strong>
                <span class="muted"><Time ts=outcome.at.clone()/></span>
                {duration.map(|ms| view! { <span class="muted">{format!("{ms} ms")}</span> })}
                <span class="spacer"></span>
                <button
                    class="button small"
                    type="button"
                    aria-pressed=move || raw_on.get().to_string()
                    on:click=move |_| raw_on.update(|on| *on = !*on)
                >"Raw"</button>
            </header>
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
    use serde_json::json;

    use super::*;

    fn failed() -> StepAnswer {
        StepAnswer {
            ok: false,
            step: StepReport {
                action: "authorize".to_owned(),
                status: "failed".to_owned(),
                reason: Some("authorize: expected status Accepted, got Invalid".to_owned()),
                duration_ms: 12,
                expected: Some(json!({"status": "Accepted"})),
                actual: Some("Invalid".to_owned()),
                ..StepReport::default()
            },
        }
    }

    fn outcome(result: Ended) -> Outcome {
        Outcome {
            seq: 0,
            step: json!({"action": "authorize", "id_tag": "T"}),
            at: String::new(),
            result,
            raw: String::new(),
        }
    }

    #[test]
    fn a_failed_step_is_a_sentence_with_the_reason() {
        let outcome = outcome(Ended::Report(failed()));
        assert_eq!(outcome.status(), "failed");
        assert!(!outcome.passed());
        assert_eq!(
            outcome.headline(),
            "authorize id_tag T: authorize: expected status Accepted, got Invalid."
        );
    }

    #[test]
    fn a_passed_step_says_how_long_it_took() {
        let answer = StepAnswer {
            ok: true,
            step: StepReport {
                status: "passed".to_owned(),
                duration_ms: 7,
                ..StepReport::default()
            },
        };
        let outcome = outcome(Ended::Report(answer));
        assert!(outcome.passed());
        assert_eq!(outcome.headline(), "authorize id_tag T: passed in 7 ms.");
    }

    #[test]
    fn a_refused_request_keeps_its_reason() {
        let outcome = outcome(Ended::Refused(
            "Another step is still running on this station. Wait until it finishes.".to_owned(),
        ));
        assert_eq!(outcome.status(), "refused");
        assert!(outcome.headline().ends_with("Wait until it finishes."));
        assert_eq!(status_label("refused"), "Not run");
        assert_eq!(status_chip("refused"), "chip-bad");
    }

    #[test]
    fn failure_evidence_reads_in_order() {
        let rows = evidence(&failed().step);
        let names: Vec<_> = rows.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["Expected", "Seen"]);
        assert!(rows[0].1.contains("\"status\": \"Accepted\""));
        assert_eq!(rows[1].1, "Invalid");
        assert!(evidence(&StepReport::default()).is_empty());
    }
}
