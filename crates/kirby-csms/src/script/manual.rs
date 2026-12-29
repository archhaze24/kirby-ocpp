//! `manual_action` steps: the prompt that asks for an action at a station, and the
//! [`Operator`] that may carry it out in a person's place.

use futures_util::future::BoxFuture;
use kirby_ocpp_core::scenario::SCHEMA_VERSION;
use serde_json::{Value, json};

/// What a `manual_action` step asks for, with its variables substituted.
#[derive(Debug, Clone, PartialEq)]
pub struct ManualPrompt {
    /// The script's `name`.
    pub scenario: String,
    /// The station the step names, if any.
    pub station: Option<String>,
    /// The step's position in the report, counted from 1.
    pub step: usize,
    /// The step's name in the report.
    pub step_name: String,
    /// What to do at the station.
    pub text: String,
    /// The CALL actions the step then waits for (any of them), empty for confirmation.
    pub call: Vec<String>,
    /// The `example` table: an emulator step that does the same, such as
    /// `{"action": "plug", "evse": 1}`.
    pub example: Option<Value>,
    /// How long the step waits in all, for the action and the CALL.
    pub timeout_ms: u64,
}

impl ManualPrompt {
    /// The human prompt line, in the form `kirby-ocpp` prints for its own `manual_action`:
    /// `ACTION <script> [<station>]: <text> Waiting up to 300 s for Authorize.`
    pub fn line(&self, automated: bool) -> String {
        let station = self
            .station
            .as_deref()
            .map_or_else(String::new, |station| format!(" [{station}]"));
        if self.call.is_empty() {
            let instruction = if automated {
                "Waiting for the command to finish."
            } else {
                "Press Enter to confirm or type n and press Enter to fail this step."
            };
            return format!(
                "ACTION {}{station}: {} {instruction} Timeout: {}.",
                self.scenario,
                self.text,
                duration_text(self.timeout_ms)
            );
        }
        format!(
            "ACTION {}{station}: {} Waiting up to {} for {}.",
            self.scenario,
            self.text,
            duration_text(self.timeout_ms),
            self.call.join(" or ")
        )
    }

    /// The prompt as a JSON object with the keys of the `kirby-ocpp` `manual_action` line:
    /// `type`, `schema`, `scenario`, `station` (null without one), `step` (from 1), `text`,
    /// `call` (actions joined with `|`, empty for confirmation), `example` (null without one) and
    /// `timeout_ms`.
    pub fn to_json(&self) -> Value {
        json!({
            "type": "manual_action",
            "schema": SCHEMA_VERSION,
            "scenario": self.scenario,
            "station": self.station,
            "step": self.step,
            "text": self.text,
            "call": self.call.join("|"),
            "example": self.example,
            "timeout_ms": self.timeout_ms,
        })
    }
}

/// Carries out `manual_action` steps in place of a person, for example by running a command
/// that drives the station.
///
/// The script prints the prompt first, then calls [`Operator::act`]. The step counts only the
/// CALLs that arrive after it started, so a CALL the station sends while `act` still runs
/// counts. `act` and the wait for the CALL share the step's `timeout_ms`, and the script's
/// `--timeout` keeps running (without an operator it pauses while the step waits for a
/// person).
pub trait Operator: Send + Sync {
    /// With no CALL to wait for, return `Ok` only once the action is complete.
    /// `Err(reason)` fails the step at once with that reason.
    fn act<'a>(&'a self, prompt: &'a ManualPrompt) -> BoxFuture<'a, Result<(), String>>;
}

/// `300 s`, `1.5 s`, `250 ms`.
fn duration_text(ms: u64) -> String {
    match (ms / 1000, ms % 1000) {
        (0, ms) => format!("{ms} ms"),
        (s, 0) => format!("{s} s"),
        (s, rest) => format!("{s}.{} s", rest / 100),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt() -> ManualPrompt {
        ManualPrompt {
            scenario: "TC_C_02_CS".to_owned(),
            station: Some("CP-1".to_owned()),
            step: 3,
            step_name: "present the card".to_owned(),
            text: "Present card TAG1 at the reader.".to_owned(),
            call: vec!["Authorize".to_owned()],
            example: Some(json!({"action": "authorize", "id_tag": "TAG1"})),
            timeout_ms: 300_000,
        }
    }

    #[test]
    fn the_line_has_the_emulator_form() {
        assert_eq!(
            prompt().line(false),
            "ACTION TC_C_02_CS [CP-1]: Present card TAG1 at the reader. Waiting up to 300 s for Authorize."
        );
        let several = ManualPrompt {
            station: None,
            call: vec!["StatusNotification".to_owned(), "NotifyEvent".to_owned()],
            timeout_ms: 1_500,
            ..prompt()
        };
        assert_eq!(
            several.line(false),
            "ACTION TC_C_02_CS: Present card TAG1 at the reader. Waiting up to 1.5 s for StatusNotification or NotifyEvent."
        );
    }

    #[test]
    fn the_json_object_has_the_emulator_keys() {
        let value = prompt().to_json();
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
        assert_eq!(value["step"], 3);
        assert_eq!(value["example"]["action"], "authorize");
        let none = ManualPrompt {
            station: None,
            example: None,
            call: vec!["A".to_owned(), "B".to_owned()],
            ..prompt()
        }
        .to_json();
        assert_eq!(none["station"], Value::Null);
        assert_eq!(none["example"], Value::Null);
        assert_eq!(none["call"], "A|B");
    }
}
