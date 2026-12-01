//! The forms against a real OCPP 2.x station: every form that can be sent as it opens (its
//! defaults fill every required field) builds a request that the station of the emulator
//! (`kirby_ocpp_core::Station2`) accepts. Each test owns its engine and station; every wait has
//! a deadline.

use std::sync::Arc;
use std::time::Duration;

use kirby_csms_core::registry::{self, ActionSpec};
use kirby_csms_core::{CsmsConfig, CsmsHandle, CsmsServer, Frame, Protocol, SubprotocolPolicy};
use kirby_ocpp_core::ocpp::v2::messages::RegistrationStatus;
use kirby_ocpp_core::{Station2, Station2Handle, StationConfig, SystemClock};
use serde_json::Value;
use tokio::time::timeout;

use crate::command::Command;
use crate::form::{Form, SpecContext, Submitted};

const WAIT: Duration = Duration::from_secs(20);

/// An engine serving `protocol` and one station of that protocol, booted and accepted.
async fn station(protocol: Protocol, id: &str) -> (CsmsHandle, Station2Handle) {
    let mut config = CsmsConfig::new("127.0.0.1:0".parse().expect("address"));
    config.subprotocol = SubprotocolPolicy::RequireAny(vec![protocol.token().to_owned()]);
    let csms = CsmsServer::start(config).await.expect("engine starts");
    let mut station = StationConfig::new(format!("{}/ocpp", csms.url()))
        .with_charge_point_id(id)
        .without_persistence();
    station.protocol = protocol;
    protocol.token().clone_into(&mut station.ws_subprotocol);
    let (handle, _join) = Station2::spawn(station, Arc::new(SystemClock));
    let mut snapshots = handle.watch_snapshot();
    handle.connect().await.expect("the station connects");
    timeout(
        WAIT,
        snapshots.wait_for(|s| s.registration == Some(RegistrationStatus::Accepted)),
    )
    .await
    .expect("the station boots in time")
    .expect("the station runs");
    (csms, handle)
}

/// The request of `spec`'s form as it opens, or `None` when the form needs input first. The
/// request id is fresh per form, as the terminal UI takes it from its session counter.
fn opened(
    spec: &'static ActionSpec,
    protocol: Protocol,
    request_id: i32,
) -> Option<(String, Value)> {
    let mut ctx = SpecContext::new(protocol);
    ctx.request_id = request_id;
    let mut form = Form::from_spec("CP", spec, &ctx);
    sent(&mut form)
}

fn sent(form: &mut Form) -> Option<(String, Value)> {
    match form.submit()? {
        Submitted::Send(Command::Raw { action, payload }) => Some((action, payload)),
        other => panic!("unexpected submission {other:?}"),
    }
}

/// The answer to `action` as `status` or `status (reasonCode)`, failing on a CALLERROR or a
/// timeout.
async fn status_of(csms: &CsmsHandle, id: &str, action: &str, payload: Value) -> String {
    match csms.call(id, action, payload.clone()).await {
        Ok(Frame::CallResult {
            payload: answer, ..
        }) => {
            // The variable actions answer per variable; the others with a `status`, if any.
            let status = answer
                .get("status")
                .or_else(|| answer.pointer("/setVariableResult/0/attributeStatus"))
                .or_else(|| answer.pointer("/getVariableResult/0/attributeStatus"))
                .and_then(Value::as_str)
                .unwrap_or("(no status)");
            match answer["statusInfo"]["reasonCode"].as_str() {
                Some(reason) => format!("{status} ({reason})"),
                None => status.to_owned(),
            }
        }
        other => panic!("{action} {payload}: {other:?}"),
    }
}

/// Forms that open ready to send but whose answer depends on the station's state, not on the
/// template: what a fresh, idle station may answer. Anything else must be `Accepted`.
const STATEFUL: &[(&str, &[&str])] = &[
    // Nothing is installed yet (the actions run in name order).
    ("ClearChargingProfile", &["Unknown (NotFound)"]),
    ("ClearTariffs", &["(no status)"]),
    ("GetDERControl", &["NotFound (NotFound)"]),
    ("GetInstalledCertificateIds", &["NotFound"]),
    ("GetTariffs", &["NoTariff"]),
    // One report at a time: the base report may still be sent when GetReport comes.
    ("GetReport", &["Accepted", "Rejected (Unspecified)"]),
    // Answers without a status: the queue state, an empty confirmation.
    ("GetTransactionStatus", &["(no status)"]),
    ("NotifyWebPaymentStarted", &["(no status)"]),
];

