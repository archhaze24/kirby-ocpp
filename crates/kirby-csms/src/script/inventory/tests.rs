use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use futures_util::SinkExt;
use kirby_csms_core::{CsmsConfig, CsmsHandle, CsmsServer, SubprotocolPolicy};
use kirby_ocpp_core::link_view::LinkSnapshot;
use kirby_ocpp_core::ocpp::frame::REDACTED;
use kirby_ocpp_core::scenario::{ScenarioReport, StepStatus};
use kirby_ocpp_core::{Station2, SystemClock};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::script::{
    Action, Script, network_profile_tests::listener, network_security_tests::load, run,
    run_tests::Raw,
};

#[test]
fn custom_reports_validate_the_selector_and_evse_count_at_load_time() {
    let parse = |fields: &str| {
        Script::from_toml(&format!(
            "name = 'report'\nocpp_version = '2.1'\n[[steps]]\naction = 'check_inventory'\nstation = 'CP'\nrequest_id = 1\n{fields}"
        ))
    };
    for fields in [
        "custom_report = 'enabled'",
        "custom_report = 'item_limits'",
        "custom_report = 'get_report_limit'",
        "custom_report = 'evse_availability'\nevse_count = 2",
        "custom_report = 'evse_availability'\nevse_count = '${count}'",
    ] {
        parse(fields).unwrap();
    }
    for fields in [
        "",
        "custom_report = 'other'",
        "custom_report = 'enabled'\nreport_base = 'FullInventory'",
        "custom_report = 'enabled'\ncore = true",
        "custom_report = 'enabled'\nevse_count = 1",
        "report_base = 'FullInventory'\nevse_count = 1",
        "custom_report = 'evse_availability'",
        "custom_report = 'evse_availability'\nevse_count = 0",
        "custom_report = 'evse_availability'\nevse_count = 1025",
        "custom_report = 'evse_availability'\nevse_count = '${a}${b}'",
    ] {
        assert!(parse(fields).is_err(), "{fields}");
    }
}

async fn custom_check(case: u32, drive: impl AsyncFnOnce(&mut Raw, &CsmsHandle)) -> ScenarioReport {
    let wait = Duration::from_secs(10);
    tokio::time::timeout(wait, async {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../conformance/station/v201/TC_B_{case}_CS.toml"
        ));
        let mut script = Script::load(&path).unwrap();
        if case == 56 {
            script.set_var("evse_count", json!("3"), "3").unwrap();
        }
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.subprotocol = SubprotocolPolicy::Require(script.protocol.token().to_owned());
        let csms = CsmsServer::start(config).await.unwrap();
        let mut peer = Raw::connect_version(&csms, "CP-1", script.protocol.token()).await;
        let boot =
            json!({"reason":"PowerUp","chargingStation":{"vendorName":"Test","model":"Local"}});
        peer.call("first", "BootNotification", boot).await;
        let (report, ()) = tokio::join!(
            run(&script, &csms, csms.subscribe(), StdInstant::now() + wait),
            drive(&mut peer, &csms)
        );
        csms.shutdown().await;
        report
    })
    .await
    .unwrap()
}

async fn accept(peer: &mut Raw, action: &str) -> Value {
    let request = peer.recv().await;
    assert_eq!(request[2], action);
    peer.socket
        .send(Message::text(
            json!([3,request[1],{"status":"Accepted","statusInfo":{"reasonCode":"NoError"}}])
                .to_string(),
        ))
        .await
        .unwrap();
    request[3].clone()
}

async fn part(peer: &mut Raw, id: &Value, seq: i32, more: bool, rows: Value) {
    let payload = json!({
        "requestId":id, "seqNo":seq, "tbc":more,
        "generatedAt":"2026-03-20T08:30:00Z", "reportData":rows
    });
    let reply = peer
        .call(&format!("part{id}-{seq}"), "NotifyReport", payload)
        .await;
    assert_eq!(reply[0], 3, "{reply}");
}

