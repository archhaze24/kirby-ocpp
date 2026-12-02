//! Operator prompts of `manual_action` steps for `run` and `suite`, the `--on-manual-action`
//! command that acts in the operator's place, and the per-scenario `--timeout` timer, which
//! pauses while such a step waits for an operator so operator time is not counted.

use std::process::Stdio;
use std::time::Duration;

use kirby_ocpp_core::scenario::{CancelToken, SCHEMA_VERSION, ScenarioProgress};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::headless::stdout_line;

/// Where the prompts of one scenario run go.
pub(crate) struct Prompt {
    pub(crate) scenario: String,
    pub(crate) station: String,
    pub(crate) json: bool,
    /// The `--on-manual-action` command: it runs for every `manual_action` instead of
    /// waiting for an operator.
    pub(crate) hook: Option<String>,
}

impl Prompt {
    /// The `manual_action` JSON object: the `--json` prompt line and the hook's stdin.
    fn object(
        &self,
        index: usize,
        text: &str,
        call: &str,
        example: Option<&Value>,
        ms: u64,
    ) -> Value {
        json!({
            "type": "manual_action",
            "schema": SCHEMA_VERSION,
            "scenario": self.scenario,
            "station": self.station,
            "step": index.saturating_add(1),
            "text": text,
            "call": call,
            "example": example,
            "timeout_ms": ms,
        })
    }

    /// The prompt line: printed on stdout in every verbosity, because the run waits for it.
    fn line(
        &self,
        index: usize,
        text: &str,
        call: &str,
        example: Option<&Value>,
        ms: u64,
    ) -> String {
        if self.json {
            return self.object(index, text, call, example, ms).to_string();
        }
        format!(
            "ACTION {} [{}]: {text} Waiting up to {} for {call}.",
            self.scenario,
            self.station,
            duration_text(ms)
        )
    }
}

/// `300 s`, `1.5 s`, `250 ms`.
fn duration_text(ms: u64) -> String {
    match (ms / 1000, ms % 1000) {
        (0, ms) => format!("{ms} ms"),
        (s, 0) => format!("{s} s"),
        (s, rest) => format!("{s}.{} s", rest / 100),
    }
}

/// The time budget of a run: it runs down only while no operator action is pending.
#[derive(Debug, Clone, Copy)]
struct Budget {
    left: Duration,
    /// When the budget last started running; `None` while paused.
    since: Option<Instant>,
}

impl Budget {
    fn new(limit: Duration, now: Instant) -> Self {
        Self {
            left: limit,
            since: Some(now),
        }
    }

    fn pause(&mut self, now: Instant) {
        if let Some(since) = self.since.take() {
            self.left = self
                .left
                .saturating_sub(now.saturating_duration_since(since));
        }
    }

    fn resume(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// When the budget runs out; `None` while paused (or beyond what `Instant` can hold).
    fn deadline(&self) -> Option<Instant> {
        self.since.and_then(|since| since.checked_add(self.left))
    }
}

/// The progress channel of one run and the task that prints its prompts and owns its timer.
pub(crate) struct RunWatch {
    tx: mpsc::UnboundedSender<ScenarioProgress>,
    task: JoinHandle<()>,
}

impl RunWatch {
    /// Starts the timer now: `cancel` fires once `limit` has run down outside operator
    /// actions.
    pub(crate) fn start(cancel: CancelToken, limit: Duration, prompt: Prompt) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(drive(
            rx,
            cancel,
            Budget::new(limit, Instant::now()),
            prompt,
        ));
        Self { tx, task }
    }

    /// The sender to hand to the scenario runner.
    pub(crate) fn progress(&self) -> &mpsc::UnboundedSender<ScenarioProgress> {
        &self.tx
    }

    /// Stops the timer (the run is over).
    pub(crate) fn stop(self) {
        self.task.abort();
    }
}

