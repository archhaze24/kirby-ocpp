//! Turns the form fields of an action (`GET /v1/actions`) into a request payload, with the same
//! rules as the terminal UI: a dotted name is a key of a nested object, an empty optional field
//! is left out, a boolean is sent as `true` or `false`, and the other types as their JSON type.

use serde_json::{Map, Value};

use crate::api::FieldSpec;

/// The "leave it out" choice of an optional select.
pub const ANY: &str = "";

/// Whether `text` has the shape of an RFC 3339 time (`2026-01-31T12:00:00Z`, fraction and
/// offset allowed).
pub fn is_rfc3339(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    let at = |i: usize, c: u8| bytes.get(i) == Some(&c);
    let number =
        |from: usize, len: usize| -> Option<u32> { text.get(from..from + len)?.parse().ok() };
    let date_ok = (0..4).all(digit)
        && at(4, b'-')
        && (5..7).all(digit)
        && at(7, b'-')
        && (8..10).all(digit)
        && matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        && (11..13).all(digit)
        && at(13, b':')
        && (14..16).all(digit)
        && at(16, b':')
        && (17..19).all(digit);
    if !date_ok {
        return false;
    }
    let in_range = number(5, 2).is_some_and(|m| (1..=12).contains(&m))
        && number(8, 2).is_some_and(|d| (1..=31).contains(&d))
        && number(11, 2).is_some_and(|h| h < 24)
        && number(14, 2).is_some_and(|m| m < 60)
        && number(17, 2).is_some_and(|s| s <= 60);
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        rest = &fraction[digits..];
    }
    let offset_ok = matches!(rest, "Z" | "z")
        || (rest.len() == 6
            && matches!(rest.as_bytes()[0], b'+' | b'-')
            && rest.as_bytes()[3] == b':'
            && rest[1..3].chars().all(|c| c.is_ascii_digit())
            && rest[4..].chars().all(|c| c.is_ascii_digit()));
    in_range && offset_ok
}

/// Any JSON value. Text that is not JSON and does not start like an object, an array or a
/// string is taken as a plain string, so `hello` and `42` both work for a free `data` field;
/// the station's schema then decides whether the type fits.
pub fn json_value(text: &str) -> Result<Value, String> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        Err(e) if text.starts_with(['{', '[', '"']) => Err(format!("invalid JSON: {e}")),
        Err(_) => Ok(Value::String(text.to_owned())),
    }
}

/// A JSON object; empty text is `{}`.
pub fn json_object(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("the payload must be a JSON object".to_owned()),
        Err(e) => Err(format!("invalid JSON: {e}")),
    }
}

/// The JSON value of one field, `None` when it is left out, or why the text is not valid.
/// `normalize_time` turns a valid time into UTC whole seconds (the browser does it; tests pass
/// the identity).
pub fn field_value(
    spec: &FieldSpec,
    raw: &str,
    normalize_time: &dyn Fn(&str) -> String,
) -> Result<Option<Value>, String> {
    let text = raw.trim();
    if text.is_empty() {
        return if spec.needed() {
            Err("required".to_owned())
        } else {
            Ok(None)
        };
    }
    let value = match spec.ty.as_str() {
        "boolean" => Value::Bool(text == "true"),
        "integer" => {
            let min = spec.min.unwrap_or(0);
            match text.parse::<i32>() {
                Ok(number) if number >= min => Value::from(number),
                _ => return Err(format!("a whole number from {min} to {}", i32::MAX)),
            }
        }
        "json" => json_value(text)?,
        "timestamp" => {
            if !is_rfc3339(text) {
                return Err("a time like 2026-01-31T12:00:00Z".to_owned());
            }
            Value::String(normalize_time(text))
        }
        "pem" => {
            if !text.contains("-----BEGIN ") {
                return Err("a PEM block (-----BEGIN ...)".to_owned());
            }
            Value::String(text.to_owned())
        }
        _ => Value::String(text.to_owned()),
    };
    Ok(Some(value))
}