/// Turns on the local tariffs of a 2.1 station (off by default), so that the tariff forms
/// reach their checks.
async fn enable_tariffs(csms: &CsmsHandle, id: &str) {
    let payload = serde_json::json!({"setVariableData": [{
        "component": {"name": "TariffCostCtrlr"},
        "variable": {"name": "Enabled", "instance": "Tariff"},
        "attributeValue": "true",
    }]});
    match csms.call(id, "SetVariables", payload).await {
        Ok(Frame::CallResult { payload, .. }) => assert_eq!(
            payload["setVariableResult"][0]["attributeStatus"], "Accepted",
            "{payload}"
        ),
        other => panic!("SetVariables: {other:?}"),
    }
}

async fn every_ready_form_is_accepted(protocol: Protocol, id: &str) {
    let (csms, handle) = station(protocol, id).await;
    if protocol == Protocol::V21 {
        enable_tariffs(&csms, id).await;
    }
    let table = registry::protocol_actions(protocol.token()).expect("table");
    let mut sent_actions = Vec::new();
    let mut refused = Vec::new();
    // A reset ends the session: it goes last.
    let (resets, others): (Vec<&ActionSpec>, Vec<&ActionSpec>) = table
        .csms_actions
        .iter()
        .filter(|s| !s.fields.is_empty())
        .partition(|s| s.name == "Reset");
    for (n, spec) in (1..).zip(others.into_iter().chain(resets)) {
        let Some((action, payload)) = opened(spec, protocol, n) else {
            continue;
        };
        let status = status_of(&csms, id, &action, payload.clone()).await;
        let expected = STATEFUL
            .iter()
            .find(|(name, _)| *name == action)
            .map_or(&["Accepted"][..], |(_, answers)| *answers);
        if !expected.contains(&status.as_str()) {
            refused.push(format!("{action} {payload}: {status}"));
        }
        sent_actions.push(action);
    }
    assert!(refused.is_empty(), "{protocol:?}: {refused:#?}");
    for name in [
        "SetChargingProfile",
        "SetVariables",
        "GetVariables",
        "Reset",
    ] {
        assert!(
            sent_actions.iter().any(|a| a == name),
            "{protocol:?}: {name} needs input: {sent_actions:?}"
        );
    }
    handle.shutdown().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_ready_2_0_1_form_is_accepted_by_the_station() {
    every_ready_form_is_accepted(Protocol::V201, "CP-FORMS-201").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_ready_2_1_form_is_accepted_by_the_station() {
    every_ready_form_is_accepted(Protocol::V21, "CP-FORMS-21").await;
}

/// Each control type of `SetDERControl` opens its own control object, prefilled with a control
/// the station installs. A type the station does not list in `ACDERCtrlr.ModesSupported` is
/// answered `NotSupported (UnsupportedParam)` before the control is read; any other answer
/// than `Accepted` means the prefilled control is wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_der_control_type_sends_an_accepted_default_control() {
    let id = "CP-FORMS-DER";
    let (csms, handle) = station(Protocol::V21, id).await;
    let spec = registry::csms_action("ocpp2.1", "SetDERControl").expect("registered");
    let kinds = spec.field("controlType").expect("controlType").choices;
    let mut refused = Vec::new();
    let mut accepted = 0;
    for (n, kind) in kinds.iter().enumerate() {
        let mut form = Form::from_spec("CP", spec, &SpecContext::new(Protocol::V21));
        assert!(form.choose("controlType", kind), "{kind}");
        let (action, mut payload) = sent(&mut form).unwrap_or_else(|| panic!("{kind}: blocked"));
        // One control id per type, so that none replaces another.
        payload["controlId"] = Value::from(format!("DER-{n}"));
        let objects = payload
            .as_object()
            .map_or(0, |m| m.values().filter(|v| v.is_object()).count());
        assert_eq!(objects, 1, "{kind}: {payload}");
        let status = status_of(&csms, id, &action, payload.clone()).await;
        match status.as_str() {
            "Accepted" => accepted += 1,
            "NotSupported (UnsupportedParam)" => {}
            _ => refused.push(format!("{kind} {payload}: {status}")),
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    assert!(accepted >= 4, "only {accepted} control types accepted");
    handle.shutdown().await.ok();
}
