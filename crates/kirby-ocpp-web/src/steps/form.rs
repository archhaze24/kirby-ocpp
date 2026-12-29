//! Turns the fields of a step form into the JSON object the API takes: an empty optional field
//! is left out, a boolean is `true` or `false`, a number is a JSON number and a choice is the
//! chosen text. Nothing is ever sent as JSON `null`.

use serde_json::{Map, Value};

use super::table::{Field, Kind, Proto, Step};

/// What a field of `step` starts with.
pub fn initial_values(step: &Step) -> Vec<String> {
    step.fields
        .iter()
        .map(|field| match field.kind {
            Kind::Choice(values) if field.default.is_empty() && field.required => {
                values.first().copied().unwrap_or_default().to_owned()
            }
            _ => field.default.to_owned(),
        })
        .collect()
}

/// `values` with the unit field (connector in 1.6, EVSE in 2.x) set to `unit`, when the step
/// has one and a unit is given. A blank selection cancels a master pass or
/// validates a VAT number for any EVSE. Neither action targets a free EVSE.
pub fn with_unit(
    step: &Step,
    proto: Proto,
    mut values: Vec<String>,
    unit: Option<u32>,
) -> Vec<String> {
    if matches!(step.name, "select_master_pass" | "validate_vat_number") {
        return values;
    }
    let Some(unit) = unit else {
        return values;
    };
    if let Some(value) = step
        .fields
        .iter()
        .position(|f| f.name == proto.unit_key())
        .and_then(|at| values.get_mut(at))
    {
        *value = unit.to_string();
    }
    values
}

/// Any JSON value. Text that is not JSON and does not start like an object, an array or a
/// string is taken as a plain string, so `hello` and `42` both work for a free `data` field;
/// the station's schema then decides whether the type fits.
pub fn json_value(text: &str) -> Result<Value, String> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        Err(e) if text.starts_with(['{', '[', '"']) => Err(format!("not valid JSON: {e}")),
        Err(_) => Ok(Value::String(text.to_owned())),
    }
}

/// A JSON object.
pub fn json_object(text: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("must be a JSON object, like {\"key\": \"value\"}".to_owned()),
        Err(e) => Err(format!("not valid JSON: {e}")),
    }
}

/// The JSON value of one field, `None` when it is left out, or what is wrong with the text.
pub fn field_value(field: &Field, raw: &str) -> Result<Option<Value>, String> {
    let text = raw.trim();
    if text.is_empty() {
        return if field.required {
            Err("is required".to_owned())
        } else {
            Ok(None)
        };
    }
    let value = match field.kind {
        Kind::Text => Value::String(text.to_owned()),
        Kind::Integer { min } => match text.parse::<u64>() {
            Ok(number) if number >= min => Value::from(number),
            _ => return Err(format!("must be a whole number, {min} or more")),
        },
        Kind::Decimal { positive } => match text.parse::<f64>() {
            Ok(n) if n.is_finite() && (!positive || n > 0.0) => Value::from(n),
            _ if positive => return Err("must be a positive number".to_owned()),
            _ => return Err("must be a finite number".to_owned()),
        },
        Kind::Seconds { positive } => match text.parse::<i64>() {
            Ok(n) if !positive || n > 0 => Value::from(n),
            _ if positive => return Err("must be a whole number, 1 or more".to_owned()),
            _ => return Err("must be a whole number of seconds".to_owned()),
        },
        Kind::Choice(values) => {
            if !values.contains(&text) {
                return Err("must be one of the listed values".to_owned());
            }
            Value::String(text.to_owned())
        }
        Kind::Value => json_value(text)?,
        Kind::Object => json_object(text)?,
        Kind::Bool => match text {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err("must be true or false".to_owned()),
        },
    };
    Ok(Some(value))
}

/// The step object of a form: `action` and one key per field that has a value. The error names
/// the first field that is wrong.
pub fn build_step(step: &Step, values: &[String]) -> Result<Value, String> {
    let mut object = Map::new();
    object.insert("action".to_owned(), Value::String(step.name.to_owned()));
    for (field, raw) in step.fields.iter().zip(values) {
        if let Some(value) = field_value(field, raw).map_err(|e| format!("{} {e}", field.label))? {
            object.insert(field.name.to_owned(), value);
        }
    }
    if step.name == "set_transaction_limit"
        && !["max_energy_wh", "max_time_s", "max_cost"]
            .iter()
            .any(|key| object.contains_key(*key))
    {
        return Err("Enter a maximum energy, time or cost.".to_owned());
    }
    Ok(Value::Object(object))
}