/// Sets `value` at the dotted `path` of `object`, creating the objects on the way.
pub fn insert_path(object: &mut Map<String, Value>, path: &str, value: Value) {
    match path.split_once('.') {
        None => {
            object.insert(path.to_owned(), value);
        }
        Some((head, rest)) => {
            let child = object
                .entry(head.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(inner) = child {
                insert_path(inner, rest, value);
            }
        }
    }
}

/// One entry of the picker of running transactions: `977a07ed…90ab · EVSE 1 / connector 1 ·
/// TAG1`; the token is left out when it is not known.
pub fn transaction_label(
    id: &str,
    evse: Option<u32>,
    connector: Option<u32>,
    token: Option<&str>,
) -> String {
    let mut label = format!(
        "{} · {}",
        crate::ui::short_id(&crate::util::clean(id)),
        crate::ui::place(evse, connector)
    );
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        label.push_str(" · ");
        label.push_str(&crate::util::clean(token));
    }
    label
}

/// The menu groups of `GET /v1/actions` in list order (most used first) with their headings:
/// the two of OCPP 1.6, then the functional blocks of 2.x.
const GROUPS: &[(&str, &str)] = &[
    ("core", "Core"),
    ("remote_control", "Remote control"),
    ("provisioning", "Provisioning"),
    ("smart_charging", "Smart charging"),
    ("reservation", "Reservation"),
    ("authorization", "Authorization"),
    ("tariff_and_cost", "Tariffs and cost"),
    ("security", "Security"),
    ("firmware", "Firmware"),
    ("diagnostics", "Diagnostics"),
    ("display", "Display messages"),
    ("data_transfer", "Data transfer"),
    ("bidirectional", "Bidirectional power"),
    ("der_control", "DER control"),
    ("battery_swap", "Battery swap"),
];

/// Where the group `name` goes in the list: unknown groups after the known ones.
pub fn group_rank(name: &str) -> usize {
    GROUPS
        .iter()
        .position(|(group, _)| *group == name)
        .unwrap_or(GROUPS.len())
}

/// The heading of the group `name`; an unknown one reads as its words (`new_block` is "New
/// block").
pub fn group_title(name: &str) -> String {
    GROUPS.iter().find(|(group, _)| *group == name).map_or_else(
        || crate::ui::sentence_case(&name.replace('_', " ")),
        |(_, title)| (*title).to_owned(),
    )
}

/// The fields of `entries` that apply to what the form holds: a field with a condition
/// (`when`, such as a `SetDERControl` control object) only while its condition holds.
pub fn applying(entries: &[(FieldSpec, String)]) -> Vec<&(FieldSpec, String)> {
    let value_of = |name: &str| {
        entries
            .iter()
            .find(|(spec, _)| spec.name == name)
            .map(|(_, value)| value.clone())
    };
    entries
        .iter()
        .filter(|(spec, _)| spec.applies(value_of))
        .collect()
}