async fn drive(
    mut rx: mpsc::UnboundedReceiver<ScenarioProgress>,
    cancel: CancelToken,
    mut budget: Budget,
    prompt: Prompt,
) {
    let mut open = true;
    // Running hook commands; dropping the set (the run is over) kills them.
    let mut hooks: JoinSet<(usize, Result<(), String>)> = JoinSet::new();
    // The `manual_action` step whose hook command is running.
    let mut waiting: Option<usize> = None;
    loop {
        let deadline = budget.deadline();
        if !open && deadline.is_none() && hooks.is_empty() {
            return;
        }
        tokio::select! {
            event = rx.recv(), if open => match event {
                Some(ScenarioProgress::ManualAction { index, text, call, example, timeout_ms, .. }) => {
                    let line = prompt.line(index, &text, &call, example.as_ref(), timeout_ms);
                    stdout_line(&line, prompt.json);
                    if let Some(command) = &prompt.hook {
                        // No operator: the `--timeout` keeps running.
                        let object = prompt.object(index, &text, &call, example.as_ref(), timeout_ms);
                        hooks.spawn(run_hook(command.clone(), object, index));
                        waiting = Some(index);
                    } else {
                        budget.pause(Instant::now());
                    }
                }
                Some(ScenarioProgress::StepFinished(report)) => {
                    if waiting == Some(report.index) {
                        waiting = None;
                    }
                    budget.resume(Instant::now());
                }
                Some(_) => budget.resume(Instant::now()),
                None => open = false,
            },
            Some(done) = hooks.join_next(), if !hooks.is_empty() => {
                if let Ok((index, Err(reason))) = done {
                    if waiting == Some(index) {
                        // The step still waits for its command: it fails now, not at its timeout.
                        cancel.fail(reason);
                    } else {
                        eprintln!("warning: step {}: {reason}", index.saturating_add(1));
                    }
                }
            }
            () = sleep_until(deadline) => {
                cancel.cancel();
                return;
            }
        }
    }
}

/// Environment variables the hook command gets: name -> value.
fn hook_env(object: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| object[key].as_str().unwrap_or_default().to_owned();
    vec![
        ("KIRBY_OCPP_ACTION_SCENARIO", text("scenario")),
        ("KIRBY_OCPP_ACTION_STATION", text("station")),
        ("KIRBY_OCPP_ACTION_STEP", object["step"].to_string()),
        ("KIRBY_OCPP_ACTION_CALL", text("call")),
        (
            "KIRBY_OCPP_ACTION_EXAMPLE",
            match &object["example"] {
                Value::Null => String::new(),
                example => example.to_string(),
            },
        ),
        ("KIRBY_OCPP_ACTION_TEXT", text("text")),
    ]
}