/// The step object of the raw JSON tab: a JSON object with a text `action`.
pub fn parse_raw(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Err(
            "Write a step as a JSON object, for example {\"action\": \"heartbeat\"}.".to_owned(),
        );
    }
    let value = json_object(text).map_err(|e| format!("The step {e}"))?;
    match value.get("action") {
        Some(Value::String(action)) if !action.is_empty() => Ok(value),
        _ => Err("The step needs an \"action\" with the name of a step.".to_owned()),
    }
}

/// How long the whole step may take, as the `timeout_ms` of the request, when the default of
/// 30 seconds is too short for it (`sleep`, `wait_for`).
pub fn request_timeout(step: &Value) -> Option<u64> {
    let own = match step.get("action").and_then(Value::as_str)? {
        "sleep" => step.get("ms").and_then(Value::as_u64)?,
        "wait_for" => step
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(5000),
        _ => return None,
    };
    let total = own.saturating_add(5000);
    (total > 30_000).then_some(total.min(86_400_000))
}

/// The label of a step run from the form, in words: its title and the unit it names
/// (`Plug in on connector 1`, `Present token on EVSE 2`), or the title alone.
pub fn run_label(title: &str, step: &Value, proto: Proto) -> String {
    if step.get("action").and_then(Value::as_str) == Some("select_master_pass") {
        return master_pass_label(step.get("evse").and_then(Value::as_u64));
    }
    match step.get(proto.unit_key()).and_then(Value::as_u64) {
        Some(n) => format!("{title} on {} {n}", proto.unit_word()),
        None => title.to_owned(),
    }
}

pub fn master_pass_label(evse: Option<u64>) -> String {
    match evse {
        None => "Cancel master pass".to_owned(),
        Some(0) => "Stop all transactions".to_owned(),
        Some(id) => format!("Stop transaction on EVSE {id}"),
    }
}

