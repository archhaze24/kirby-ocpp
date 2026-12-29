use std::cmp::Ordering;

use chrono::{DateTime, FixedOffset};
use serde_json::{Number, Value};

use super::model::{Action, Expect};
use super::vars::exact_reference;

const TYPES: &str = "string, integer, number, boolean, object, array, null";

const OPERATORS: &str = "$exists, $type, $gt, $gte, $lt, $lte, $in, $ne, $datetime, $contains, $size, $integer, $every, $or";

/// Most patterns of one `$contains`.
const MAX_CONTAINS: usize = 64;
/// Fewest and most branches of one `$or`.
const OR_BRANCHES: std::ops::RangeInclusive<usize> = 2..=16;

pub(super) fn validate_patterns(
    action: &Action,
    expect: Option<&Expect>,
    allow_references: bool,
) -> Result<(), String> {
    let (matches, request) = match action {
        Action::ExpectCall { matches, .. } | Action::ManualAction { matches, .. } => {
            (matches.as_ref(), None)
        }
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

/// Checks a match pattern (the `match` of a scenario step, `expect.payload`, a CSMS script's
/// `payload_contains` or `expect_payload`) the way a scenario file is checked when it loads:
/// every `$` operator must be known and have an operand of the right kind, and an object
/// must not mix operators and plain keys.
///
/// The bounds of a range must all be numbers or all be RFC 3339 timestamps. Timestamp
/// comparisons use the instant, including the offset and fractional seconds.
/// With `allow_references`, an operand of `$gt`, `$gte`, `$lt`, `$lte`, `$in` or `$type` may
/// be a variable written as exactly `"${name}"` (check the pattern again with `false` after
/// the variables are substituted). The pattern is the value matched against a whole payload,
/// so `$exists` is refused at its top level.
///
/// # Errors
/// A message naming the operator and what it needs.
pub fn validate_match(pattern: &Value, allow_references: bool) -> Result<(), String> {
    validate_at(pattern, false, allow_references)
}

/// Does `actual` match `pattern`? Objects match by key (more keys allowed), arrays element by
/// element at equal length, other values by equality, and an object whose keys all start
/// with `$` holds match operators (see [`validate_match`]). The rule of scenario `match` and
/// `expect.payload`; variables must already be substituted.
#[must_use]
pub fn match_json(pattern: &Value, actual: &Value) -> bool {
    json_subset(pattern, actual)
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
            let mut numeric_bounds = None;
            for (op, arg) in fields {
                let comparison = matches!(op.as_str(), "$gt" | "$gte" | "$lt" | "$lte");
                if allow_references
                    && (comparison || matches!(op.as_str(), "$in" | "$type"))
                    && arg.as_str().and_then(exact_reference).is_some()
                {
                    continue;
                }
                if comparison {
                    let numeric = arg.is_number();
                    if !numeric && timestamp(arg).is_none() {
                        return Err(format!("`{op}` needs a number or an RFC 3339 timestamp"));
                    }
                    if numeric_bounds.is_some_and(|n| n != numeric) {
                        return Err("a range cannot mix numbers and timestamps".to_owned());
                    }
                    numeric_bounds = Some(numeric);
                } else {
                    validate_operator(op, arg, object_value, allow_references)?;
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

fn validate_operator(
    op: &str,
    arg: &Value,
    object_value: bool,
    allow_references: bool,
) -> Result<(), String> {
    match op {
        "$exists" if !object_value => {
            return Err("`$exists` is only allowed as the value of an object key".to_owned());
        }
        "$exists" if !arg.is_boolean() => {
            return Err("`$exists` needs a boolean".to_owned());
        }
        "$type" => match arg.as_str() {
            Some("string" | "integer" | "number" | "boolean" | "object" | "array" | "null") => {}
            Some(name) => {
                return Err(format!("unknown `$type` `{name}` (supported: {TYPES})"));
            }
            None => return Err(format!("`$type` needs a string (supported: {TYPES})")),
        },
        "$in" if !arg.is_array() => return Err("`$in` needs an array".to_owned()),
        "$datetime" if arg.as_bool() != Some(true) => {
            return Err("`$datetime` must be true".to_owned());
        }
        "$contains" => match arg.as_array() {
            Some(items) if (1..=MAX_CONTAINS).contains(&items.len()) => {
                for item in items {
                    validate_at(item, false, allow_references)?;
                }
            }
            _ => {
                return Err(format!(
                    "`$contains` needs an array of 1 to {MAX_CONTAINS} patterns"
                ));
            }
        },
        "$size" => validate_size(arg)?,
        "$integer" => {
            if arg.as_i64().is_none() && !numeric_bounds(arg) {
                return Err(
                    "`$integer` needs a signed integer or a table of numeric bounds".to_owned(),
                );
            }
        }
        "$every" => validate_at(arg, false, allow_references)?,
        "$or" => match arg.as_array() {
            Some(branches) if OR_BRANCHES.contains(&branches.len()) => {
                for branch in branches {
                    validate_at(branch, object_value, allow_references)?;
                }
            }
            _ => {
                return Err(format!(
                    "`$or` needs an array of {} to {} patterns",
                    OR_BRANCHES.start(),
                    OR_BRANCHES.end()
                ));
            }
        },
        "$exists" | "$in" | "$ne" | "$datetime" => {}
        _ => {
            return Err(format!(
                "unknown match operator `{op}` (supported: {OPERATORS})"
            ));
        }
    }
    Ok(())
}

/// `$size`: a non-negative integer, or an object of `$gt`, `$gte`, `$lt` and `$lte` numbers.
fn validate_size(arg: &Value) -> Result<(), String> {
    const NEEDS: &str =
        "`$size` needs a non-negative integer or a table of `$gt`, `$gte`, `$lt`, `$lte` numbers";
    if arg.as_u64().is_some() || numeric_bounds(arg) {
        Ok(())
    } else {
        Err(NEEDS.to_owned())
    }
}

fn numeric_bounds(arg: &Value) -> bool {
    arg.as_object().is_some_and(|bounds| {
        !bounds.is_empty()
            && bounds.iter().all(|(key, value)| {
                matches!(key.as_str(), "$gt" | "$gte" | "$lt" | "$lte") && value.is_number()
            })
    })
}

/// Matches objects by key and arrays element by element, with operators at any depth.
pub(super) fn json_subset(expected: &Value, actual: &Value) -> bool {
    matches_value(expected, Some(actual), false)
}

fn matches_value(expected: &Value, actual: Option<&Value>, object_value: bool) -> bool {
    match (expected, actual) {
        (Value::Object(e), _) if e.keys().any(|key| key.starts_with('$')) => {
            e.iter().all(|(op, arg)| {
                (object_value || op != "$exists") && matches_operator(op, arg, actual, object_value)
            })
        }
        (Value::Object(e), Some(Value::Object(a))) => e
            .iter()
            .all(|(key, value)| matches_value(value, a.get(key), true)),
        (Value::Array(e), Some(Value::Array(a))) => {
            e.len() == a.len() && e.iter().zip(a).all(|(e, a)| json_subset(e, a))
        }
        _ => actual.is_some_and(|value| literal_eq(expected, value)),
    }
}

/// Compare complete JSON values. Inside `$in` and `$ne` a captured key such as
/// `$gt` is literal, and a number keeps its value across changes like 10 to 10.0.
fn literal_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => compare_numbers(a, b).is_some_and(Ordering::is_eq),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| literal_eq(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| literal_eq(x, y)))
        }
        _ => left == right,
    }
}

fn matches_operator(op: &str, arg: &Value, actual: Option<&Value>, object_value: bool) -> bool {
    match op {
        "$exists" => return arg.as_bool() == Some(actual.is_some()),
        "$or" => {
            return arg.as_array().is_some_and(|branches| {
                branches
                    .iter()
                    .any(|branch| matches_value(branch, actual, object_value))
            });
        }
        _ => {}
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
        "$gt" | "$gte" | "$lt" | "$lte" => {
            let order = match (actual, arg) {
                (Value::Number(a), Value::Number(b)) => compare_numbers(a, b),
                _ => timestamp(actual)
                    .zip(timestamp(arg))
                    .map(|(a, b)| a.cmp(&b)),
            };
            order.is_some_and(|order| compares(op, order))
        }
        "$in" => arg
            .as_array()
            .is_some_and(|items| items.iter().any(|item| literal_eq(item, actual))),
        "$ne" => !literal_eq(arg, actual),
        "$datetime" => arg.as_bool() == Some(true) && timestamp(actual).is_some(),
        "$contains" => match (arg.as_array(), actual.as_array()) {
            (Some(patterns), Some(items)) => contains_all(patterns, items),
            _ => false,
        },
        "$integer" => actual
            .as_str()
            .and_then(|text| text.parse::<i64>().ok())
            .is_some_and(|value| numeric_match(arg, &Number::from(value))),
        "$size" => actual
            .as_array()
            .is_some_and(|items| numeric_match(arg, &Number::from(items.len()))),
        "$every" => actual
            .as_array()
            .is_some_and(|items| items.iter().all(|item| json_subset(arg, item))),
        _ => false,
    }
}

fn timestamp(value: &Value) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value.as_str()?).ok()
}

