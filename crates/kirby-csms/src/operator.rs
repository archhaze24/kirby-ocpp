//! `--on-manual-action`: a shell command that carries out the `manual_action` steps of a script
//! in place of a person, for example `kirby-ocpp ctl step "$KIRBY_CSMS_ACTION_STATION"
//! "$KIRBY_CSMS_ACTION_EXAMPLE"`.
//!
//! The command gets the prompt the way `kirby-ocpp --on-manual-action` gets its own: the JSON
//! object of the prompt as one line on stdin (the key set of the emulator's `manual_action`
//! line) and the same values in `KIRBY_CSMS_ACTION_*` environment variables.

use std::process::Stdio;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;

use crate::script::{ManualPrompt, Operator};

/// Runs the `--on-manual-action` command for every `manual_action` step.
#[derive(Debug, Clone)]
pub struct HookOperator {
    command: String,
}

impl HookOperator {
    pub fn new(command: String) -> Self {
        Self { command }
    }
}

impl Operator for HookOperator {
    fn act<'a>(&'a self, prompt: &'a ManualPrompt) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(run_hook(&self.command, prompt.to_json()))
    }
}

/// Environment variables the hook command gets: name -> value. A prompt without a station
/// or an example sets the variable to an empty string.
fn hook_env(object: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| object[key].as_str().unwrap_or_default().to_owned();
    vec![
        ("KIRBY_CSMS_ACTION_SCENARIO", text("scenario")),
        ("KIRBY_CSMS_ACTION_STATION", text("station")),
        ("KIRBY_CSMS_ACTION_STEP", object["step"].to_string()),
        ("KIRBY_CSMS_ACTION_CALL", text("call")),
        (
            "KIRBY_CSMS_ACTION_EXAMPLE",
            match &object["example"] {
                Value::Null => String::new(),
                example => example.to_string(),
            },
        ),
        ("KIRBY_CSMS_ACTION_TEXT", text("text")),
    ]
}

/// Runs `command` through the system shell (`sh -c`, `cmd /C` on Windows): `object` as one
/// JSON line on its stdin, the [`hook_env`] variables, its output on stderr. `Err` when it
/// cannot start or does not exit with status 0. Dropping the future (the step timed out, the
/// run was stopped) kills the command.
async fn run_hook(command: &str, object: Value) -> Result<(), String> {
    let mut process = if cfg!(windows) {
        let mut process = tokio::process::Command::new("cmd");
        process.arg("/C").arg(command);
        process
    } else {
        let mut process = tokio::process::Command::new("sh");
        process.arg("-c").arg(command);
        process
    };
    process
        .env_remove("KIRBY_CSMS_NEXT_AUTH_KEY")
        .envs(hook_env(&object))
        .stdin(Stdio::piped())
        // Stdout of this process carries the events and the report: the command's own output
        // goes to stderr.
        .stdout(Stdio::from(std::io::stderr()))
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = process
        .spawn()
        .map_err(|error| format!("--on-manual-action command could not start: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A command that does not read its input may already be gone: not an error.
        let _ = stdin.write_all(format!("{object}\n").as_bytes()).await;
    }
    match child.wait().await {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(match status.code() {
            Some(code) => format!(
                "--on-manual-action command exited with status {code} (its output is on stderr)"
            ),
            None => "--on-manual-action command was stopped by a signal".to_owned(),
        }),
        Err(error) => Err(format!("--on-manual-action command failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prompt() -> ManualPrompt {
        ManualPrompt {
            scenario: "TC_C_02_CS".to_owned(),
            station: Some("CP-1".to_owned()),
            step: 3,
            step_name: "card presented".to_owned(),
            text: "Present card TAG1 at the reader.".to_owned(),
            call: vec!["Authorize".to_owned()],
            example: Some(json!({"action": "authorize", "id_token": "TAG1"})),
            timeout_ms: 300_000,
        }
    }

    #[test]
    fn the_environment_carries_the_prompt() {
        let env = hook_env(&prompt().to_json());
        let get = |name: &str| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("KIRBY_CSMS_ACTION_SCENARIO"), Some("TC_C_02_CS"));
        assert_eq!(get("KIRBY_CSMS_ACTION_STATION"), Some("CP-1"));
        assert_eq!(get("KIRBY_CSMS_ACTION_STEP"), Some("3"));
        assert_eq!(get("KIRBY_CSMS_ACTION_CALL"), Some("Authorize"));
        assert_eq!(
            get("KIRBY_CSMS_ACTION_EXAMPLE"),
            Some(r#"{"action":"authorize","id_token":"TAG1"}"#)
        );
        assert_eq!(
            get("KIRBY_CSMS_ACTION_TEXT"),
            Some("Present card TAG1 at the reader.")
        );
        let bare = ManualPrompt {
            station: None,
            example: None,
            ..prompt()
        };
        let env = hook_env(&bare.to_json());
        assert!(
            env.iter()
                .filter(|(key, _)| key.ends_with("STATION") || key.ends_with("EXAMPLE"))
                .all(|(_, value)| value.is_empty()),
            "{env:?}"
        );
    }
}
