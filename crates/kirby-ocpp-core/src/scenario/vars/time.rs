//! Integer options and relative timestamps shared by both runners.

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{Vars, clip_text, is_valid_name, substitute_str};

const MAX_TIME_OFFSET_S: u64 = 315_360_000;

/// A literal integer, or a single `${name}` resolved when the step runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepInteger<T> {
    Literal(T),
    Var(String),
}

impl<T: Default> Default for StepInteger<T> {
    fn default() -> Self {
        Self::Literal(T::default())
    }
}

/// Read an integer or a variable reference, with a field-specific diagnostic.
///
/// # Errors
/// Returns the supplied message for other values.
pub fn step_integer<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
    message: &str,
) -> Result<StepInteger<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw<T> {
        Number(T),
        Text(String),
    }
    let wrong = || serde::de::Error::custom(message);
    match Raw::deserialize(deserializer) {
        Ok(Raw::Number(n)) => Ok(StepInteger::Literal(n)),
        Ok(Raw::Text(text)) => text
            .strip_prefix("${")
            .and_then(|rest| rest.strip_suffix('}'))
            .filter(|name| is_valid_name(name))
            .map(|name| StepInteger::Var(name.to_owned()))
            .ok_or_else(wrong),
        Err(_) => Err(wrong()),
    }
}

impl<T: Serialize> Serialize for StepInteger<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Literal(value) => value.serialize(serializer),
            Self::Var(name) => serializer.serialize_str(&format!("${{{name}}}")),
        }
    }
}

/// Read the signed seconds of a `set_time` step.
///
/// # Errors
/// Rejects anything other than an integer or a single variable reference.
pub fn offset_s<'de, D: Deserializer<'de>>(deserializer: D) -> Result<StepInteger<i64>, D::Error> {
    step_integer(
        deserializer,
        "`offset_s` must be an integer number of seconds or one variable such as \"${delay}\"",
    )
}

impl StepInteger<i64> {
    /// Check the output name and the literal offset at load time.
    ///
    /// # Errors
    /// The name is not a variable name or the offset exceeds ten years.
    pub fn check_time(&self, var: &str) -> Result<(), String> {
        if !is_valid_name(var) {
            return Err(
                "`var` must be a variable name (letters, digits and `_`, not starting with a digit)"
                    .to_owned(),
            );
        }
        if matches!(self, StepInteger::Literal(s) if s.unsigned_abs() > MAX_TIME_OFFSET_S) {
            return Err("`offset_s` must be within 10 years (315360000 s) either way".to_owned());
        }
        Ok(())
    }
}

impl Vars {
    /// Store the UTC timestamp of `base` (now when absent) plus the given seconds.
    ///
    /// # Errors
    /// Rejects invalid timestamps and missing, non-integer or out-of-range offsets.
    pub fn set_time(
        &mut self,
        var: &str,
        offset_s: &StepInteger<i64>,
        base: Option<&str>,
    ) -> Result<(), String> {
        offset_s.check_time(var)?;
        let start = if let Some(text) = base {
            let text = substitute_str(text, self).map_err(|e| format!("`base`: {e}"))?;
            DateTime::parse_from_rfc3339(&text)
                .map_err(|e| {
                    format!(
                        "`base` {:?} is not an RFC 3339 date-time: {e}",
                        clip_text(&text)
                    )
                })?
                .with_timezone(&Utc)
        } else {
            // Whole milliseconds, as the CSMS writes `currentTime`.
            let now = Utc::now();
            now - TimeDelta::nanoseconds(i64::from(now.timestamp_subsec_nanos() % 1_000_000))
        };
        let at = start
            .checked_add_signed(TimeDelta::seconds(self.time_offset(offset_s)?))
            .ok_or_else(|| "the date-time is out of range".to_owned())?;
        let text = at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
        if DateTime::parse_from_rfc3339(&text).is_err() {
            return Err("the date-time is outside the RFC 3339 year range".to_owned());
        }
        self.insert(var, Value::String(text))
    }

    fn time_offset(&self, offset: &StepInteger<i64>) -> Result<i64, String> {
        let name = match offset {
            StepInteger::Literal(s) => return Ok(*s),
            StepInteger::Var(name) => name,
        };
        let value = self
            .get(name)
            .ok_or_else(|| format!("`offset_s`: unknown variable `{name}`"))?;
        let seconds = match value {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        };
        seconds
            .filter(|s| s.unsigned_abs() <= MAX_TIME_OFFSET_S)
            .ok_or_else(|| {
                format!("`offset_s` needs an integer from -315360000 to 315360000 in `{name}`")
            })
    }
}