/// Runs the `--on-manual-action` command for the step `index` through the system shell:
/// `object` as one JSON line on its stdin, the [`hook_env`] variables, its output on stderr.
/// `Err` when it cannot start or does not exit with status 0.
async fn run_hook(command: String, object: Value, index: usize) -> (usize, Result<(), String>) {
    let mut process = if cfg!(windows) {
        let mut process = tokio::process::Command::new("cmd");
        process.arg("/C").arg(&command);
        process
    } else {
        let mut process = tokio::process::Command::new("sh");
        process.arg("-c").arg(&command);
        process
    };
    process
        .envs(hook_env(&object))
        .stdin(Stdio::piped())
        // Stdout of this process carries the report (and JSON lines): the hook's own output
        // goes to stderr.
        .stdout(Stdio::from(std::io::stderr()))
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            return (
                index,
                Err(format!(
                    "--on-manual-action command could not start: {error}"
                )),
            );
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        // A command that does not read its input may already be gone: not an error.
        let _ = stdin.write_all(format!("{object}\n").as_bytes()).await;
    }
    let result = match child.wait().await {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(match status.code() {
            Some(code) => format!(
                "--on-manual-action command exited with status {code} (its output is on stderr)"
            ),
            None => "--on-manual-action command was stopped by a signal".to_owned(),
        }),
        Err(error) => Err(format!("--on-manual-action command failed: {error}")),
    };
    (index, result)
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The `--jobs` warning for a suite whose selection waits for an operator, if it needs one.
pub(crate) fn jobs_warning(jobs: u32, waiting: usize) -> Option<String> {
    (jobs > 1 && waiting > 0).then(|| {
        let (noun, verb) = if waiting == 1 {
            ("scenario", "waits")
        } else {
            ("scenarios", "wait")
        };
        format!(
            "warning: {waiting} {noun} {verb} for an operator; --jobs 1 keeps their prompts apart"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(json: bool) -> Prompt {
        Prompt {
            scenario: "TC_B_20_CSMS".to_owned(),
            station: "CP-CHECK".to_owned(),
            json,
            hook: None,
        }
    }

    #[test]
    fn the_human_prompt_names_scenario_station_wait_and_command() {
        let line = prompt(false).line(
            0,
            "At the CSMS, reset station CP-CHECK with type OnIdle (whole station, no EVSE).",
            "Reset",
            None,
            300_000,
        );
        assert_eq!(
            line,
            "ACTION TC_B_20_CSMS [CP-CHECK]: At the CSMS, reset station CP-CHECK with type OnIdle (whole station, no EVSE). Waiting up to 300 s for Reset."
        );
        assert_eq!(duration_text(1_500), "1.5 s");
        assert_eq!(duration_text(250), "250 ms");
        assert_eq!(duration_text(86_400_000), "86400 s");
    }

    #[test]
    fn the_json_prompt_has_a_fixed_key_set() {
        for example in [Some(json!({"type": "OnIdle"})), None] {
            let line = prompt(true).line(2, "Do it.", "Reset", example.as_ref(), 5_000);
            let value: Value = serde_json::from_str(&line).unwrap();
            let mut keys: Vec<&str> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                [
                    "call",
                    "example",
                    "scenario",
                    "schema",
                    "station",
                    "step",
                    "text",
                    "timeout_ms",
                    "type"
                ]
            );
            assert_eq!(value["type"], "manual_action");
            assert_eq!(value["schema"], 1);
            assert_eq!(value["step"], 3);
            assert_eq!(value["example"], example.unwrap_or(Value::Null));
        }
    }

    #[test]
    fn the_budget_runs_down_only_while_not_paused() {
        let t0 = Instant::now();
        let mut budget = Budget::new(Duration::from_secs(10), t0);
        assert_eq!(budget.deadline(), Some(t0 + Duration::from_secs(10)));
        budget.pause(t0 + Duration::from_secs(4));
        assert_eq!(budget.deadline(), None);
        // A second pause changes nothing.
        budget.pause(t0 + Duration::from_secs(9));
        budget.resume(t0 + Duration::from_secs(100));
        assert_eq!(budget.deadline(), Some(t0 + Duration::from_secs(106)));
        // A second resume keeps the first start.
        budget.resume(t0 + Duration::from_secs(101));
        assert_eq!(budget.deadline(), Some(t0 + Duration::from_secs(106)));
        budget.pause(t0 + Duration::from_secs(200));
        budget.resume(t0 + Duration::from_secs(300));
        assert_eq!(budget.deadline(), Some(t0 + Duration::from_secs(300)));
    }

    #[test]
    fn the_jobs_warning_counts_the_waiting_scenarios() {
        assert_eq!(jobs_warning(1, 3), None);
        assert_eq!(jobs_warning(4, 0), None);
        assert_eq!(
            jobs_warning(2, 1).unwrap(),
            "warning: 1 scenario waits for an operator; --jobs 1 keeps their prompts apart"
        );
        assert_eq!(
            jobs_warning(2, 5).unwrap(),
            "warning: 5 scenarios wait for an operator; --jobs 1 keeps their prompts apart"
        );
    }
}