/// A short line naming a step: the action and its main arguments (`plug connector 1`).
pub fn describe(step: &Value) -> String {
    let Some(object) = step.as_object() else {
        return "step".to_owned();
    };
    let mut out = object
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("step")
        .to_owned();
    let mut shown = 0;
    for (key, value) in object {
        if key == "action" || key == "name" || shown == 3 {
            continue;
        }
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let text = if text.chars().count() > 24 {
            let head: String = text.chars().take(23).collect();
            format!("{head}…")
        } else {
            text
        };
        out.push(' ');
        out.push_str(key);
        out.push(' ');
        out.push_str(&text);
        shown += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::table::find;
    use super::*;

    #[test]
    fn a_run_from_the_form_names_its_unit() {
        assert_eq!(
            run_label(
                "Plug in",
                &json!({"action": "plug", "connector": 1}),
                Proto::V16
            ),
            "Plug in on connector 1"
        );
        assert_eq!(
            run_label(
                "Fault",
                &json!({"action": "fault", "evse": 2, "connector": 1}),
                Proto::V21
            ),
            "Fault on EVSE 2"
        );
        assert_eq!(
            run_label("Heartbeat", &json!({"action": "heartbeat"}), Proto::V201),
            "Heartbeat"
        );
    }

    fn step(proto: Proto, name: &str) -> &'static Step {
        find(proto, name).unwrap()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn the_unit_field_starts_on_the_given_unit() {
        let plug = step(Proto::V16, "plug");
        let values = with_unit(plug, Proto::V16, initial_values(plug), Some(2));
        let at = plug
            .fields
            .iter()
            .position(|f| f.name == "connector")
            .unwrap();
        assert_eq!(values[at], "2");
        // 2.x: the EVSE field, not a connector field.
        let plug = step(Proto::V21, "plug");
        let values = with_unit(plug, Proto::V21, initial_values(plug), Some(3));
        let at = plug.fields.iter().position(|f| f.name == "evse").unwrap();
        assert_eq!(values[at], "3");
        // No unit known: the table default stays; a step without a unit field is untouched.
        let plug = step(Proto::V16, "plug");
        assert_eq!(
            with_unit(plug, Proto::V16, initial_values(plug), None),
            initial_values(plug)
        );
        let heartbeat = step(Proto::V16, "heartbeat");
        assert_eq!(
            with_unit(heartbeat, Proto::V16, initial_values(heartbeat), Some(2)),
            initial_values(heartbeat)
        );
    }

    #[test]
    fn a_master_pass_requires_an_explicit_stop_target() {
        for proto in [Proto::V201, Proto::V21] {
            let select = step(proto, "select_master_pass");
            let defaults = with_unit(select, proto, initial_values(select), Some(2));
            let cancel = build_step(select, &defaults).unwrap();
            assert_eq!(cancel, json!({"action": "select_master_pass"}));
            assert_eq!(
                run_label(select.title, &cancel, proto),
                "Cancel master pass"
            );
            let all = build_step(select, &strings(&["0"])).unwrap();
            assert_eq!(all, json!({"action": "select_master_pass", "evse": 0}));
            assert_eq!(
                run_label(select.title, &all, proto),
                "Stop all transactions"
            );
            let one = build_step(select, &strings(&["3"])).unwrap();
            assert_eq!(
                run_label(select.title, &one, proto),
                "Stop transaction on EVSE 3"
            );
        }
    }

    #[test]
    fn transaction_limits_require_finite_numbers_and_allow_an_exceeded_limit() {
        let limit = step(Proto::V21, "set_transaction_limit");
        assert!(build_step(limit, &initial_values(limit)).is_err());
        for bad in ["null", "true", "1.5 kWh", "NaN", "1e999"] {
            assert!(build_step(limit, &strings(&["2", bad, "", ""])).is_err());
            assert!(build_step(limit, &strings(&["2", "", "", bad])).is_err());
        }
        assert!(build_step(limit, &strings(&["2", "", "2.5", ""])).is_err());
        assert_eq!(
            build_step(limit, &strings(&["2", "10.5", "-1", "0"])).unwrap(),
            json!({"action": "set_transaction_limit", "evse": 2, "max_energy_wh": 10.5,
                "max_time_s": -1, "max_cost": 0.0})
        );
    }

    #[test]
    fn payment_limits_accept_positive_fractions_and_vat_defaults_to_any_evse() {
        let url = step(Proto::V21, "web_payment_url");
        assert_eq!(
            build_step(url, &strings(&["1", "10.5", "", "0.75"])).unwrap(),
            json!({"action": "web_payment_url", "evse": 1, "max_energy_wh": 10.5, "max_cost": 0.75})
        );
        for bad in ["0", "-1", "false", "infinity"] {
            assert!(build_step(url, &strings(&["1", bad, "", ""])).is_err());
            assert!(build_step(url, &strings(&["1", "", "", bad])).is_err());
        }
        let vat = step(Proto::V21, "validate_vat_number");
        assert_eq!(
            with_unit(vat, Proto::V21, initial_values(vat), Some(2)),
            ["", ""]
        );
    }

    #[test]
    fn forms_start_with_the_defaults_of_the_table() {
        assert_eq!(initial_values(step(Proto::V16, "plug")), ["1"]);
        assert_eq!(
            initial_values(step(Proto::V16, "stop_tx")),
            ["1", "Local", ""]
        );
        assert_eq!(
            initial_values(step(Proto::V201, "start_tx")),
            ["1", "", "ISO14443"]
        );
        // A required choice without a default starts on its first value.
        assert_eq!(
            initial_values(step(Proto::V201, "charging_state"))[1],
            "Charging"
        );
    }

    #[test]
    fn a_1_6_token_step_uses_connector_and_id_tag() {
        let start = step(Proto::V16, "start_tx");
        assert_eq!(
            build_step(start, &strings(&["1", " TAG1 "])).unwrap(),
            json!({"action": "start_tx", "connector": 1, "id_tag": "TAG1"})
        );
    }

    #[test]
    fn a_2_x_token_step_uses_evse_id_token_and_type() {
        let start = step(Proto::V201, "start_tx");
        assert_eq!(
            build_step(start, &strings(&["2", "TAG1", "ISO14443"])).unwrap(),
            json!({"action": "start_tx", "evse": 2, "id_token": "TAG1", "type": "ISO14443"})
        );
    }

    #[test]
    fn empty_optional_fields_are_left_out_and_nothing_is_null() {
        let stop = step(Proto::V16, "stop_tx");
        let built = build_step(stop, &strings(&["1", "Local", ""])).unwrap();
        assert_eq!(
            built,
            json!({"action": "stop_tx", "connector": 1, "reason": "Local"})
        );
        let fault = step(Proto::V201, "fault");
        let built = build_step(fault, &strings(&["1", ""])).unwrap();
        assert_eq!(built, json!({"action": "fault", "evse": 1}));
        assert!(!built.to_string().contains("null"));
    }

    #[test]
    fn required_and_typed_fields_are_checked_with_the_label() {
        let plug = step(Proto::V16, "plug");
        assert_eq!(
            build_step(plug, &strings(&[""])).unwrap_err(),
            "Connector is required"
        );
        assert!(
            build_step(plug, &strings(&["0"]))
                .unwrap_err()
                .contains("1 or more")
        );
        assert!(build_step(plug, &strings(&["x"])).is_err());
        assert!(build_step(plug, &strings(&["-1"])).is_err());
        let raw = step(Proto::V16, "send_raw");
        assert!(build_step(raw, &strings(&["Heartbeat", "[1]", "true"])).is_err());
        assert!(build_step(raw, &strings(&["Heartbeat", "{oops", "true"])).is_err());
        let built = build_step(raw, &strings(&["Heartbeat", "{}", "false"])).unwrap();
        assert_eq!(
            built,
            json!({"action": "send_raw", "call": "Heartbeat", "payload": {}, "validate": false})
        );
    }

    #[test]
    fn free_values_are_json_or_plain_text() {
        let set = step(Proto::V201, "set_variable");
        let by_name =
            build_step(set, &strings(&["OCPPCommCtrlr", "HeartbeatInterval", "30"])).unwrap();
        assert_eq!(by_name["component"], "OCPPCommCtrlr");
        assert_eq!(by_name["value"], "30");
        let by_object = build_step(
            set,
            &strings(&["{\"name\": \"EVSE\", \"evse\": 1}", "Power", "7"]),
        )
        .unwrap();
        assert_eq!(by_object["component"], json!({"name": "EVSE", "evse": 1}));
        assert!(build_step(set, &strings(&["{broken", "Power", "7"])).is_err());
        assert_eq!(json_value("42").unwrap(), json!(42));
        assert_eq!(json_value("hello").unwrap(), json!("hello"));
        assert!(json_value("\"open").is_err());
    }

    #[test]
    fn a_choice_must_come_from_the_set() {
        let status = step(Proto::V16, "status");
        assert!(build_step(status, &strings(&["1", "Charging"])).is_ok());
        assert!(build_step(status, &strings(&["1", "Sleeping"])).is_err());
    }

    #[test]
    fn the_raw_tab_needs_an_object_with_an_action() {
        assert_eq!(
            parse_raw("{\"action\": \"heartbeat\"}").unwrap(),
            json!({"action": "heartbeat"})
        );
        for bad in [
            "",
            "  ",
            "[1]",
            "{",
            "{}",
            "{\"action\": 3}",
            "{\"action\": \"\"}",
        ] {
            assert!(parse_raw(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn long_waits_raise_the_request_timeout() {
        assert_eq!(
            request_timeout(&json!({"action": "plug", "connector": 1})),
            None
        );
        assert_eq!(
            request_timeout(&json!({"action": "sleep", "ms": 1000})),
            None
        );
        assert_eq!(
            request_timeout(&json!({"action": "sleep", "ms": 60000})),
            Some(65_000)
        );
        assert_eq!(
            request_timeout(&json!({"action": "wait_for", "timeout_ms": 120_000, "condition": {}})),
            Some(125_000)
        );
        assert_eq!(
            request_timeout(&json!({"action": "wait_for", "condition": {}})),
            None
        );
        assert_eq!(
            request_timeout(&json!({"action": "sleep", "ms": 86_400_000})),
            Some(86_400_000)
        );
    }

    #[test]
    fn a_step_is_described_by_its_action_and_arguments() {
        assert_eq!(
            describe(&json!({"action": "plug", "connector": 1})),
            "plug connector 1"
        );
        assert_eq!(describe(&json!({"action": "heartbeat"})), "heartbeat");
        let long = describe(&json!({"action": "send_raw", "call": "x".repeat(40)}));
        assert!(long.ends_with('…'));
    }
}