fn failed(report: &ScenarioReport, expected: &str) {
    assert!(!report.passed, "{report:?}");
    assert!(
        report.steps.iter().any(
            |step| matches!(&step.status, StepStatus::Failed(reason) if reason.contains(expected))
        ),
        "{report:?}"
    );
}

fn availability(id: i32) -> Value {
    json!({
        "component":{"name":"EVSE","evse":{"id":id}},
        "variable":{"name":"AvailabilityState"},
        "variableAttribute":[{"value":"Available","mutability":"ReadOnly"}],
        "variableCharacteristics":{"dataType":"OptionList","supportsMonitoring":false,
            "valuesList":"Available,Occupied,Reserved,Unavailable,Faulted"}
    })
}

#[tokio::test]
async fn every_evse_must_appear_exactly_once_even_across_report_parts() {
    for (last, failure) in [
        (None, Some("EVSE 2")),
        (Some(1), Some("duplicate")),
        (Some(4), Some("EVSE 4")),
        (Some(2), None),
    ] {
        let report = custom_check(56, async |peer, _| {
            let request = accept(peer, "GetReport").await;
            assert_eq!(request["requestId"], 5601);
            assert_eq!(
                request["componentVariable"],
                json!([
                    {"component":{"name":"EVSE"},"variable":{"name":"AvailabilityState"}}
                ])
            );
            let id = &request["requestId"];
            part(
                peer,
                id,
                0,
                last.is_some(),
                json!([availability(1), availability(3)]),
            )
            .await;
            if let Some(last) = last {
                let mut named = availability(last);
                named["component"]["instance"] = json!("South");
                part(peer, id, 1, false, json!([named])).await;
            }
        })
        .await;
        match failure {
            Some(reason) => failed(&report, reason),
            None => assert!(report.passed, "{report:?}"),
        }
    }
}

fn limit(instance: &str) -> Value {
    json!({
        "component":{"name":"DeviceDataCtrlr"},
        "variable":{"name":"ItemsPerMessage","instance":instance},
        "variableAttribute":[{"value":"8","mutability":"ReadOnly"}],
        "variableCharacteristics":{"dataType":"integer","supportsMonitoring":false}
    })
}

#[tokio::test]
async fn single_instance_rejects_an_extra_variable_in_the_last_part() {
    let report = custom_check(55, async |peer, _| {
        let request = accept(peer, "GetReport").await;
        assert_eq!(
            request["componentVariable"][0]["variable"]["instance"],
            "GetReport"
        );
        let id = &request["requestId"];
        part(peer, id, 0, true, json!([limit("GetReport")])).await;
        part(peer, id, 1, false, json!([limit("GetVariables")])).await;
    })
    .await;
    failed(&report, "GetReport");
}

#[tokio::test]
async fn custom_report_checks_characteristics_in_the_last_part_for_its_request_id() {
    let report = custom_check(56, async |peer, _| {
        let request = accept(peer, "GetReport").await;
        let id = &request["requestId"];
        part(peer, id, 0, true, json!([availability(1), availability(2)])).await;
        part(peer, &json!(55), 1, false, json!([availability(3)])).await;
        let mut bad = availability(3);
        bad["variableCharacteristics"]["dataType"] = json!("string");
        part(peer, id, 1, false, json!([bad])).await;
    })
    .await;
    failed(&report, "dataType");
}

