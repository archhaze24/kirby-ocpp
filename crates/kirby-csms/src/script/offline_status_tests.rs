use std::path::Path;

use serde_json::json;

use super::{Action, Script, match_json, vars};

#[test]
fn offline_status_needs_both_settings_acknowledged_in_any_order() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/station");
    let start = json!({
        "component": {"name": "TxCtrlr"}, "variable": {"name": "TxStartPoint"},
        "attributeStatus": "Accepted"
    });
    let threshold = json!({
        "component": {"name": "OCPPCommCtrlr"}, "variable": {"name": "OfflineThreshold"},
        "attributeStatus": "Accepted"
    });
    for edition in ["v201", "v21"] {
        for case in ["TC_B_51_CS", "TC_B_52_CS"] {
            let path = root.join(format!("{edition}/manual/{case}.toml"));
            let script = Script::load(&path).unwrap();
            for step in script.steps.iter().chain(&script.cleanup) {
                if let Action::Call {
                    call,
                    expect_payload,
                    ..
                } = &step.action
                    && call == "SetVariables"
                {
                    let accepts = |second| {
                        match_json(
                            expect_payload.as_ref().unwrap(),
                            &json!({"setVariableResult": [start, second]}),
                        )
                    };
                    assert!(accepts(&threshold), "{edition}/{case} {:?}", step.name);
                    assert!(!accepts(&start), "{edition}/{case} {:?}", step.name);
                }
            }
        }
    }
}

#[test]
fn offline_status_restores_settings_when_get_variables_returns_results_in_reverse() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/station");
    for edition in ["v201", "v21"] {
        for case in ["TC_B_51_CS", "TC_B_52_CS"] {
            let path = root.join(format!("{edition}/manual/{case}.toml"));
            let mut script = Script::load(&path).unwrap();
            for step in &script.steps {
                let Action::Call {
                    call,
                    payload,
                    expect_payload,
                    capture,
                    ..
                } = &step.action
                else {
                    continue;
                };
                if call != "GetVariables" {
                    continue;
                }
                let mut results = payload["getVariableData"].as_array().unwrap().clone();
                results.reverse();
                for row in &mut results {
                    row["attributeStatus"] = json!("Accepted");
                    row["attributeValue"] = match row["variable"]["name"].as_str().unwrap() {
                        "OfflineThreshold" => json!("75"),
                        "TxStartPoint" => json!("EVConnected"),
                        other => panic!("unexpected variable {other}"),
                    };
                }
                let reply = json!({"getVariableResult": results});
                assert!(
                    match_json(expect_payload.as_ref().unwrap(), &reply),
                    "{edition}/{case} rejected {reply}"
                );
                for (name, pointer) in capture {
                    let value = vars::capture(&reply, pointer).unwrap();
                    script.vars.insert(name, value).unwrap();
                }
            }
            let mut restored = json!({});
            for step in &script.cleanup {
                if let Action::Call { call, payload, .. } = &step.action
                    && call == "SetVariables"
                {
                    let payload = vars::substitute(payload, &script.vars).unwrap();
                    for row in payload["setVariableData"].as_array().unwrap() {
                        restored[row["variable"]["name"].as_str().unwrap()] =
                            row["attributeValue"].clone();
                    }
                }
            }
            assert_eq!(
                restored,
                json!({"OfflineThreshold": "75", "TxStartPoint": "EVConnected"}),
                "{edition}/{case}"
            );
        }
    }
}
