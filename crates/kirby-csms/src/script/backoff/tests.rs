use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsConfig, CsmsHandle, CsmsServer, Frame, SubprotocolPolicy};
use kirby_ocpp_core::scenario::StepStatus;
use kirby_ocpp_core::station::ConnectionState;
use kirby_ocpp_core::{Command2, Snapshot2, Station2, StationConfig, SystemClock};
use serde_json::{Value, json};

use super::Evidence;
use crate::script::{Action, Script, StepInteger, match_json, run};

const STATION: &str = "CP-1";
const MINIMUM: &str = "RetryBackOffWaitMinimum";

fn script(edition: &str) -> Script {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../conformance/station/{edition}/TC_B_57_CS.toml"
    ));
    Script::load(&path).unwrap()
}

#[test]
fn backoff_requires_an_id_and_room_for_both_reconnects_and_the_retry() {
    let parse = |station: &str, minimum: u64, wait: u64| {
        Script::from_toml(&format!(
            r#"
name = "reconnect"
[[steps]]
action = "check_backoff"
station = "{station}"
minimum_s = {minimum}
timeout_ms = {wait}
"#
        ))
    };
    assert!(parse("", 1, 5000).is_err());
    assert!(parse("CP", 0, 5000).is_err());
    assert!(parse("CP", 1, 4000).is_err());
    assert!(parse("CP", 1, 5000).is_ok());
}

#[test]
fn backoff_uses_the_configured_minimum_without_writing_it() {
    for edition in ["v201", "v21"] {
        let script = script(edition);
        for step in script.steps.iter().chain(&script.cleanup) {
            if let Action::Call { call, payload, .. } = &step.action
                && call == "SetVariables"
            {
                for row in payload["setVariableData"].as_array().unwrap() {
                    // A write would override a launch delay rounded up by GetVariables.
                    assert_ne!(row["variable"]["name"], MINIMUM);
                }
            }
        }
        let minimum = script
            .steps
            .iter()
            .find_map(|step| match &step.action {
                Action::Call {
                    call,
                    expect_payload,
                    capture,
                    ..
                } if call == "GetVariables" && capture.contains_key("minimum") => {
                    expect_payload.as_ref()
                }
                _ => None,
            })
            .unwrap();
        for (text, accepted) in [
            ("0", false),
            ("1", true),
            ("1.5", false),
            ("29", true),
            ("30", false),
        ] {
            let result = json!({"getVariableResult": [{
                "component": {"name": "OCPPCommCtrlr"}, "variable": {"name": MINIMUM},
                "attributeStatus": "Accepted", "attributeValue": text
            }]});
            assert_eq!(match_json(minimum, &result), accepted, "{edition}: {text}");
        }
        assert!(script.steps.iter().any(|step| {
            matches!(&step.action, Action::CheckBackoff {
                minimum_s: StepInteger::Var(key),
                timeout_ms: 120_000,
                ..
            } if key == "minimum")
        }));
    }
}

#[test]
fn backoff_must_reset_after_a_successful_reconnect() {
    let mut evidence = Evidence::default();
    let minimum = Duration::from_secs(1);
    for ms in [1_000, 1_050, 1_999] {
        evidence
            .check_initial("reconnect", Duration::from_millis(ms), minimum)
            .unwrap();
    }
    for ms in [999, 2_000, 4_000] {
        assert!(
            evidence
                .check_initial("reconnect", Duration::from_millis(ms), minimum)
                .is_err()
        );
        assert_eq!(evidence.actual, Some(format!("{ms} ms")));
    }
    assert_eq!(
        evidence.expected,
        Some(json!({"minimum_ms": 1_000, "below_ms": 2_000}))
    );
}

#[test]
fn backoff_after_a_refusal_must_double_the_larger_whole_second_delay() {
    let mut evidence = Evidence::default();
    let ms = Duration::from_millis;
    evidence
        .check_retry(ms(1_050), ms(1_999), ms(2_000))
        .unwrap();
    for (first, second) in [(1_050, 4_000), (4_000, 1_050)] {
        assert!(
            evidence
                .check_retry(ms(first), ms(second), ms(2_200))
                .is_err()
        );
        assert_eq!(evidence.expected, Some(json!({"minimum_ms": 8_000})));
        assert_eq!(evidence.actual.as_deref(), Some("2200 ms"));
    }
}

async fn settings(csms: &CsmsHandle) -> Value {
    let variables = [
        "NetworkProfileConnectionAttempts",
        "RetryBackOffRepeatTimes",
        "RetryBackOffRandomRange",
        MINIMUM,
    ]
    .map(|name| json!({"component":{"name":"OCPPCommCtrlr"}, "variable":{"name":name}}));
    let response = csms
        .call(
            STATION,
            "GetVariables",
            json!({"getVariableData": variables}),
        )
        .await
        .unwrap();
    let Frame::CallResult { payload, .. } = response else {
        panic!("{response:?}")
    };
    payload
}

#[tokio::test]
async fn backoff_timeout_during_a_refusal_restores_the_original_settings() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let script = script("v201");
        let mut listener = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        listener.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
        let csms = CsmsServer::start(listener).await.unwrap();
        let mut config = StationConfig::new(csms.url())
            .with_charge_point_id(STATION)
            .without_persistence();
        config.protocol = script.protocol;
        script
            .protocol
            .token()
            .clone_into(&mut config.ws_subprotocol);
        let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
        station.connect().await.unwrap();
        let mut snapshots = station.watch_snapshot();
        snapshots.wait_for(Snapshot2::booted).await.unwrap();
        station
            .send(Command2::SetVariable {
                component: serde_json::from_value(json!({"name":"OCPPCommCtrlr"})).unwrap(),
                variable: serde_json::from_value(json!({"name":"RetryBackOffRandomRange"}))
                    .unwrap(),
                value: "7".to_owned(),
            })
            .await
            .unwrap();
        let before = settings(&csms).await;

        // The two initial waits take one second each. Expire the script while the
        // station waits two more seconds after the HTTP 503.
        let deadline = Instant::now() + Duration::from_secs(3);
        let refused = async {
            snapshots
                .wait_for(|s| matches!(s.connection, ConnectionState::Backoff { attempt: 2 }))
                .await
                .unwrap();
        };
        let (report, ()) = tokio::join!(run(&script, &csms, csms.subscribe(), deadline), refused);
        let (main, cleanup) = report.steps.split_at(script.steps.len());
        assert!(!report.passed);
        assert_eq!(
            main.last().unwrap().status,
            StepStatus::Failed("the script --timeout was reached".to_owned())
        );
        for step in cleanup {
            assert_eq!(step.status, StepStatus::Passed, "{}", step.name);
        }
        assert_eq!(settings(&csms).await, before);
        station.shutdown().await.unwrap();
        task.await.unwrap();
        csms.shutdown().await;
    })
    .await
    .unwrap();
}