#[tokio::test]
async fn item_limits_compare_all_advertised_instances_in_any_order() {
    for complete in [true, false] {
        let report = custom_check(54, async |peer, _| {
            let base = accept(peer, "GetBaseReport").await;
            assert_eq!(base["reportBase"], "FullInventory");
            let required = json!([
                limit("GetVariables"),
                limit("GetReport"),
                limit("SetVariables")
            ]);
            part(peer, &base["requestId"], 0, true, required).await;
            part(peer, &base["requestId"], 1, false, json!([limit("Extra")])).await;
            let request = accept(peer, "GetReport").await;
            assert_ne!(request["requestId"], base["requestId"]);
            assert_eq!(request["requestId"], 5401);
            assert_eq!(
                request["componentVariable"],
                json!([
                    {"component":{"name":"DeviceDataCtrlr"},"variable":{"name":"ItemsPerMessage"}}
                ])
            );
            let id = &request["requestId"];
            part(peer, id, 0, true, json!([limit("SetVariables")])).await;
            part(
                peer,
                id,
                1,
                complete,
                json!([limit("GetReport"), limit("GetVariables")]),
            )
            .await;
            if complete {
                part(peer, id, 2, false, json!([limit("Extra")])).await;
            }
        })
        .await;
        if complete {
            assert!(report.passed, "{report:?}");
        } else {
            failed(&report, "ItemsPerMessage");
        }
    }
}

fn enabled(component: &str, value: &str) -> Value {
    json!({
        "component":{"name":component},
        "variable":{"name":"Enabled"},
        "variableAttribute":[{"value":value}],
        "variableCharacteristics":{"dataType":"boolean","supportsMonitoring":false}
    })
}

#[tokio::test]
async fn enabled_requires_all_matching_components_and_a_consistent_readback() {
    for (mode, failure) in [
        ("pass", None),
        ("missing", Some("missing")),
        ("disabled", Some("Enabled")),
        ("readback", Some("GetVariables")),
    ] {
        let report = custom_check(16, async |peer, _| {
            let base = accept(peer, "GetBaseReport").await;
            let flags = json!([
                enabled("AuthCtrlr", "true"),
                enabled("AuthCacheCtrlr", "false")
            ]);
            part(peer, &base["requestId"], 0, true, flags).await;
            part(peer, &base["requestId"], 1, false, json!([availability(1)])).await;
            let request = accept(peer, "GetReport").await;
            assert_ne!(request["requestId"], base["requestId"]);
            assert_eq!(
                request,
                json!({"requestId":1601, "componentCriteria":["Enabled"]})
            );
            let id = &request["requestId"];
            part(peer, id, 0, mode != "missing", json!([availability(1)])).await;
            if mode != "missing" {
                let flag = if mode == "disabled" { "false" } else { "true" };
                part(peer, id, 1, false, json!([enabled("AuthCtrlr", flag)])).await;
            }
            if matches!(mode, "pass" | "readback") {
                let value = if mode == "readback" { "false" } else { "true" };
                let reply = json!({"getVariableResult":[{
                    "component":{"name":"AuthCtrlr"},"variable":{"name":"Enabled"},
                    "attributeStatus":"Accepted","attributeValue":value
                }]});
                assert_eq!(peer.serve(reply).await, "GetVariables");
            }
        })
        .await;
        if mode == "readback" {
            let detail = &report.steps.last().unwrap().detail;
            assert!(detail.actual.as_deref().unwrap().contains("false"));
            assert!(
                detail
                    .expected
                    .as_ref()
                    .unwrap()
                    .to_string()
                    .contains("true")
            );
        }
        match failure {
            Some(reason) => failed(&report, reason),
            None => assert!(report.passed, "{report:?}"),
        }
    }
}

#[tokio::test]
async fn enabled_reads_the_exact_write_only_target_without_vendor_data() {
    let report = custom_check(16, async |peer, _| {
        let component = json!({"name":"Controller","instance":"Primary","evse":{"id":2}});
        let variable = json!({"name":"Enabled","instance":"Service"});
        let mut flag = enabled("Controller", "true");
        flag["component"] = component.clone();
        flag["component"]["customData"] = json!({"vendorId":"Example"});
        flag["variable"] = variable.clone();
        flag["variableAttribute"] = json!([{"mutability":"WriteOnly"}]);
        for action in ["GetBaseReport", "GetReport"] {
            let request = accept(peer, action).await;
            part(peer, &request["requestId"], 0, false, json!([flag])).await;
        }
        let request = peer.recv().await;
        assert_eq!(request[2], "GetVariables");
        assert_eq!(
            request[3],
            json!({"getVariableData":[{"component":component, "variable":variable}]})
        );
        let response = json!({"getVariableResult":[{
            "component":component, "variable":variable, "attributeStatus":"Rejected"
        }]});
        peer.socket
            .send(Message::text(json!([3, request[1], response]).to_string()))
            .await
            .unwrap();
    })
    .await;
    assert!(report.passed, "{report:?}");
}