fn compares(op: &str, ordering: Ordering) -> bool {
    match op {
        "$gt" => ordering.is_gt(),
        "$gte" => ordering.is_ge(),
        "$lt" => ordering.is_lt(),
        _ => ordering.is_le(),
    }
}

fn numeric_match(arg: &Value, value: &Number) -> bool {
    match arg {
        Value::Number(n) => compare_numbers(value, n).is_some_and(Ordering::is_eq),
        Value::Object(bounds) => bounds.iter().all(|(op, bound)| {
            bound
                .as_number()
                .and_then(|bound| compare_numbers(value, bound))
                .is_some_and(|order| compares(op, order))
        }),
        _ => false,
    }
}

/// Every pattern matches a distinct element (any order, extra elements allowed): a maximum
/// bipartite matching between patterns and elements must cover every pattern. A greedy pass
/// would fail `[{a=1}, {a=1,b=2}]` against `[{a=1,b=2}, {a=1}]`.
fn contains_all(patterns: &[Value], items: &[Value]) -> bool {
    if patterns.len() > items.len() {
        return false;
    }
    let edges: Vec<Vec<usize>> = patterns
        .iter()
        .map(|pattern| {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| json_subset(pattern, item))
                .map(|(at, _)| at)
                .collect()
        })
        .collect();
    // matched_to[item] = the pattern the item is matched with.
    let mut matched_to: Vec<Option<usize>> = vec![None; items.len()];
    (0..patterns.len()).all(|pattern| {
        let mut seen = vec![false; items.len()];
        augment(pattern, &edges, &mut matched_to, &mut seen)
    })
}

