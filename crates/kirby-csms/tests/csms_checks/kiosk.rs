//! OCPP 2.1 remote starts from a simulated payment kiosk.

use chrono::DateTime;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Action, Scenario, ScenarioReport, StepStatus};
use serde_json::{Value, json};

use super::{Csms, checks_dir, limits::event, run_for_station, station_id};

const CENTRAL: &str = "TC_C_125_CSMS";
const LOCAL: &str = "TC_C_126_CSMS";

/// One reply each for Started, LimitSet and Ended. Only the CSMS with a
/// central tariff computes a price, at EUR 0.25 per kWh including tax.
fn replies(case: &str) -> Option<[Value; 3]> {
    let started = json!({
        "idTokenInfo": {"status": "Accepted"},
        "transactionLimit": {"maxCost": 25}
    });
    match case {
        CENTRAL => Some([started, json!({"totalCost": 0}), json!({"totalCost": 1.25})]),
        LOCAL => Some([started, json!({}), json!({})]),
        _ => None,
    }
}

pub(super) fn configure(csms: &Csms, id: &str, scenario: &Scenario) {
    if let Some(replies) = replies(&scenario.name) {
        for reply in &replies {
            event(csms, id, reply);
        }
    }
}

fn load(case: &str) -> Scenario {
    Scenario::load(&checks_dir("v21/manual").join(format!("{case}.toml"))).unwrap()
}

fn remote_start(scenario: &mut Scenario, wait_ms: u64) -> &mut Value {
    for step in &mut scenario.steps {
        if let Action::ManualAction {
            example: Some(example),
            timeout_ms,
            call,
            ..
        } = &mut step.action
        {
            assert_eq!(call, "RequestStartTransaction");
            *timeout_ms = wait_ms;
            return example;
        }
    }
    panic!("missing kiosk remote start");
}

fn fails_at(report: &ScenarioReport, name: &str) {
    let failure = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)));
    assert_eq!(failure.map(|s| s.name.as_str()), Some(name), "{report:#?}");
}

fn check_central(started: &Value, ended: &Value) {
    for (event, context, wh) in [
        (started, "Transaction.Begin", 10000),
        (ended, "Transaction.End", 15000),
    ] {
        assert!(event.get("costDetails").is_none());
        let meter = &event["meterValue"][0];
        assert_eq!(meter["timestamp"], event["timestamp"]);
        let reading = &meter["sampledValue"][0];
        assert_eq!(reading["context"], context);
        assert_eq!(reading["measurand"], "Energy.Active.Import.Register");
        assert_eq!(reading["unitOfMeasure"], json!({"unit": "Wh"}));
        assert_eq!(reading["value"], wh);
    }
}

fn check_local(ended: &Value) {
    let details = &ended["costDetails"];
    assert!(details.get("chargingPeriods").is_none());
    assert_eq!(
        details["totalUsage"],
        json!({"energy": 123, "chargingTime": 5, "idleTime": 0})
    );
    let cost = &details["totalCost"];
    assert_eq!(cost["currency"], "EUR");
    assert_eq!(cost["typeOfCost"], "NormalCost");
    assert_eq!(cost["total"], json!({"exclTax": 15.0, "inclTax": 18.15}));
    assert_eq!(
        cost["fixed"],
        json!({"exclTax": 15.0, "inclTax": 18.15, "taxRates": [{"type": "MyTax", "tax": 21}]})
    );
}