/// The payload of a form: one entry per value of a field that applies, nested by dotted
/// names.
pub fn build_payload(
    entries: &[(FieldSpec, String)],
    normalize_time: &dyn Fn(&str) -> String,
) -> Result<Value, String> {
    let mut root = Map::new();
    for (spec, raw) in applying(entries) {
        if let Some(value) =
            field_value(spec, raw, normalize_time).map_err(|e| format!("{}: {e}", spec.label))?
        {
            insert_path(&mut root, &spec.name, value);
        }
    }
    Ok(Value::Object(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(name: &str, ty: &str, required: bool) -> FieldSpec {
        FieldSpec {
            name: name.to_owned(),
            label: name.to_owned(),
            ty: ty.to_owned(),
            required,
            ..FieldSpec::default()
        }
    }

    fn same(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn times_follow_rfc3339() {
        for good in [
            "2026-01-31T12:00:00Z",
            "2026-01-31T12:00:00.123Z",
            "2026-01-31T12:00:00+02:00",
            "2026-01-31t12:00:00z",
        ] {
            assert!(is_rfc3339(good), "{good}");
        }
        for bad in [
            "",
            "2026-01-31",
            "2026-13-31T12:00:00Z",
            "2026-01-31T25:00:00Z",
            "2026-01-31T12:00:00",
            "2026-01-31T12:00:00.Z",
            "2026-01-31T12:00:00+0200",
        ] {
            assert!(!is_rfc3339(bad), "{bad}");
        }
    }

    #[test]
    fn dotted_names_nest_and_empty_optionals_are_left_out() {
        let entries = vec![
            (
                spec("log.remoteLocation", "text", true),
                "https://x".to_owned(),
            ),
            (
                spec("log.oldestTimestamp", "timestamp", false),
                String::new(),
            ),
            (spec("retries", "integer", false), "3".to_owned()),
            (spec("flag", "boolean", true), "true".to_owned()),
        ];
        let payload = build_payload(&entries, &same).unwrap();
        assert_eq!(
            payload,
            json!({"log": {"remoteLocation": "https://x"}, "retries": 3, "flag": true})
        );
    }

    #[test]
    fn integer_fields_respect_the_advertised_minimum() {
        let mut signal: FieldSpec = serde_json::from_value(json!({
            "name": "signal", "type": "integer", "required": true, "min": i32::MIN
        }))
        .unwrap();
        for number in [i32::MIN, -1, 0, i32::MAX] {
            assert_eq!(
                build_payload(&[(signal.clone(), number.to_string())], &same),
                Ok(json!({"signal": number}))
            );
        }
        for bad in ["-2147483649", "2147483648", "-1.5"] {
            assert!(field_value(&signal, bad, &same).is_err());
        }
        signal = serde_json::from_value(json!({"type": "integer", "min": 1})).unwrap();
        assert!(field_value(&signal, "0", &same).is_err());
        assert!(field_value(&signal, "1", &same).is_ok());
        for field in [
            json!({"type": "integer"}),
            json!({"type": "integer", "min": null}),
        ] {
            let old = serde_json::from_value(field).unwrap();
            assert!(field_value(&old, "-1", &same).is_err());
            assert!(field_value(&old, "0", &same).is_ok());
        }
    }

    #[test]
    fn required_and_typed_fields_are_checked() {
        assert_eq!(
            field_value(&spec("a", "text", true), "  ", &same),
            Err("required".to_owned())
        );
        assert!(field_value(&spec("a", "integer", false), "-1", &same).is_err());
        assert!(field_value(&spec("a", "integer", false), "x", &same).is_err());
        assert!(field_value(&spec("a", "json", false), "{oops", &same).is_err());
        assert_eq!(
            field_value(&spec("a", "json", false), "hello", &same),
            Ok(Some(json!("hello")))
        );
        assert!(field_value(&spec("a", "pem", false), "nope", &same).is_err());
    }

    #[test]
    fn the_transaction_picker_names_place_and_token() {
        assert_eq!(
            transaction_label(
                "977a07ed-709c-4c9b-9a01-1234567890ab",
                Some(1),
                Some(1),
                Some("TAG1")
            ),
            "977a07ed…90ab · EVSE 1 / connector 1 · TAG1"
        );
        assert_eq!(
            transaction_label("42", None, Some(2), None),
            "42 · Connector 2"
        );
        assert_eq!(transaction_label("42", None, None, Some("")), "42 · -");
    }

    fn only_when(mut field: FieldSpec, on: &str, values: &[&str]) -> FieldSpec {
        field.when = Some(crate::api::Condition {
            field: on.to_owned(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
        });
        field
    }

    /// A field with a condition (a `SetDERControl` control object) is sent, and required, only
    /// while its condition holds; the others are left out whatever they hold.
    #[test]
    fn conditional_fields_apply_only_while_their_condition_holds() {
        let entries = |kind: &str, droop: &str, curve: &str| {
            vec![
                (spec("controlType", "choice", true), kind.to_owned()),
                (
                    only_when(
                        spec("freqDroop", "json", true),
                        "controlType",
                        &["FreqDroop"],
                    ),
                    droop.to_owned(),
                ),
                (
                    only_when(
                        spec("curve", "json", true),
                        "controlType",
                        &["VoltVar", "WattPF"],
                    ),
                    curve.to_owned(),
                ),
            ]
        };
        let payload = build_payload(
            &entries("FreqDroop", "{\"priority\":1}", "{\"x\":1}"),
            &same,
        );
        assert_eq!(
            payload.unwrap(),
            json!({"controlType": "FreqDroop", "freqDroop": {"priority": 1}})
        );
        let payload = build_payload(&entries("VoltVar", "{\"priority\":1}", "{\"x\":1}"), &same);
        assert_eq!(
            payload.unwrap(),
            json!({"controlType": "VoltVar", "curve": {"x": 1}})
        );
        // While it applies, an empty conditional field is required.
        assert_eq!(
            build_payload(&entries("WattPF", "", " "), &same),
            Err("curve: required".to_owned())
        );
        let volt_var = entries("VoltVar", "", "");
        let shown: Vec<&str> = applying(&volt_var)
            .iter()
            .map(|(spec, _)| spec.name.as_str())
            .collect();
        assert_eq!(shown, ["controlType", "curve"]);
    }

    /// One key with a field per condition (`TriggerMessage`): the required, prefilled EVSE of
    /// `StatusNotification` and the optional one of the other messages.
    #[test]
    fn a_key_can_have_a_required_and_an_optional_conditional_field() {
        let entries = |message: &str, other_evse: &str| {
            vec![
                (spec("requestedMessage", "choice", true), message.to_owned()),
                (
                    only_when(
                        spec("evse.id", "integer", true),
                        "requestedMessage",
                        &["StatusNotification"],
                    ),
                    "1".to_owned(),
                ),
                (
                    only_when(
                        spec("evse.id", "integer", false),
                        "requestedMessage",
                        &["MeterValues", "TransactionEvent"],
                    ),
                    other_evse.to_owned(),
                ),
            ]
        };
        assert_eq!(
            build_payload(&entries("StatusNotification", "7"), &same),
            Ok(json!({"requestedMessage": "StatusNotification", "evse": {"id": 1}}))
        );
        assert_eq!(
            build_payload(&entries("TransactionEvent", ""), &same),
            Ok(json!({"requestedMessage": "TransactionEvent"}))
        );
        assert_eq!(
            build_payload(&entries("MeterValues", "2"), &same),
            Ok(json!({"requestedMessage": "MeterValues", "evse": {"id": 2}}))
        );
    }

    #[test]
    fn groups_have_headings_and_a_fixed_order() {
        assert_eq!(group_title("core"), "Core");
        assert_eq!(group_title("tariff_and_cost"), "Tariffs and cost");
        assert_eq!(group_title("der_control"), "DER control");
        assert_eq!(group_title("new_block"), "New block");
        assert!(group_rank("remote_control") < group_rank("diagnostics"));
        assert!(group_rank("core") < group_rank("security"));
        assert_eq!(group_rank("new_block"), group_rank("other_block"));
        assert!(group_rank("battery_swap") < group_rank("new_block"));
    }

    #[test]
    fn typed_defaults_read_as_text() {
        let mut field = spec("duration", "integer", true);
        field.default = Some(json!(3600));
        assert_eq!(field.default_text().as_deref(), Some("3600"));
        field.default = Some(json!(true));
        assert_eq!(field.default_text().as_deref(), Some("true"));
        field.default = Some(json!("OnIdle"));
        assert_eq!(field.default_text().as_deref(), Some("OnIdle"));
        field.default = Some(json!({"id": 1}));
        assert_eq!(field.default_text().as_deref(), Some("{\"id\":1}"));
        field.default = Some(Value::Null);
        assert_eq!(field.default_text(), None);
    }

    #[test]
    fn raw_payload_is_an_object_and_empty_is_empty_object() {
        assert_eq!(json_object("").unwrap(), json!({}));
        assert_eq!(json_object("{\"a\":1}").unwrap(), json!({"a": 1}));
        assert!(json_object("[1]").is_err());
        assert!(json_object("{").is_err());
    }
}