#[tokio::test]
async fn custom_report_rejects_an_error_reason_or_a_replacement_connection() {
    let report = custom_check(55, async |peer, _| {
        let response = json!({"status":"Accepted","statusInfo":{"reasonCode":"Other"}});
        assert_eq!(peer.serve(response).await, "GetReport");
    })
    .await;
    failed(&report, "reasonCode");
    let detail = &report.steps.last().unwrap().detail;
    assert!(detail.actual.as_deref().unwrap().contains("Other"));
    assert!(
        detail
            .expected
            .as_ref()
            .unwrap()
            .to_string()
            .contains("NoError")
    );
    let report = custom_check(56, async |peer, csms| {
        let request = accept(peer, "GetReport").await;
        let id = &request["requestId"];
        part(peer, id, 0, true, json!([availability(1)])).await;
        let mut other = Raw::connect_version(csms, "CP-1", Protocol::V201.token()).await;
        part(
            &mut other,
            id,
            1,
            false,
            json!([availability(2), availability(3)]),
        )
        .await;
    })
    .await;
    failed(&report, "different connection");
}

fn row(kind: &str, values: &str, value: &str) -> ReportData {
    serde_json::from_value(json!({
        "component":{"name":"Meter"},"variable":{"name":"Units"},
        "variableAttribute":[{"value":value}],
        "variableCharacteristics":{"dataType":kind,"valuesList":values,"supportsMonitoring":false},
    }))
    .unwrap()
}

#[test]
fn validate_each_list_value_including_the_last_member() {
    for (kind, list, value, pass) in [
        ("OptionList", "W,kW", "W", true),
        ("OptionList", "W,kW", "W,kW", false),
        ("OptionList", "", "", false),
        ("MemberList", "W,kW", "", true),
        ("MemberList", "W,kW", "W,kW", true),
        ("MemberList", "W,kW", "W,W", false),
        ("MemberList", "W,kW", "W,MW", false),
        ("SequenceList", "W,kW", "kW,W", true),
        ("SequenceList", "W,kW", "kW,", false),
    ] {
        assert_eq!(
            check_row(
                &row(kind, list, value),
                Some(ReportBase::FullInventory),
                true
            )
            .is_ok(),
            pass,
            "{kind} {list} {value}"
        );
    }
}

#[test]
fn check_attribute_access_and_the_power_exception() {
    let mut data = row("integer", "", "7");
    let full = Some(ReportBase::FullInventory);
    data.variable_attribute[0].mutability = Some(Mutability::ReadOnly);
    assert!(check_row(&data, Some(ReportBase::ConfigurationInventory), false).is_err());
    data.variable_attribute[0].mutability = Some(Mutability::WriteOnly);
    assert!(
        check_row(&data, full, true)
            .unwrap_err()
            .contains("WriteOnly")
    );
    data.variable_attribute[0].value = None;
    check_row(&data, full, true).unwrap();
    data.variable_attribute[0].mutability = None;
    assert!(check_row(&data, full, true).is_err());
    data.component.name = "EVSE".into();
    data.variable.name = "Power".into();
    check_row(&data, full, true).unwrap();
    data.variable_attribute
        .push(data.variable_attribute[0].clone());
    assert!(check_row(&data, full, true).is_err());
}