fn check_exchange(frames: &[Value], case: &str) {
    let mut replies = replies(case).unwrap().into_iter();
    for frame in frames {
        let expected = match frame["action"].as_str() {
            Some("RequestStartTransaction") => json!({"status": "Accepted"}),
            Some("TransactionEvent") => replies.next().expect("three events"),
            Some("Authorize" | "NotifySettlement") => panic!("unexpected kiosk call: {frame}"),
            _ => continue,
        };
        let answer = frames
            .iter()
            .find(|f| {
                f["kind"] == "result"
                    && f["direction"] != frame["direction"]
                    && f["id"] == frame["id"]
            })
            .expect("matching CALLRESULT");
        assert_eq!(answer["payload"], expected);
    }
    assert!(replies.next().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kiosk_events_preserve_the_remote_start_and_the_payment_details() {
    let (csms, addr) = Csms::start(&[]);
    for case in [CENTRAL, LOCAL] {
        let mut scenario = load(case);
        let id = station_id();
        configure(&csms, &id, &scenario);
        // The CLI parses numeric --var values as numbers. OCPP IDs stay strings.
        if case == LOCAL {
            scenario.vars.insert("psp_ref", json!(8245)).unwrap();
            scenario.vars.insert("card_last4", json!(1234)).unwrap();
            scenario.vars.insert("transaction_id", json!(689)).unwrap();
        }
        // A CSMS can choose its own ID and include extra details before the card suffix.
        let example = remote_start(&mut scenario, 5000);
        example["remoteStartId"] = json!(832);
        example["idToken"]["additionalInfo"]
            .as_array_mut()
            .unwrap()
            .insert(
                0,
                json!({"type": "PaymentBrand", "additionalIdToken": "Test"}),
            );
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());

        let history = csms.command(json!({"cmd": "history", "station": id}));
        let frames = history["frames"].as_array().unwrap();
        check_exchange(frames, case);
        let calls: Vec<_> = frames
            .iter()
            .filter(|f| {
                matches!(
                    f["action"].as_str(),
                    Some("RequestStartTransaction" | "TransactionEvent")
                )
            })
            .collect();
        let [remote, start, update, end] = calls.as_slice() else {
            panic!("unexpected kiosk calls: {calls:#?}");
        };
        assert_eq!(remote["action"], "RequestStartTransaction");
        let token = &remote["payload"]["idToken"];
        assert_eq!(token["type"], "DirectPayment");
        let last4 = if case == LOCAL { "1234" } else { "0042" };
        assert_eq!(token["additionalInfo"][1]["additionalIdToken"], last4);
        let started = &start["payload"];
        let limit = &update["payload"];
        let ended = &end["payload"];
        let tx = &started["transactionInfo"]["transactionId"];
        assert!(tx.as_str().is_some_and(|id| !id.is_empty()));
        for (seq, event) in [started, limit, ended].iter().enumerate() {
            assert_eq!(event["transactionInfo"]["transactionId"], *tx);
            assert_eq!(event["seqNo"], seq);
        }
        assert_eq!(started["eventType"], "Started");
        assert_eq!(started["triggerReason"], "RemoteStart");
        assert_eq!(started["evse"], json!({"id": 1, "connectorId": 1}));
        assert_eq!(started["transactionInfo"]["remoteStartId"], 832);
        assert_eq!(started["idToken"], *token);
        assert_eq!(limit["eventType"], "Updated");
        assert_eq!(limit["triggerReason"], "LimitSet");
        assert_eq!(
            limit["transactionInfo"]["transactionLimit"],
            json!({"maxCost": 25})
        );
        assert_eq!(ended["eventType"], "Ended");
        assert_eq!(ended["idToken"], *token);
        assert!(ended["transactionInfo"].get("transactionLimit").is_none());
        let time =
            |e: &Value| DateTime::parse_from_rfc3339(e["timestamp"].as_str().unwrap()).unwrap();
        let seconds = (time(ended) - time(started)).num_seconds();
        assert_eq!(ended["transactionInfo"]["timeSpentCharging"], seconds);
        if case == CENTRAL {
            assert_eq!(seconds, 1800);
            check_central(started, ended);
        } else {
            assert_eq!(token["idToken"], "8245");
            assert_eq!(tx, "689");
            assert_eq!(seconds, 5);
            check_local(ended);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kiosk_requires_the_selected_evse_and_authorized_card() {
    let (csms, addr) = Csms::start(&[]);
    for (case, field, wrong) in [
        (CENTRAL, "/idToken/idToken", json!("another-payment")),
        (CENTRAL, "/evseId", json!(2)),
        (LOCAL, "/idToken/type", json!("ISO14443")),
        (
            LOCAL,
            "/idToken/additionalInfo/0/additionalIdToken",
            json!("4200"),
        ),
    ] {
        let mut scenario = load(case);
        *remote_start(&mut scenario, 1000)
            .pointer_mut(field)
            .unwrap() = wrong.clone();
        let id = station_id();
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        fails_at(&report, "kiosk remote start");
        let history = csms.command(json!({"cmd": "history", "station": id}));
        let frames = history["frames"].as_array().unwrap();
        assert!(
            frames
                .iter()
                .any(|f| f["action"] == "RequestStartTransaction"
                    && f["payload"].pointer(field) == Some(&wrong))
        );
        assert!(!frames.iter().any(|f| f["action"] == "TransactionEvent"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kiosk_requires_the_approved_limit_and_the_right_final_amount() {
    let (csms, addr) = Csms::start(&[]);
    for case in [CENTRAL, LOCAL] {
        let scenario = load(case);
        let report = run_for_station(&csms, &addr, &scenario, &station_id(), None).await;
        fails_at(&report, "approved cost limit");
        for (index, wrong, step) in [
            (
                0,
                json!({"idTokenInfo": {"status": "Accepted"}, "transactionLimit": {"maxCost": 24.99}}),
                "approved cost limit",
            ),
            (
                0,
                json!({"idTokenInfo": {"status": "Blocked"}, "transactionLimit": {"maxCost": 25}}),
                "approved cost limit",
            ),
            (
                1,
                json!({"transactionLimit": {"maxCost": 25}}),
                "cost limit confirmation",
            ),
            (
                1,
                json!({"idTokenInfo": {"status": "Blocked"}}),
                "cost limit confirmation",
            ),
            (2, json!({"totalCost": 15.0}), "final cost"),
        ] {
            let id = station_id();
            let mut answers = replies(case).unwrap();
            answers[index] = wrong;
            for answer in &answers {
                event(&csms, &id, answer);
            }
            let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
            fails_at(&report, step);
        }
    }
    // The local acknowledgment cannot stand in for the central calculation.
    let id = station_id();
    configure(&csms, &id, &load(LOCAL));
    let report = run_for_station(&csms, &addr, &load(CENTRAL), &id, None).await;
    fails_at(&report, "final cost");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_kiosk_cost_needs_an_acknowledgment_and_allows_a_matching_echo() {
    let (csms, addr) = Csms::start(&[]);
    let scenario = load(LOCAL);
    for echo in [true, false] {
        let id = station_id();
        let [started, limit, _] = replies(LOCAL).unwrap();
        event(&csms, &id, &started);
        event(&csms, &id, &limit);
        if echo {
            event(&csms, &id, &json!({"totalCost": 18.15}));
        } else {
            let result = csms.command(json!({
                "cmd": "faults", "op": "inject", "action": "TransactionEvent", "kind": "call_error",
                "station": id, "protocol": Protocol::V21.token(), "times": 1
            }));
            assert_eq!(result["injected"], true, "{result}");
        }
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        if echo {
            assert!(report.passed, "{report:#?}");
        } else {
            fails_at(&report, "final cost");
        }
    }
}