/// Kuhn's augmenting path from `pattern`. The depth is at most the number of patterns (64).
fn augment(
    pattern: usize,
    edges: &[Vec<usize>],
    matched_to: &mut [Option<usize>],
    seen: &mut [bool],
) -> bool {
    let Some(candidates) = edges.get(pattern) else {
        return false;
    };
    for &item in candidates {
        let Some(visited) = seen.get_mut(item) else {
            continue;
        };
        if *visited {
            continue;
        }
        *visited = true;
        let current = matched_to.get(item).copied().flatten();
        let free = match current {
            None => true,
            Some(other) => augment(other, edges, matched_to, seen),
        };
        if free {
            if let Some(slot) = matched_to.get_mut(item) {
                *slot = Some(pattern);
            }
            return true;
        }
    }
    false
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn check(pattern: &Value) -> Result<(), String> {
        validate_at(pattern, false, true)
    }

    #[test]
    fn numeric_equality_preserves_large_integers_and_json_types() {
        for (expected, actual, equal) in [
            (json!(10), json!(10.0), true),
            (json!(-2.0), json!(-2), true),
            (json!(-1), json!(-1.25), false),
            (json!(0), json!(false), false),
            (json!("10"), json!(10), false),
            (
                json!(9_007_199_254_740_993_u64),
                json!(9_007_199_254_740_992.0),
                false,
            ),
            (json!(u64::MAX), json!(18_446_744_073_709_551_616.0), false),
        ] {
            assert_eq!(match_json(&expected, &actual), equal);
            assert_eq!(match_json(&json!({"$in": [expected]}), &actual), equal);
            assert_eq!(match_json(&json!({"$ne": expected}), &actual), !equal);
        }
        assert!(match_json(
            &json!({"n": [10]}),
            &json!({"n": [10.0], "extra": 1})
        ));
    }

    #[test]
    fn in_and_ne_compare_complete_values_with_literal_dollar_keys() {
        let captured = json!({"$gt": 5, "periods": [{"limit": 10}, {"limit": 8}]});
        let included = json!({"$in": [captured]});
        let different = json!({"$ne": captured});
        for pattern in [&included, &different] {
            validate_match(pattern, false).unwrap();
        }
        let same = json!({"periods": [{"limit": 10.0}, {"limit": 8}], "$gt": 5});
        assert!(match_json(&included, &same));
        assert!(!match_json(&different, &same));
        for other in [
            json!(6),
            json!({"$gt": 5, "periods": [{"limit": 10, "extra": 1}, {"limit": 8}]}),
            json!({"$gt": 5, "periods": [{"limit": 8}, {"limit": 10}]}),
            json!({"$gt": 5, "periods": [{"limit": 10}]}),
        ] {
            assert!(!match_json(&included, &other));
            assert!(match_json(&different, &other));
        }
    }

    #[test]
    fn numeric_equality_at_the_json_depth_limit() {
        let nested = |n: &str| {
            serde_json::from_str::<Value>(&format!("{}{n}{}", "[".repeat(127), "]".repeat(127)))
                .unwrap()
        };
        let expected = nested("10");
        let actual = nested("10.0");
        assert!(match_json(&expected, &actual));
        assert!(match_json(&json!({"$in": [expected]}), &actual));
        assert!(!match_json(&json!({"$ne": expected}), &actual));
    }

    #[test]
    fn integer_attributes_are_compared_as_signed_decimal_text() {
        let minimum = json!({"$integer":{"$gte":10}});
        check(&minimum).unwrap();
        for accepted in ["10", "100", "+10", "0011"] {
            assert!(match_json(&minimum, &json!(accepted)));
        }
        for rejected in ["9", "10.0", "1e2", " 10", "ff", "9223372036854775808"] {
            assert!(!match_json(&minimum, &json!(rejected)));
        }
        assert!(!match_json(&minimum, &json!(10)));
        assert!(match_json(&json!({"$integer":-5}), &json!("-5")));
        for bad in [
            json!({"$integer":true}),
            json!({"$integer":{}}),
            json!({"$integer":{"$type":"string"}}),
            json!({"$integer":1.5}),
        ] {
            assert!(check(&bad).unwrap_err().contains("$integer"));
        }
    }

    #[test]
    fn timestamp_bounds_compare_instants_with_offsets_and_fractional_seconds() {
        let window = json!({
            "$gte": "2026-03-01T00:00:00.500Z",
            "$lt": "2026-03-01T00:00:01Z"
        });
        validate_match(&window, false).unwrap();
        assert!(match_json(&window, &json!("2026-02-28T19:00:00.5-05:00")));
        assert!(match_json(&window, &json!("2026-03-01T01:00:00.999+01:00")));
        assert!(!match_json(&window, &json!("2026-03-01T00:00:00.499Z")));
        assert!(!match_json(&window, &json!("2026-03-01T00:00:01Z")));
        assert!(!match_json(&window, &json!("2026-03-01T00:00:00.6")));
        assert!(!match_json(&window, &json!(0.75)));
        assert!(!match_json(
            &json!({"$gt": 0}),
            &json!("2026-03-01T00:00:01Z")
        ));

        let instant = json!("2026-03-01T00:00:01Z");
        let bounds = json!({"$gt": "2026-03-01T00:00:00Z", "$lte": instant});
        validate_match(&bounds, false).unwrap();
        assert!(match_json(&bounds, &instant));
        assert!(!match_json(&bounds, &json!("2026-03-01T00:00:00Z")));
    }

    #[test]
    fn timestamp_bounds_allow_references_but_reject_invalid_or_mixed_bounds() {
        let deferred = json!({"$gt": "${start}", "$lte": "2026-03-01T00:00:01Z"});
        validate_match(&deferred, true).unwrap();
        assert!(validate_match(&deferred, false).is_err());
        for pattern in [
            json!({"$lt": "2026-02-30T00:00:00Z"}),
            json!({"$gt": "2026-02-28T00:00:00"}),
            json!({"$gte": "42"}),
            json!({"$gte": "2026-03-01T00:00:00Z", "$lt": 3}),
            json!({"$gte": 3, "$lt": "2026-03-01T00:00:00Z"}),
            json!({"$size": {"$gt": "2026-03-01T00:00:00Z"}}),
        ] {
            assert!(check(&pattern).is_err(), "{pattern}");
        }
    }

    #[test]
    fn the_public_entry_points_match_and_validate_like_scenarios() {
        let pattern = json!({"status": {"$in": ["Accepted", "Pending"]}, "interval": {"$gte": 10}});
        assert!(match_json(
            &pattern,
            &json!({"status": "Pending", "interval": 10, "extra": 1})
        ));
        assert!(!match_json(
            &pattern,
            &json!({"status": "Rejected", "interval": 10})
        ));
        // Plain patterns keep the subset rule: arrays element by element at equal length.
        assert!(match_json(
            &json!({"a": [1, {"b": 2}]}),
            &json!({"a": [1, {"b": 2, "c": 3}]})
        ));
        assert!(!match_json(&json!({"a": [1]}), &json!({"a": [1, 2]})));
        // A variable operand is accepted before substitution and refused after it.
        let referenced = json!({"interval": {"$gte": "${min}"}});
        validate_match(&referenced, true).unwrap();
        assert!(
            validate_match(&referenced, false)
                .unwrap_err()
                .contains("`$gte` needs a number")
        );
        assert!(
            validate_match(&json!({"$exists": true}), true)
                .unwrap_err()
                .contains("only allowed as the value of an object key")
        );
        assert!(
            validate_match(&json!({"a": {"$bogus": 1}}), true)
                .unwrap_err()
                .contains("unknown match operator `$bogus`")
        );
    }

    #[test]
    fn contains_matches_distinct_elements_in_any_order() {
        let pattern = json!({"list": {"$contains": [{"a": 1}, {"a": 1, "b": 2}]}});
        // A greedy pass would give the first pattern the first element and fail.
        assert!(json_subset(
            &pattern,
            &json!({"list": [{"a": 1, "b": 2}, {"a": 1}, {"c": 3}]})
        ));
        // Two patterns cannot share one element.
        assert!(!json_subset(&pattern, &json!({"list": [{"a": 1, "b": 2}]})));
        assert!(!json_subset(
            &pattern,
            &json!({"list": [{"a": 1}, {"a": 1}]})
        ));
        assert!(!json_subset(&pattern, &json!({"list": {"a": 1}})));
        assert!(!json_subset(&pattern, &json!({})));
        // Operators inside the patterns.
        let typed = json!({"$contains": [{"v": {"$gt": 2}}, {"v": {"$lt": 0}}]});
        assert!(json_subset(&typed, &json!([{"v": 3}, {"v": 1}, {"v": -1}])));
        assert!(!json_subset(&typed, &json!([{"v": 3}, {"v": 1}])));
    }

    #[test]
    fn contains_finds_the_matching_through_a_long_augmenting_path() {
        // Pattern i matches elements i and i+1; the last pattern only the last element.
        let patterns: Vec<Value> = (0..8)
            .map(|i| json!({"$in": [i, i + 1]}))
            .chain([json!(8)])
            .collect();
        let items: Vec<Value> = (0..9).map(|i| json!(i)).collect();
        let reversed: Vec<Value> = items.iter().rev().cloned().collect();
        let pattern = json!({"$contains": patterns});
        assert!(json_subset(&pattern, &Value::Array(items)));
        assert!(json_subset(&pattern, &Value::Array(reversed)));
    }

    #[test]
    fn size_compares_the_length_of_an_array() {
        for (pattern, yes, no) in [
            (json!({"$size": 2}), json!([1, 2]), json!([1])),
            (json!({"$size": 0}), json!([]), json!({})),
            (
                json!({"$size": {"$lte": 4}}),
                json!([1, 2, 3, 4]),
                json!([1, 2, 3, 4, 5]),
            ),
            (json!({"$size": {"$gt": 0}}), json!([{}]), json!([])),
            (
                json!({"$size": {"$gte": 1, "$lt": 3}}),
                json!([1, 2]),
                json!([1, 2, 3]),
            ),
        ] {
            assert!(json_subset(&pattern, &yes), "{pattern} should match {yes}");
            assert!(
                !json_subset(&pattern, &no),
                "{pattern} should not match {no}"
            );
        }
    }

    #[test]
    fn every_needs_each_element_and_matches_an_empty_array() {
        let pattern = json!({"$every": {"idTokenInfo": {"$exists": true}}});
        assert!(json_subset(
            &pattern,
            &json!([{"idTokenInfo": {}}, {"idTokenInfo": 1}])
        ));
        assert!(json_subset(&pattern, &json!([])));
        assert!(!json_subset(&pattern, &json!([{"idTokenInfo": {}}, {}])));
        assert!(!json_subset(&pattern, &json!("x")));
        // Combined with `$size` for "not empty".
        let filled = json!({"$size": {"$gt": 0}, "$every": {"a": 1}});
        assert!(json_subset(&filled, &json!([{"a": 1}])));
        assert!(!json_subset(&filled, &json!([])));
    }

    #[test]
    fn or_takes_any_branch_and_may_test_presence() {
        let pattern = json!({"attributeType": {"$or": [{"$exists": false}, "Actual"]}});
        assert!(json_subset(&pattern, &json!({})));
        assert!(json_subset(&pattern, &json!({"attributeType": "Actual"})));
        assert!(!json_subset(&pattern, &json!({"attributeType": "Target"})));
        let values = json!({"$or": [{"$type": "string"}, {"$gt": 10}]});
        assert!(json_subset(&values, &json!("x")));
        assert!(json_subset(&values, &json!(11)));
        assert!(!json_subset(&values, &json!(10)));
        // `$exists` in a branch of an `$or` that is not an object-key value never matches.
        let top = json!({"$or": [{"$exists": true}, 1]});
        assert!(json_subset(&top, &json!(1)));
        assert!(!json_subset(&top, &json!(2)));
    }

    #[test]
    fn the_new_operators_are_checked_when_the_file_loads() {
        for (pattern, message) in [
            (
                json!({"$contains": []}),
                "`$contains` needs an array of 1 to 64 patterns",
            ),
            (
                json!({"$contains": {"a": 1}}),
                "`$contains` needs an array of 1 to 64 patterns",
            ),
            (
                json!({"$contains": vec![json!(1); 65]}),
                "`$contains` needs an array of 1 to 64 patterns",
            ),
            (
                json!({"$contains": [{"$bogus": 1}]}),
                "unknown match operator `$bogus`",
            ),
            (json!({"$size": -1}), "`$size` needs a non-negative integer"),
            (
                json!({"$size": 1.5}),
                "`$size` needs a non-negative integer",
            ),
            (json!({"$size": {}}), "`$size` needs a non-negative integer"),
            (
                json!({"$size": {"$ne": 1}}),
                "`$size` needs a non-negative integer",
            ),
            (
                json!({"$size": {"$lt": "4"}}),
                "`$size` needs a non-negative integer",
            ),
            (
                json!({"$every": {"a": {"$type": "text"}}}),
                "unknown `$type` `text`",
            ),
            (
                json!({"$or": [1]}),
                "`$or` needs an array of 2 to 16 patterns",
            ),
            (
                json!({"$or": vec![json!(1); 17]}),
                "`$or` needs an array of 2 to 16 patterns",
            ),
            (
                json!({"$or": [{"$exists": false}, 1]}),
                "`$exists` is only allowed as the value of an object key",
            ),
            // No variable operands for the four structural operators.
            (
                json!({"$contains": "${list}"}),
                "`$contains` needs an array",
            ),
            (
                json!({"$size": "${n}"}),
                "`$size` needs a non-negative integer",
            ),
            (json!({"$or": "${x}"}), "`$or` needs an array"),
        ] {
            let error = check(&pattern).expect_err(&pattern.to_string());
            assert!(error.contains(message), "{pattern}: {error}");
        }
        for pattern in [
            json!({"a": {"$or": [{"$exists": false}, "Actual"]}}),
            json!({"a": {"$contains": [{"b": "${x}"}], "$size": {"$lte": 4}}}),
            json!({"$every": {"a": {"$exists": true}}}),
            json!({"$size": 4}),
        ] {
            check(&pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"));
        }
        let error = check(&json!({"$bogus": 1})).unwrap_err();
        for op in ["$contains", "$size", "$every", "$or"] {
            assert!(error.contains(op), "{error}");
        }
    }
}