#[test]
fn summary_needs_all_evses_and_can_span_parts() {
    let mut inventory = Inventory::default();
    let check = Check {
        station: "CP-1".into(),
        request_id: StepInteger::Literal(14),
        report_base: Some(ReportBase::SummaryInventory),
        custom_report: None,
        evse_count: None,
        core: false,
        network_slot: None,
        timeout_ms: 5000,
    };
    let mut state = row("OptionList", "Available,Occupied", "Available");
    state.component.name = "ChargingStation".into();
    state.variable.name = "AvailabilityState".into();
    inventory.observe(&check, None, &state).unwrap();
    state.component.name = "EVSE".into();
    state.component.evse = Some(serde_json::from_value(json!({"id":1})).unwrap());
    inventory.observe(&check, None, &state).unwrap();
    assert!(
        inventory
            .finish(&check, Protocol::V201, &[(1, 1), (2, 1)])
            .unwrap_err()
            .contains("EVSE 2")
    );
}

#[test]
fn network_slot_must_match_the_advertised_slots_and_require_write_only_passwords() {
    let mut model = CoreInventory::default();
    let mut priority = row("SequenceList", "0,1", "0");
    priority.component.name = "OCPPCommCtrlr".into();
    priority.variable.name = "NetworkConfigurationPriority".into();
    model.observe_network(&priority).unwrap();
    assert!(
        model
            .require_network(Protocol::V21, Some(2))
            .unwrap_err()
            .contains("slot 2")
    );
    let mut password = row("string", "", "");
    password.component.name = "NetworkConfiguration".into();
    password.component.instance = Some("1".into());
    password.variable.name = "BasicAuthPassword".into();
    assert!(
        CoreInventory::default()
            .observe_network(&password)
            .unwrap_err()
            .contains("WriteOnly")
    );
}

async fn check_slot(wrong_timeout: bool) {
    let mut script = load("v21", "TC_B_100_CS.toml");
    let (csms, config, _ca, password) = listener(&script).await;
    if wrong_timeout {
        let Action::CheckInventory(check) = &mut script.steps.last_mut().unwrap().action else {
            panic!("missing check")
        };
        check.network_slot.as_mut().unwrap().message_timeout += 1;
    }
    script.set_var("request_id", json!("901"), "901").unwrap();
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    station.connect().await.unwrap();
    station
        .watch_snapshot()
        .wait_for(LinkSnapshot::booted)
        .await
        .unwrap();
    let session = csms.connected_session("CP-1").unwrap();
    let report = run(
        &script,
        &csms,
        csms.subscribe(),
        StdInstant::now() + Duration::from_secs(10),
    )
    .await;
    assert!(!serde_json::to_string(&report).unwrap().contains(&password));
    let failure = report.steps.iter().find_map(|s| match &s.status {
        StepStatus::Failed(reason) => Some(reason),
        _ => None,
    });
    if wrong_timeout {
        assert!(!report.passed);
        assert!(failure.unwrap().contains("MessageTimeout"));
    } else {
        assert!(report.passed, "{failure:?}");
    }
    assert_eq!(csms.connected_session("CP-1"), Some(session));
    assert!(csms.history("CP-1").unwrap().iter().any(|entry| matches!(&entry.frame,
        kirby_csms_core::Frame::Call { action, payload, .. } if action == "SetNetworkProfile"
        && payload["connectionData"]["basicAuthPassword"] == REDACTED
    )));
    let snapshot = station.snapshot();
    assert_eq!(snapshot.network.active_slot, 0);
    assert_eq!(snapshot.network.priority, [0]);
    assert!(
        snapshot
            .network
            .profiles
            .iter()
            .any(|p| p.slot == 1 && p.has_password)
    );
    station.shutdown().await.unwrap();
    task.await.unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn inventory_checks_the_network_slot_in_a_real_profile_2_session() {
    for bad in [false, true] {
        tokio::time::timeout(Duration::from_secs(18), check_slot(bad))
            .await
            .unwrap();
    }
}
