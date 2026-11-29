use std::cmp::Ordering;

use serde_json::{Number, Value};

use super::model::{Action, Expect};
use super::vars::exact_reference;

const TYPES: &str = "string, integer, number, boolean, object, array, null";

pub(super) fn validate_patterns(
    action: &Action,
    expect: Option<&Expect>,
    allow_references: bool,
) -> Result<(), String> {
    let (matches, request) = match action {
        Action::ExpectCall { matches, .. } => (matches.as_ref(), None),
        Action::ExpectReply {
            request, matches, ..
        } => (matches.as_ref(), request.as_ref()),
        _ => (None, None),
    };
    [matches, request, expect.and_then(|e| e.payload.as_ref())]
        .into_iter()
        .flatten()
        .try_for_each(|pattern| validate_at(pattern, false, allow_references))
}

fn validate_at(pattern: &Value, object_value: bool, allow_references: bool) -> Result<(), String> {
    match pattern {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| validate_at(item, false, allow_references)),
        Value::Object(fields) if fields.keys().any(|key| key.starts_with('$')) => {
            if fields.keys().any(|key| !key.starts_with('$')) {
                return Err("a match object cannot mix operators ($...) and plain keys".to_owned());
            }
            for (op, arg) in fields {
                match op.as_str() {
                    "$gt" | "$gte" | "$lt" | "$lte" | "$in" | "$type"
                        if allow_references && arg.as_str().and_then(exact_reference).is_some() => {
                    }
                    "$exists" if !object_value => {
                        return Err(
                            "`$exists` is only allowed as the value of an object key".to_owned()
                        );
                    }
                    "$exists" if !arg.is_boolean() => {
                        return Err("`$exists` needs a boolean".to_owned());
                    }
                    "$type" => match arg.as_str() {
                        Some(
                            "string" | "integer" | "number" | "boolean" | "object" | "array"
                            | "null",
                        ) => {}
                        Some(name) => {
                            return Err(format!("unknown `$type` `{name}` (supported: {TYPES})"));
                        }
                        None => return Err(format!("`$type` needs a string (supported: {TYPES})")),
                    },
                    "$gt" | "$gte" | "$lt" | "$lte" if !arg.is_number() => {
                        return Err(format!("`{op}` needs a number"));
                    }
                    "$in" if !arg.is_array() => return Err("`$in` needs an array".to_owned()),
                    "$datetime" if arg.as_bool() != Some(true) => {
                        return Err("`$datetime` must be true".to_owned());
                    }
                    "$exists" | "$gt" | "$gte" | "$lt" | "$lte" | "$in" | "$ne" | "$datetime" => {}
                    _ => {
                        return Err(format!(
                            "unknown match operator `{op}` (supported: $exists, $type, $gt, $gte, $lt, $lte, $in, $ne, $datetime)"
                        ));
                    }
                }
            }
            Ok(())
        }
        Value::Object(fields) => fields
            .values()
            .try_for_each(|item| validate_at(item, true, allow_references)),
        _ => Ok(()),
    }
}

/// Matches objects by key and arrays element by element, with operators at any depth.
pub(super) fn json_subset(expected: &Value, actual: &Value) -> bool {
    matches_value(expected, Some(actual), false)
}

fn matches_value(expected: &Value, actual: Option<&Value>, object_value: bool) -> bool {
    match (expected, actual) {
        (Value::Object(e), _) if e.keys().any(|key| key.starts_with('$')) => {
            e.iter().all(|(op, arg)| {
                (object_value || op != "$exists") && matches_operator(op, arg, actual)
            })
        }
        (Value::Object(e), Some(Value::Object(a))) => e
            .iter()
            .all(|(key, value)| matches_value(value, a.get(key), true)),
        (Value::Array(e), Some(Value::Array(a))) => {
            e.len() == a.len() && e.iter().zip(a).all(|(e, a)| json_subset(e, a))
        }
        _ => actual == Some(expected),
    }
}

fn matches_operator(op: &str, arg: &Value, actual: Option<&Value>) -> bool {
    if op == "$exists" {
        return arg.as_bool() == Some(actual.is_some());
    }
    let Some(actual) = actual else {
        return false;
    };
    match op {
        "$type" => match arg.as_str() {
            Some("string") => actual.is_string(),
            Some("integer") => actual.as_number().is_some_and(|n| {
                n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|n| n.fract() == 0.0)
            }),
            Some("number") => actual.is_number(),
            Some("boolean") => actual.is_boolean(),
            Some("object") => actual.is_object(),
            Some("array") => actual.is_array(),
            Some("null") => actual.is_null(),
            _ => false,
        },
        "$gt" | "$gte" | "$lt" | "$lte" => actual
            .as_number()
            .zip(arg.as_number())
            .and_then(|(a, b)| compare_numbers(a, b))
            .is_some_and(|ordering| match op {
                "$gt" => ordering.is_gt(),
                "$gte" => ordering.is_ge(),
                "$lt" => ordering.is_lt(),
                _ => ordering.is_le(),
            }),
        "$in" => arg.as_array().is_some_and(|items| items.contains(actual)),
        "$ne" => actual != arg,
        "$datetime" => {
            arg.as_bool() == Some(true)
                && actual
                    .as_str()
                    .is_some_and(|text| chrono::DateTime::parse_from_rfc3339(text).is_ok())
        }
        _ => false,
    }
}

fn compare_numbers(a: &Number, b: &Number) -> Option<Ordering> {
    fn integer(n: &Number) -> Option<i128> {
        n.as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
    }
    // A saturating cast outside the i128 range still orders correctly: JSON integers
    // are at most u64::MAX. Within the range, compare the fractional part if needed.
    #[allow(clippy::cast_possible_truncation)]
    fn int_float(a: i128, b: f64) -> Ordering {
        a.cmp(&(b as i128))
            .then_with(|| 0.0_f64.partial_cmp(&b.fract()).unwrap_or(Ordering::Equal))
    }
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => Some(a.cmp(&b)),
        (Some(a), None) => Some(int_float(a, b.as_f64()?)),
        (None, Some(b)) => Some(int_float(b, a.as_f64()?).reverse()),
        (None, None) => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}
