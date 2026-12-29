//! Configured replies for the tariff, running cost and final cost checks.

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Scenario, ScenarioReport, StepStatus};
use serde_json::{Value, json};

use super::{Csms, checks_dir, run, run_for_station, station_id};

fn tariff() -> Value {
    let vat = json!([{"type": "VAT", "tax": 20.0}]);
    json!({
        "idTokenInfo": {"status": "Accepted"},
        "tariff": {
            "tariffId": "driver-109",
            "currency": "EUR",
            "energy": {"prices": [{"priceKwh": 0.25}], "taxRates": vat},
            "idleTime": {"prices": [{"priceMinute": 0.10}], "taxRates": vat},
            "fixedFee": {"prices": [{"priceFixed": 0.50}], "taxRates": vat}
        }
    })
}

fn rule(csms: &Csms, id: &str, protocol: Protocol, action: &str, answer: &Value) {
    let result = csms.command(json!({
        "cmd": "rules", "op": "set", "action": action, "payload": answer,
        "station": id, "protocol": protocol.token()
    }));
    assert_eq!(result["set"], true, "{result}\n{}", csms.dump());
}

fn running_cost_replies(csms: &Csms, id: &str, protocol: Protocol, first: Value, second: Value) {
    // The four events before the samples are arrival, authorization, plug and charge.
    for payload in [
        json!({}),
        json!({"idTokenInfo": {"status": "Accepted"}}),
        json!({}),
        json!({}),
        first,
        second,
    ] {
        let result = csms.command(json!({
            "cmd": "faults", "op": "inject", "action": "TransactionEvent", "kind": "result",
            "station": id, "protocol": protocol.token(), "payload": payload, "times": 1
        }));
        assert_eq!(result["injected"], true, "{result}\n{}", csms.dump());
    }
}

pub(super) fn configure(csms: &Csms, id: &str, scenario: &Scenario) {
    let protocol = scenario.protocol();
    match scenario.name.as_str() {
        "TC_I_01_CSMS" => running_cost_replies(
            csms,
            id,
            protocol,
            json!({"totalCost": 0.25}),
            json!({"totalCost": 0.50}),
        ),
        // The rule answers every event. The check looks for the price on Ended.
        "TC_I_02_CSMS" => rule(
            csms,
            id,
            protocol,
            "TransactionEvent",
            &json!({"idTokenInfo": {"status": "Accepted"}, "totalCost": 1.25}),
        ),
        "TC_I_109_CSMS" => rule(csms, id, protocol, "Authorize", &tariff()),
        _ => {}
    }
}

fn fails_at(report: &ScenarioReport, name: &str) {
    assert!(!report.passed, "{report:#?}");
    let failed = report
        .steps
        .iter()
        .find(|step| matches!(step.status, StepStatus::Failed(_)))
        .expect("a failed step");
    assert_eq!(failed.name, name, "{report:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_cost_readings_share_the_authorized_transaction() {
    let (csms, addr) = Csms::start(&[]);
    for set in ["v201", "v21"] {
        let scenario = Scenario::load(&checks_dir(set).join("TC_I_01_CSMS.toml")).unwrap();
        let id = station_id();
        configure(&csms, &id, &scenario);
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());

        // The fixture queues prices in order. Check the readings on the wire independently.
        let history = csms.command(json!({"cmd": "history", "station": id}));
        let frames = history["frames"].as_array().expect("station history");
        let events: Vec<_> = frames
            .iter()
            .filter(|f| f["action"] == "TransactionEvent")
            .map(|f| &f["payload"])
            .collect();
        let [start, auth, plug, charging, first, second, end] = events.as_slice() else {
            panic!("unexpected transaction events: {events:#?}");
        };
        let tx = &start["transactionInfo"]["transactionId"];
        assert!(tx.as_str().is_some_and(|id| !id.is_empty()));
        for (seq, event) in events.iter().enumerate() {
            assert_eq!(event["transactionInfo"]["transactionId"], *tx);
            assert_eq!(event["seqNo"], seq);
        }
        assert_eq!(start["eventType"], "Started");
        assert_eq!(start["triggerReason"], "EVDetected");
        assert!(start.get("evse").is_none() && start.get("meterValue").is_none());
        let authorize = frames.iter().find(|f| f["action"] == "Authorize").unwrap();
        assert_eq!(auth["idToken"], authorize["payload"]["idToken"]);
        assert_eq!(auth["eventType"], "Updated");
        assert_eq!(auth["triggerReason"], "Authorized");
        assert_eq!(plug["triggerReason"], "CablePluggedIn");
        assert_eq!(plug["evse"], json!({"id": 1, "connectorId": 1}));
        assert_eq!(plug["meterValue"][0]["timestamp"], start["timestamp"]);
        let opening = &plug["meterValue"][0]["sampledValue"][0];
        assert_eq!(opening["context"], "Transaction.Begin");
        assert_eq!(opening["value"], 1000);
        assert_eq!(charging["transactionInfo"]["chargingState"], "Charging");
        for (event, at, wh) in [
            (first, "2026-01-01T10:00:30Z", 2000),
            (second, "2026-01-01T10:01:00Z", 3000),
        ] {
            assert_eq!(event["eventType"], "Updated");
            assert_eq!(event["triggerReason"], "MeterValuePeriodic");
            assert_eq!(event["timestamp"], at);
            let meter = &event["meterValue"][0];
            assert_eq!(meter["timestamp"], at);
            let reading = &meter["sampledValue"][0];
            assert_eq!(reading["context"], "Sample.Periodic");
            assert_eq!(reading["measurand"], "Energy.Active.Import.Register");
            assert_eq!(reading["unitOfMeasure"]["unit"], "Wh");
            assert_eq!(reading["value"], wh);
        }
        assert_eq!(end["eventType"], "Ended");
        assert_eq!(end["transactionInfo"]["stoppedReason"], "EVDisconnected");
        let closing = &end["meterValue"][0]["sampledValue"][0];
        assert_eq!(closing["context"], "Transaction.End");
        assert_eq!(closing["value"], 3000);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_cost_must_match_each_periodic_reading() {
    let (csms, addr) = Csms::start(&[]);
    for set in ["v201", "v21"] {
        let scenario = Scenario::load(&checks_dir(set).join("TC_I_01_CSMS.toml")).unwrap();
        let report = run_for_station(&csms, &addr, &scenario, &station_id(), None).await;
        fails_at(&report, "running cost after 1 kWh");
        for (first, second, step) in [
            (0.50, json!({"totalCost": 0.25}), "running cost after 1 kWh"),
            (0.25, json!({"totalCost": 0.25}), "running cost after 2 kWh"),
            (0.25, json!({"totalCost": 0.51}), "running cost after 2 kWh"),
            (0.25, json!({}), "running cost after 2 kWh"),
        ] {
            let id = station_id();
            running_cost_replies(
                &csms,
                &id,
                scenario.protocol(),
                json!({"totalCost": first}),
                second,
            );
            let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
            fails_at(&report, step);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn final_cost_must_be_in_the_ended_response() {
    let (csms, addr) = Csms::start(&[]);
    for set in ["v201", "v21"] {
        let scenario = Scenario::load(&checks_dir(set).join("TC_I_02_CSMS.toml")).unwrap();
        let report = run(&csms, &addr, &scenario).await;
        assert!(report.passed, "{report:#?}\n{}", csms.dump());

        // Another station receives a price on Started only. The previous station's
        // rule must have no effect on its final answer.
        let id = station_id();
        let result = csms.command(json!({
            "cmd": "faults", "op": "inject", "action": "TransactionEvent",
            "kind": "invalid_payload", "times": 1, "station": id,
            "protocol": scenario.protocol().token(), "payload": {"totalCost": 0}
        }));
        assert_eq!(result["injected"], true, "{result}\n{}", csms.dump());
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        fails_at(&report, "final transaction cost");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn driver_tariff_requires_the_prices_and_vat_for_each_component() {
    let (csms, addr) = Csms::start(&[]);
    let scenario = Scenario::load(&checks_dir("v21").join("TC_I_109_CSMS.toml")).unwrap();
    let report = run(&csms, &addr, &scenario).await;
    assert!(report.passed, "{report:#?}\n{}", csms.dump());

    let report = run_for_station(&csms, &addr, &scenario, &station_id(), None).await;
    fails_at(&report, "driver tariff");
    for path in [
        "/tariff/energy/prices/0/priceKwh",
        "/tariff/idleTime/prices/0/priceMinute",
        "/tariff/fixedFee/prices/0/priceFixed",
        "/tariff/energy/taxRates/0/tax",
        "/tariff/idleTime/taxRates/0/tax",
        "/tariff/fixedFee/taxRates/0/tax",
    ] {
        let mut wrong = tariff();
        *wrong.pointer_mut(path).expect("a price or tax rate") = json!(19);
        let id = station_id();
        rule(&csms, &id, scenario.protocol(), "Authorize", &wrong);
        let report = run_for_station(&csms, &addr, &scenario, &id, None).await;
        fails_at(&report, "driver tariff");
    }
}
