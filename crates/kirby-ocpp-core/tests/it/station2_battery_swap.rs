//! OCPP 2.1 battery swap over the station's WebSocket: the swap station mode, the slot
//! transactions (S04), local and remote authorization (S01, S02) and the swap itself (S03).

use std::sync::Arc;

use kirby_ocpp_core::config::{EvConfig, EvIso15118};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::scenario::{Action, Action2, Scenario};
use kirby_ocpp_core::station2::BatteryInput;
use kirby_ocpp_core::{
    Command2, Outcome2, Snapshot2, Station2, Station2Handle, StationConfig, StationError,
    SystemClock,
};
use kirby_ocpp_testkit::{MockCsms, Reply};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_persistence::config as persistent_config;
use super::station2_support::{STEP, calls_of, wait_booted, wait_snapshot};
use super::station2_transactions::{call, set_variables, stop};
use super::station21::v21_csms;

const SWAP: &str = "BatterySwapCtrlr";
/// No CALL of an action.
const NONE: [Value; 0] = [];

async fn swap_csms() -> MockCsms {
    let csms = v21_csms().await;
    for action in ["BatterySwap", "NotifyReport"] {
        csms.respond(action, |_| Reply::Result(json!({})));
    }
    csms
}

fn v21(mut config: StationConfig) -> StationConfig {
    config.ws_ping_interval_secs = 0;
    Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V21;
    config
}

struct Session {
    csms: MockCsms,
    station: Station2Handle,
    task: JoinHandle<()>,
}

impl Session {
    /// A booted 2.1 station with two slots; `enabled` turns the swap station mode on.
    async fn start(enabled: bool) -> Self {
        let csms = swap_csms().await;
        let config = v21(StationConfig::new(csms.url())
            .with_connectors(2)
            .with_call_timeout_ms(2_000)
            .with_heartbeat_interval_secs(3600)
            .without_persistence());
        let session = Self::spawn(csms, config).await;
        if enabled {
            session.enable().await;
        }
        session
    }

    async fn spawn(csms: MockCsms, config: StationConfig) -> Self {
        let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
        timeout(STEP, station.connect()).await.unwrap().unwrap();
        wait_booted(&station).await;
        Self {
            csms,
            station,
            task,
        }
    }

    async fn enable(&self) {
        set_variables(&self.csms, &[(SWAP, "Enabled", None, "true")]).await;
    }

    async fn stop(self) {
        stop(&self.station, self.task).await;
        self.csms.shutdown().await;
    }

    async fn try_send(&self, command: Command2) -> Result<Outcome2, StationError> {
        timeout(STEP, self.station.send(command)).await.unwrap()
    }

    async fn response(&self, command: Command2) -> Value {
        match self.try_send(command).await {
            Ok(Outcome2::Response { payload }) => payload,
            other => panic!("expected a response, got {other:?}"),
        }
    }

    async fn battery_in(&self, evse: u32, serial: &str, soc: u8, capacity_wh: Option<u32>) {
        self.response(Command2::BatteryIn {
            evse,
            serial: serial.to_owned(),
            soc,
            soh: Some(97),
            capacity_wh,
        })
        .await;
    }

    async fn swap(
        &self,
        id_token: Option<&str>,
        batteries: Vec<BatteryInput>,
        take: bool,
    ) -> Value {
        self.response(Command2::BatterySwap {
            id_token: id_token.map(str::to_owned),
            token_type: None,
            batteries,
            take,
        })
        .await
    }

    async fn call_after(
        &self,
        mark: usize,
        action: &str,
        pred: impl Fn(&Value) -> bool + Send,
    ) -> Value {
        self.csms
            .wait_for_call_after(mark, action, pred, STEP)
            .await
            .unwrap_or_else(|_| {
                panic!("{action} did not arrive: {:?}", self.csms.calls_since(mark))
            })
    }

    async fn event(&self, mark: usize, pred: impl Fn(&Value) -> bool + Send) -> Value {
        self.call_after(mark, "TransactionEvent", pred).await
    }

    async fn availability(&self, mark: usize, evse: u32, state: &'static str) -> Value {
        self.call_after(mark, "NotifyEvent", move |p| {
            let data = &p["eventData"][0];
            data["variable"]["name"] == "AvailabilityState"
                && data["component"]["name"] == "Connector"
                && data["component"]["evse"]["id"] == evse
                && data["actualValue"] == state
        })
        .await
    }

    async fn get_variable(&self, component: Value, variable: Value) -> Value {
        let answer = call(
            &self.csms,
            "GetVariables",
            json!({"getVariableData": [{"component": component, "variable": variable}]}),
        )
        .await;
        answer["getVariableResult"][0].clone()
    }

    async fn set_variable(&self, component: &str, variable: &str, value: &str) -> String {
        let answer = call(
            &self.csms,
            "SetVariables",
            json!({"setVariableData": [{
                "attributeValue": value,
                "component": {"name": component},
                "variable": {"name": variable},
            }]}),
        )
        .await;
        answer["setVariableResult"][0]["attributeStatus"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn request_swap(&self, request_id: i64, id_token: &str) -> Value {
        call(
            &self.csms,
            "RequestBatterySwap",
            json!({"requestId": request_id, "idToken": {"idToken": id_token, "type": "ISO14443"}}),
        )
        .await
    }

    async fn wait(&self, what: &str, pred: impl Fn(&Snapshot2) -> bool) -> Snapshot2 {
        wait_snapshot(&self.station, what, pred).await
    }
}

fn battery(serial: &str, soc: u8) -> BatteryInput {
    BatteryInput {
        serial: serial.to_owned(),
        soc,
        soh: None,
        capacity_wh: None,
    }
}

fn soc_of(event: &Value) -> Option<f64> {
    event["meterValue"]
        .as_array()?
        .iter()
        .flat_map(|value| value["sampledValue"].as_array().into_iter().flatten())
        .find(|sample| sample["measurand"] == "SoC")
        .and_then(|sample| sample["value"].as_f64())
}

#[tokio::test]
async fn the_mode_is_off_by_default() {
    let session = Session::start(false).await;
    let enabled = session
        .get_variable(json!({"name": SWAP}), json!({"name": "Enabled"}))
        .await;
    assert_eq!(enabled["attributeValue"], "false", "{enabled}");
    // The station can be a swap station (`Available`), it is not one now (`Enabled`).
    let answer = session.request_swap(1, "D").await;
    assert_eq!(answer["status"], "Rejected", "{answer}");
    assert_eq!(answer["statusInfo"]["reasonCode"], "NotEnabled", "{answer}");
    let refused = session
        .try_send(Command2::BatteryIn {
            evse: 1,
            serial: "B".to_owned(),
            soc: 50,
            soh: None,
            capacity_wh: None,
        })
        .await;
    assert!(refused.is_err(), "{refused:?}");
    // Cables work as usual.
    session
        .try_send(Command2::PlugIn { evse: 1 })
        .await
        .unwrap();
    session.stop().await;
}

#[tokio::test]
async fn a_2_0_1_station_has_no_battery_swap() {
    let csms = super::station2_support::v201_csms().await;
    csms.respond("BootNotification", |_| {
        Reply::Result(json!({"status": "Accepted", "currentTime": chrono::Utc::now().to_rfc3339(), "interval": 3600}))
    });
    for action in ["StatusNotification", "NotifyEvent", "TransactionEvent"] {
        csms.respond(action, |_| Reply::Result(json!({})));
    }
    let mut config = StationConfig::new(csms.url())
        .with_connectors(2)
        .with_heartbeat_interval_secs(3600)
        .without_persistence();
    config.ws_ping_interval_secs = 0;
    Protocol::V201
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V201;
    let session = Session::spawn(csms, config).await;
    let missing = session
        .get_variable(json!({"name": SWAP}), json!({"name": "Enabled"}))
        .await;
    assert_eq!(missing["attributeStatus"], "UnknownComponent", "{missing}");
    let refused = session.try_send(Command2::BatteryOut { evse: 1 }).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("OCPP 2.1")),
        "{refused:?}"
    );
    session.stop().await;
}

#[tokio::test]
async fn start_and_stop_points_are_fixed_and_the_soc_limits_are_checked() {
    let session = Session::start(true).await;
    for name in ["TxStartPoint", "TxStopPoint"] {
        let point = session
            .get_variable(json!({"name": "TxCtrlr"}), json!({"name": name}))
            .await;
        assert_eq!(point["attributeValue"], "EVConnected", "{point}");
        assert_eq!(
            session.set_variable("TxCtrlr", name, "Authorized").await,
            "Rejected"
        );
    }
    // The base report shows them read-only with `EVConnected` as the only value.
    let mark = session.csms.mark();
    let answer = call(
        &session.csms,
        "GetBaseReport",
        json!({"requestId": 7, "reportBase": "FullInventory"}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    session
        .call_after(mark, "NotifyReport", |p| p.get("tbc").is_none())
        .await;
    let items: Vec<Value> = session
        .csms
        .calls_since(mark)
        .into_iter()
        .filter(|call| call.action == "NotifyReport")
        .flat_map(|call| {
            call.payload["reportData"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    for name in ["TxStartPoint", "TxStopPoint"] {
        let item = items
            .iter()
            .find(|item| item["variable"]["name"] == name)
            .unwrap_or_else(|| panic!("{name} is reported"));
        let attribute = &item["variableAttribute"][0];
        assert_eq!(attribute["value"], "EVConnected", "{item}");
        assert_eq!(attribute["mutability"], "ReadOnly", "{item}");
        assert_eq!(item["variableCharacteristics"]["valuesList"], "EVConnected");
        assert_eq!(item["variableCharacteristics"]["dataType"], "MemberList");
    }
    assert!(items.iter().any(|item| {
        item["component"]["name"] == "BatteryCartridge"
            && item["component"]["evse"]["id"] == 2
            && item["variable"]["name"] == "SoC"
    }));
    // TC_S_104_CS: TargetSoc 80 and MaxSoc 90 are the defaults.
    assert_eq!(
        session.set_variable(SWAP, "TargetSoc", "91").await,
        "Rejected"
    );
    assert_eq!(session.set_variable(SWAP, "MaxSoc", "79").await, "Rejected");
    assert_eq!(
        session.set_variable(SWAP, "TargetSoc", "79").await,
        "Accepted"
    );
    assert_eq!(session.set_variable(SWAP, "MaxSoc", "79").await, "Accepted");
    // The plug commands are refused on a swap station.
    let refused = session.try_send(Command2::PlugIn { evse: 1 }).await;
    assert!(refused.is_err(), "{refused:?}");
    session.stop().await;
}

#[tokio::test]
async fn a_battery_charges_to_max_soc_and_ends_when_taken_out() {
    let session = Session::start(true).await;
    set_variables(&session.csms, &[(SWAP, "IdToken", None, "BSS-001")]).await;
    let mark = session.csms.mark();
    // 100 Wh: a percent takes a moment at the default power.
    session.battery_in(1, "BAT-1", 85, Some(100)).await;
    session.availability(mark, 1, "Occupied").await;
    let started = session.event(mark, |p| p["eventType"] == "Started").await;
    assert_eq!(started["triggerReason"], "CablePluggedIn", "{started}");
    assert_eq!(started["transactionInfo"]["chargingState"], "EVConnected");
    assert_eq!(started["evse"]["id"], 1);
    assert_eq!(
        started["idToken"],
        json!({"idToken": "BSS-001", "type": "Central"})
    );
    session
        .event(mark, |p| {
            p["transactionInfo"]["chargingState"] == "Charging"
        })
        .await;
    // S04.FR.04: periodic samples carry the SoC.
    let sample_mark = session.csms.mark();
    session
        .try_send(Command2::SampleMeter { evse: 1 })
        .await
        .unwrap();
    let periodic = session
        .event(sample_mark, |p| p["triggerReason"] == "MeterValuePeriodic")
        .await;
    assert!(
        soc_of(&periodic).is_some_and(|soc| soc >= 85.0),
        "{periodic}"
    );
    // S04.FR.06: at MaxSoc (90) the slot suspends, the transaction stays.
    let full = session
        .event(mark, |p| p["triggerReason"] == "EnergyLimitReached")
        .await;
    assert_eq!(full["transactionInfo"]["chargingState"], "SuspendedEVSE");
    assert_eq!(full["eventType"], "Updated");
    let snapshot = session
        .wait("the battery at 90%", |s| {
            s.battery_swap
                .batteries
                .first()
                .is_some_and(|b| b.soc == 90 && b.eligible)
        })
        .await;
    assert!(snapshot.evse(1).unwrap().transaction.is_some());
    let soc = session
        .get_variable(
            json!({"name": "BatteryCartridge", "evse": {"id": 1}}),
            json!({"name": "SoC"}),
        )
        .await;
    assert_eq!(soc["attributeValue"], "90", "{soc}");
    let mode = session
        .get_variable(
            json!({"name": "BatteryCartridge", "evse": {"id": 1}}),
            json!({"name": "WorkingMode"}),
        )
        .await;
    assert_eq!(mode["attributeValue"], "Full", "{mode}");
    // S04.FR.07
    let out_mark = session.csms.mark();
    let out = session.response(Command2::BatteryOut { evse: 1 }).await;
    assert_eq!(out["serial"], "BAT-1");
    assert_eq!(out["soc"], 90);
    let ended = session.event(out_mark, |p| p["eventType"] == "Ended").await;
    assert_eq!(ended["triggerReason"], "EVCommunicationLost", "{ended}");
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "EVDisconnected");
    assert_eq!(ended["transactionInfo"]["chargingState"], "Idle");
    session.availability(out_mark, 1, "Available").await;
    let empty = session
        .get_variable(
            json!({"name": "BatteryCartridge", "evse": {"id": 1}}),
            json!({"name": "Available"}),
        )
        .await;
    assert_eq!(empty["attributeValue"], "false");
    assert_eq!(calls_of(&session.csms, "BatterySwap"), NONE);
    session.stop().await;
}

#[tokio::test]
async fn without_an_id_token_the_slot_transaction_has_no_authorization() {
    let session = Session::start(true).await;
    let mark = session.csms.mark();
    session.battery_in(2, "BAT-2", 95, None).await;
    let started = session.event(mark, |p| p["eventType"] == "Started").await;
    assert_eq!(
        started["idToken"],
        json!({"idToken": "", "type": "NoAuthorization"}),
        "{started} {:?}",
        calls_of(&session.csms, "TransactionEvent")
    );
    // Already above MaxSoc: suspended at once.
    session
        .event(mark, |p| p["triggerReason"] == "EnergyLimitReached")
        .await;
    // Raising MaxSoc lets it charge again.
    let raise = session.csms.mark();
    assert_eq!(
        session.set_variable(SWAP, "MaxSoc", "100").await,
        "Accepted"
    );
    session
        .event(raise, |p| {
            p["transactionInfo"]["chargingState"] == "Charging"
        })
        .await;
    session.stop().await;
}

/// A swapped battery is not the ISO 15118 EV of the battery model: the slot transaction sends
/// no charging needs, its token carries no EVCCID and `ConnectedEV` shows no EV, even when the
/// station has a bidirectional ISO 15118-20 EV configured and V2X is on.
#[tokio::test]
async fn a_slot_transaction_ignores_the_iso15118_ev_model() {
    let csms = swap_csms().await;
    csms.respond("NotifyEVChargingNeeds", |_| {
        Reply::Result(json!({"status": "Accepted"}))
    });
    let mut config = v21(StationConfig::new(csms.url())
        .with_connectors(2)
        .with_call_timeout_ms(2_000)
        .with_heartbeat_interval_secs(3600)
        .without_persistence());
    config.ev = Some(EvConfig {
        initial_soc: 20,
        target_soc: 80,
        iso15118: EvIso15118::Iso20,
        max_discharge_w: Some(5_000),
        ..EvConfig::new(60_000)
    });
    let session = Session::spawn(csms, config).await;
    session.enable().await;
    assert_eq!(
        session
            .set_variable("ISO15118Ctrlr", "Enabled", "true")
            .await,
        "Accepted"
    );
    let answer = call(
        &session.csms,
        "SetVariables",
        json!({"setVariableData": [{
            "attributeValue": "true",
            "component": {"name": "V2XChargingCtrlr", "evse": {"id": 1}},
            "variable": {"name": "Enabled"},
        }]}),
    )
    .await;
    assert_eq!(
        answer["setVariableResult"][0]["attributeStatus"], "Accepted",
        "{answer}"
    );
    set_variables(&session.csms, &[(SWAP, "IdToken", None, "BSS-001")]).await;
    let mark = session.csms.mark();
    session.battery_in(1, "BAT-1", 50, Some(2_000)).await;
    let started = session
        .event(mark, |p| {
            p["eventType"] == "Started" && p["evse"]["id"] == 1
        })
        .await;
    assert_eq!(
        started["idToken"],
        json!({"idToken": "BSS-001", "type": "Central"}),
        "{started}"
    );
    // The events of slot 1 are delivered before the one of slot 2, and charging needs follow
    // their transaction's events at once: none came for slot 1.
    session.battery_in(2, "BAT-2", 50, Some(2_000)).await;
    session
        .event(mark, |p| {
            p["eventType"] == "Started" && p["evse"]["id"] == 2
        })
        .await;
    assert_eq!(calls_of(&session.csms, "NotifyEVChargingNeeds"), NONE);
    let available = session
        .get_variable(
            json!({"name": "ConnectedEV", "evse": {"id": 1}}),
            json!({"name": "Available"}),
        )
        .await;
    assert_eq!(available["attributeValue"], "false", "{available}");
    session.stop().await;
}

#[tokio::test]
async fn a_remote_swap_takes_the_empty_battery_and_hands_out_a_charged_one() {
    let session = Session::start(true).await;
    session.battery_in(1, "FULL-1", 95, None).await;
    let answer = session.request_swap(42, "DRIVER").await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    session
        .wait("the swap waits", |s| {
            s.battery_swap
                .swap
                .as_ref()
                .is_some_and(|swap| swap.request_id == 42 && swap.remote)
        })
        .await;
    let mark = session.csms.mark();
    let done = session.swap(None, vec![battery("EMPTY-9", 12)], true).await;
    assert_eq!(done["status"], "Accepted", "{done}");
    assert_eq!(done["phase"], "done");
    assert_eq!(done["in"][0]["evse"], 2);
    assert_eq!(done["out"][0]["serial"], "FULL-1");
    let battery_in = session
        .call_after(mark, "BatterySwap", |p| p["eventType"] == "BatteryIn")
        .await;
    assert_eq!(battery_in["requestId"], 42);
    assert_eq!(
        battery_in["idToken"],
        json!({"idToken": "DRIVER", "type": "ISO14443"})
    );
    assert_eq!(
        battery_in["batteryData"],
        json!([{"evseId": 2, "serialNumber": "EMPTY-9", "soC": 12, "soH": 100}])
    );
    session.availability(mark, 2, "Occupied").await;
    session
        .event(mark, |p| {
            p["eventType"] == "Started" && p["evse"]["id"] == 2
        })
        .await;
    let battery_out = session
        .call_after(mark, "BatterySwap", |p| p["eventType"] == "BatteryOut")
        .await;
    assert_eq!(battery_out["requestId"], 42);
    assert_eq!(battery_out["batteryData"][0]["evseId"], 1);
    assert_eq!(battery_out["batteryData"][0]["serialNumber"], "FULL-1");
    let ended = session.event(mark, |p| p["eventType"] == "Ended").await;
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "EVDisconnected");
    session.availability(mark, 1, "Available").await;
    let swaps = calls_of(&session.csms, "BatterySwap");
    assert_eq!(swaps.len(), 2, "{swaps:?}");
    assert_eq!(swaps[0]["eventType"], "BatteryIn");
    let snapshot = session
        .wait("the swap is over", |s| s.battery_swap.swap.is_none())
        .await;
    let serials: Vec<&str> = snapshot
        .battery_swap
        .batteries
        .iter()
        .map(|b| b.serial.as_str())
        .collect();
    assert_eq!(serials, ["EMPTY-9"]);
    session.stop().await;
}

#[tokio::test]
async fn a_remote_swap_without_a_charged_battery_is_rejected() {
    let session = Session::start(true).await;
    // TC_S_102_CS
    let answer = session.request_swap(1, "DRIVER").await;
    assert_eq!(answer["status"], "Rejected", "{answer}");
    assert_eq!(answer["statusInfo"]["reasonCode"], "NoBatteryAvailable");
    // Below TargetSoc the battery is not eligible yet (S04.FR.05).
    session.battery_in(1, "HALF", 50, None).await;
    let answer = session.request_swap(2, "DRIVER").await;
    assert_eq!(answer["status"], "Rejected", "{answer}");
    // A local swap is refused too (S03.FR.05), before anything is sent.
    let refused = session
        .swap(Some("DRIVER"), vec![battery("E", 5)], true)
        .await;
    assert_eq!(refused["status"], "Rejected", "{refused}");
    assert_eq!(refused["reason"], "NoBatteryAvailable");
    assert_eq!(calls_of(&session.csms, "Authorize"), NONE);
    assert_eq!(calls_of(&session.csms, "BatterySwap"), NONE);
    session.stop().await;
}

#[tokio::test]
async fn a_local_swap_is_authorized_and_ends_after_timeout_in() {
    let session = Session::start(true).await;
    set_variables(&session.csms, &[(SWAP, "Timeout", Some("In"), "1")]).await;
    session.battery_in(1, "FULL", 99, None).await;
    let waiting = session.swap(Some("LOCAL-1"), Vec::new(), true).await;
    assert_eq!(waiting["phase"], "waiting_for_batteries", "{waiting}");
    let authorize = calls_of(&session.csms, "Authorize");
    assert_eq!(authorize[0]["idToken"]["idToken"], "LOCAL-1");
    // S01.FR.02: no battery within Timeout[In].
    session
        .wait("the authorization ends", |s| s.battery_swap.swap.is_none())
        .await;
    let late = session
        .try_send(Command2::BatterySwap {
            id_token: None,
            token_type: None,
            batteries: vec![battery("LATE", 3)],
            take: true,
        })
        .await;
    assert!(late.is_err(), "{late:?}");
    assert_eq!(calls_of(&session.csms, "BatterySwap"), NONE);
    session.stop().await;
}

/// A cable EV or a cable transaction keeps the station from becoming a swap station: once it
/// is on, cables cannot be unplugged and the stop point is fixed, so the EVSE would be stuck.
#[tokio::test]
async fn the_mode_is_refused_while_a_cable_ev_is_plugged_in() {
    let session = Session::start(false).await;
    let enable = Command2::SetVariable {
        component: serde_json::from_value(json!({"name": SWAP})).unwrap(),
        variable: serde_json::from_value(json!({"name": "Enabled"})).unwrap(),
        value: "true".to_owned(),
    };
    let mark = session.csms.mark();
    session
        .try_send(Command2::PlugIn { evse: 2 })
        .await
        .unwrap();
    session
        .try_send(Command2::PresentToken {
            evse: Some(2),
            id_token: "TAG".to_owned(),
            token_type: kirby_ocpp_core::ocpp::v2::types::IdTokenType::Iso14443,
        })
        .await
        .unwrap();
    session.event(mark, |p| p["eventType"] == "Started").await;
    let answer = call(
        &session.csms,
        "SetVariables",
        json!({"setVariableData": [{
            "attributeValue": "true",
            "component": {"name": SWAP},
            "variable": {"name": "Enabled"},
        }]}),
    )
    .await;
    let result = &answer["setVariableResult"][0];
    assert_eq!(result["attributeStatus"], "Rejected", "{answer}");
    assert_eq!(
        result["attributeStatusInfo"]["reasonCode"], "Occupied",
        "{answer}"
    );
    assert!(
        result["attributeStatusInfo"]["additionalInfo"]
            .as_str()
            .is_some_and(|info| info.contains("EVSE 2")),
        "{answer}"
    );
    let refused = session.try_send(enable.clone()).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("EVSE 2")),
        "{refused:?}"
    );
    // The cable session ends as usual; then the mode can be turned on.
    session
        .try_send(Command2::Unplug { evse: 2 })
        .await
        .unwrap();
    session
        .wait("EVSE 2 free", |s| {
            s.evse(2)
                .is_some_and(|e| e.transaction.is_none() && !e.connectors[0].ev_connected)
        })
        .await;
    session.try_send(enable).await.unwrap();
    session.battery_in(2, "BAT-2", 50, None).await;
    session.stop().await;
}

#[tokio::test]
async fn a_rejected_token_does_not_swap() {
    let session = Session::start(true).await;
    session.csms.respond("Authorize", |_| {
        Reply::Result(json!({"idTokenInfo": {"status": "Blocked"}}))
    });
    session.battery_in(1, "FULL", 99, None).await;
    let refused = session.swap(Some("BAD"), vec![battery("E", 5)], true).await;
    assert_eq!(refused["status"], "Rejected", "{refused}");
    assert_eq!(refused["reason"], "Blocked", "{refused}");
    // The actor handles commands in order: no swap waits for batteries.
    session.assert_no_swap_waits().await;
    assert_eq!(calls_of(&session.csms, "BatterySwap"), NONE);
    session.stop().await;
}

#[tokio::test]
async fn a_local_swap_that_cannot_complete_is_refused_before_authorize() {
    let session = Session::start(true).await;
    session.battery_in(1, "FULL-1", 95, None).await;
    // S03.FR.05: one charged battery for two returned ones (and one empty slot).
    let refused = session
        .swap(Some("D"), vec![battery("A", 5), battery("B", 5)], true)
        .await;
    assert_eq!(refused["status"], "Rejected", "{refused}");
    assert_eq!(refused["reason"], "NoBatteryAvailable", "{refused}");
    session.assert_no_swap_waits().await;
    // No empty slot for the returned battery.
    session.battery_in(2, "FULL-2", 95, None).await;
    let error = session
        .try_send(Command2::BatterySwap {
            id_token: Some("D".to_owned()),
            token_type: None,
            batteries: vec![battery("C", 5)],
            take: true,
        })
        .await;
    assert!(
        error
            .as_ref()
            .is_err_and(|error| error.to_string().contains("empty slot")),
        "{error:?}"
    );
    session.assert_no_swap_waits().await;
    assert_eq!(calls_of(&session.csms, "Authorize"), NONE);
    assert_eq!(calls_of(&session.csms, "BatterySwap"), NONE);
    session.stop().await;
}

#[tokio::test]
async fn turning_the_mode_off_takes_the_batteries_out() {
    let session = Session::start(true).await;
    session.battery_in(1, "B-1", 50, None).await;
    let started = session.event(0, |p| p["eventType"] == "Started").await;
    let id = started["transactionInfo"]["transactionId"].clone();
    let mark = session.csms.mark();
    assert_eq!(
        session.set_variable(SWAP, "Enabled", "false").await,
        "Accepted"
    );
    session
        .event(mark, move |p| {
            p["eventType"] == "Ended" && p["transactionInfo"]["transactionId"] == id
        })
        .await;
    session
        .wait("no battery left", |s| {
            !s.battery_swap.enabled && s.battery_swap.batteries.is_empty()
        })
        .await;
    let cartridge = session
        .get_variable(
            json!({"name": "BatteryCartridge", "evse": {"id": 1}}),
            json!({"name": "Available"}),
        )
        .await;
    assert_eq!(cartridge["attributeValue"], "false", "{cartridge}");
    // The slot is a plain connector again.
    session
        .try_send(Command2::PlugIn { evse: 1 })
        .await
        .unwrap();
    session.stop().await;
}

/// The index of the first call of `action` since `mark` that matches `pred`.
fn position(
    csms: &MockCsms,
    mark: usize,
    action: &str,
    pred: impl Fn(&Value) -> bool,
) -> Option<usize> {
    csms.calls_since(mark)
        .iter()
        .position(|call| call.action == action && pred(&call.payload))
}

#[tokio::test]
async fn a_reset_starts_the_slot_transactions_after_the_new_boot() {
    let session = Session::start(true).await;
    session.battery_in(1, "KEEP", 95, None).await;
    let first = session.event(0, |p| p["eventType"] == "Started").await;
    let old = first["transactionInfo"]["transactionId"].clone();
    let mark = session.csms.mark();
    let answer = call(&session.csms, "Reset", json!({"type": "Immediate"})).await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    let id = old.clone();
    let ended = session
        .event(mark, move |p| {
            p["eventType"] == "Ended" && p["transactionInfo"]["transactionId"] == id
        })
        .await;
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "ImmediateReset");
    let id = old.clone();
    let new_tx = move |p: &Value| {
        p["eventType"] == "Started"
            && p["evse"]["id"] == 1
            && p["transactionInfo"]["transactionId"] != id
    };
    session.event(mark, new_tx.clone()).await;
    // S04.FR.11: the new transaction belongs to the new boot, and starts once.
    session
        .call_after(mark, "SecurityEventNotification", |p| {
            p["type"] == "ResetOrReboot"
        })
        .await;
    let boot = position(&session.csms, mark, "BootNotification", |_| true).unwrap();
    let started = position(&session.csms, mark, "TransactionEvent", &new_tx).unwrap();
    assert!(
        boot < started,
        "Started before the new boot: {:?}",
        session.csms.calls_since(mark)
    );
    let count = session
        .csms
        .calls_since(mark)
        .iter()
        .filter(|call| call.action == "TransactionEvent" && new_tx(&call.payload))
        .count();
    assert_eq!(count, 1);
    session.stop().await;
}

#[tokio::test]
async fn a_reboot_reports_the_offered_batteries_that_were_not_taken() {
    let session = Session::start(true).await;
    session.battery_in(1, "FULL", 99, None).await;
    let offered = session
        .swap(Some("DRIVER"), vec![battery("EMPTY", 5)], false)
        .await;
    assert_eq!(offered["phase"], "offered", "{offered}");
    let battery_in = session
        .call_after(0, "BatterySwap", |p| p["eventType"] == "BatteryIn")
        .await;
    let mark = session.csms.mark();
    let answer = call(&session.csms, "Reset", json!({"type": "Immediate"})).await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    // S03.FR.06: the CSMS would keep an orphan BatteryIn otherwise.
    let timed_out = session
        .call_after(mark, "BatterySwap", |p| {
            p["eventType"] == "BatteryOutTimeout"
        })
        .await;
    assert_eq!(timed_out["requestId"], battery_in["requestId"]);
    assert_eq!(timed_out["idToken"]["idToken"], "DRIVER");
    assert_eq!(timed_out["batteryData"][0]["serialNumber"], "FULL");
    session
        .wait("the swap is over", |s| s.battery_swap.swap.is_none())
        .await;
    session.stop().await;
}

impl Session {
    /// A swap step without `id_token` finds no swap waiting for batteries.
    async fn assert_no_swap_waits(&self) {
        let error = self
            .try_send(Command2::BatterySwap {
                id_token: None,
                token_type: None,
                batteries: vec![battery("PROBE", 5)],
                take: true,
            })
            .await;
        assert!(
            error
                .as_ref()
                .is_err_and(|error| error.to_string().contains("no battery swap is waiting")),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn batteries_not_taken_are_reported_after_timeout_out() {
    let session = Session::start(true).await;
    set_variables(&session.csms, &[(SWAP, "Timeout", Some("Out"), "1")]).await;
    session.battery_in(1, "FULL", 99, None).await;
    let offered = session
        .swap(Some("DRIVER"), vec![battery("EMPTY", 5)], false)
        .await;
    assert_eq!(offered["phase"], "offered", "{offered}");
    let mark = session.csms.mark();
    // S03.FR.06
    let timed_out = session
        .call_after(mark, "BatterySwap", |p| {
            p["eventType"] == "BatteryOutTimeout"
        })
        .await;
    let battery_in = &calls_of(&session.csms, "BatterySwap")[0];
    assert_eq!(timed_out["requestId"], battery_in["requestId"]);
    assert_eq!(timed_out["idToken"]["idToken"], "DRIVER");
    assert_eq!(timed_out["batteryData"][0]["serialNumber"], "FULL");
    assert_eq!(timed_out["batteryData"][0]["evseId"], 1);
    // The battery stays in its slot.
    let snapshot = session
        .wait("the swap is over", |s| s.battery_swap.swap.is_none())
        .await;
    assert_eq!(snapshot.battery_swap.batteries.len(), 2);
    session.stop().await;
}

async fn booted(config: &StationConfig) -> (Station2Handle, JoinHandle<()>) {
    let (station, task) = Station2::spawn(config.clone(), Arc::new(SystemClock));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    (station, task)
}

#[tokio::test]
async fn batteries_survive_a_restart_and_charge_in_new_transactions() {
    let dir = tempfile::tempdir().unwrap();
    let csms = swap_csms().await;
    let config = v21(persistent_config(&csms, dir.path()));
    let (station, task) = booted(&config).await;
    set_variables(&csms, &[(SWAP, "Enabled", None, "true")]).await;
    let response = timeout(
        STEP,
        station.send(Command2::BatteryIn {
            evse: 1,
            serial: "KEEP".to_owned(),
            soc: 30,
            soh: Some(88),
            capacity_wh: Some(50_000),
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let Outcome2::Response { payload } = response else {
        panic!("{response:?}");
    };
    let first = payload["transaction_id"].as_str().unwrap().to_owned();
    stop(&station, task).await;
    let mark = csms.mark();
    // S04.FR.11
    let (station, task) = booted(&config).await;
    let id = first.clone();
    let ended = csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            move |p| p["eventType"] == "Ended" && p["transactionInfo"]["transactionId"] == id,
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    let old = first.clone();
    let started = csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            move |p| {
                p["eventType"] == "Started"
                    && p["evse"]["id"] == 1
                    && p["transactionInfo"]["transactionId"] != old.as_str()
            },
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(started["triggerReason"], "CablePluggedIn");
    assert_eq!(started["transactionInfo"]["chargingState"], "EVConnected");
    let snapshot = wait_snapshot(&station, "the restored battery", |s| {
        s.battery_swap.batteries.len() == 1
    })
    .await;
    let restored = &snapshot.battery_swap.batteries[0];
    assert_eq!((restored.serial.as_str(), restored.soh), ("KEEP", 88));
    assert!(restored.soc >= 30);
    stop(&station, task).await;
    csms.shutdown().await;
}

async fn swap_response(station: &Station2Handle, command: Command2) -> Value {
    match timeout(STEP, station.send(command)).await.unwrap() {
        Ok(Outcome2::Response { payload }) => payload,
        other => panic!("expected a response, got {other:?}"),
    }
}

fn battery_in_command(evse: u32, serial: &str, soc: u8) -> Command2 {
    Command2::BatteryIn {
        evse,
        serial: serial.to_owned(),
        soc,
        soh: None,
        capacity_wh: None,
    }
}

#[tokio::test]
async fn swap_messages_wait_offline_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let csms = swap_csms().await;
    let config = v21(persistent_config(&csms, dir.path()));
    let (station, task) = booted(&config).await;
    set_variables(&csms, &[(SWAP, "Enabled", None, "true")]).await;
    swap_response(&station, battery_in_command(1, "FULL", 99)).await;
    let answer = call(
        &csms,
        "RequestBatterySwap",
        json!({"requestId": 7, "idToken": {"idToken": "DRIVER", "type": "ISO14443"}}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    timeout(STEP, station.send(Command2::Disconnect))
        .await
        .unwrap()
        .unwrap();
    let done = swap_response(
        &station,
        Command2::BatterySwap {
            id_token: None,
            token_type: None,
            batteries: vec![battery("EMPTY", 5)],
            take: true,
        },
    )
    .await;
    assert_eq!(done["phase"], "done", "{done}");
    wait_snapshot(&station, "two waiting requests", |s| {
        s.battery_swap.pending_messages >= 2
    })
    .await;
    stop(&station, task).await;
    assert_eq!(calls_of(&csms, "BatterySwap"), NONE);
    let mark = csms.mark();
    let (station, task) = booted(&config).await;
    let battery_in = csms
        .wait_for_call_after(mark, "BatterySwap", |p| p["eventType"] == "BatteryIn", STEP)
        .await
        .unwrap();
    assert_eq!(battery_in["requestId"], 7);
    assert_eq!(battery_in["batteryData"][0]["serialNumber"], "EMPTY");
    let battery_out = csms
        .wait_for_call_after(
            mark,
            "BatterySwap",
            |p| p["eventType"] == "BatteryOut",
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(battery_out["requestId"], 7);
    assert_eq!(battery_out["batteryData"][0]["serialNumber"], "FULL");
    let order: Vec<Value> = calls_of(&csms, "BatterySwap")
        .iter()
        .map(|p| p["eventType"].clone())
        .collect();
    assert_eq!(order, [json!("BatteryIn"), json!("BatteryOut")]);
    stop(&station, task).await;
    csms.shutdown().await;
}

#[tokio::test]
async fn an_offered_swap_is_reported_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let csms = swap_csms().await;
    let config = v21(persistent_config(&csms, dir.path()));
    let (station, task) = booted(&config).await;
    set_variables(&csms, &[(SWAP, "Enabled", None, "true")]).await;
    swap_response(&station, battery_in_command(1, "FULL", 99)).await;
    let offered = swap_response(
        &station,
        Command2::BatterySwap {
            id_token: Some("DRIVER".to_owned()),
            token_type: None,
            batteries: vec![battery("EMPTY", 5)],
            take: false,
        },
    )
    .await;
    assert_eq!(offered["phase"], "offered", "{offered}");
    let battery_in = csms
        .wait_for_call_after(0, "BatterySwap", |p| p["eventType"] == "BatteryIn", STEP)
        .await
        .unwrap();
    stop(&station, task).await;
    let mark = csms.mark();
    let (station, task) = booted(&config).await;
    // S03.FR.06: the swap does not survive the restart; the BatteryIn is closed.
    let timed_out = csms
        .wait_for_call_after(
            mark,
            "BatterySwap",
            |p| p["eventType"] == "BatteryOutTimeout",
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(timed_out["requestId"], battery_in["requestId"]);
    assert_eq!(timed_out["idToken"]["idToken"], "DRIVER");
    assert_eq!(timed_out["batteryData"][0]["serialNumber"], "FULL");
    assert_eq!(timed_out["batteryData"][0]["evseId"], 1);
    let snapshot = wait_snapshot(&station, "both batteries", |s| {
        s.battery_swap.batteries.len() == 2
    })
    .await;
    assert!(snapshot.battery_swap.swap.is_none());
    stop(&station, task).await;
    csms.shutdown().await;
}

/// A `BatterySwap` the CSMS has not answered yet stays in the state file: a crash before the
/// answer sends it again after the restart.
#[tokio::test]
async fn an_unanswered_battery_swap_stays_in_the_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let csms = swap_csms().await;
    // The unanswered request must not time out (and leave the pending list) while the test
    // reads the state file.
    let config = v21(persistent_config(&csms, dir.path())).with_call_timeout_ms(60_000);
    let (station, task) = booted(&config).await;
    set_variables(&csms, &[(SWAP, "Enabled", None, "true")]).await;
    swap_response(&station, battery_in_command(1, "FULL", 99)).await;
    csms.respond("BatterySwap", |_| Reply::Silence);
    let mark = csms.mark();
    let offered = swap_response(
        &station,
        Command2::BatterySwap {
            id_token: Some("DRIVER".to_owned()),
            token_type: None,
            batteries: vec![battery("EMPTY", 5)],
            take: false,
        },
    )
    .await;
    assert_eq!(offered["phase"], "offered", "{offered}");
    csms.wait_for_call_after(mark, "BatterySwap", |p| p["eventType"] == "BatteryIn", STEP)
        .await
        .unwrap();
    // The write that holds the inserted battery was made after the BatteryIn went out.
    let path = super::station2_persistence::store(dir.path())
        .path()
        .to_owned();
    let deadline = tokio::time::Instant::now() + STEP;
    let state = loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if let Ok(state) = serde_json::from_str::<Value>(&text)
            && state["battery_swap"]["batteries"]
                .as_array()
                .is_some_and(|batteries| batteries.iter().any(|b| b["serial"] == "EMPTY"))
        {
            break state;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the inserted battery is not in the state file: {text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    };
    let pending = &state["battery_swap"]["pending"];
    assert!(
        pending
            .as_array()
            .is_some_and(|pending| pending.iter().any(|p| p["eventType"] == "BatteryIn")),
        "{pending}"
    );
    stop(&station, task).await;
    csms.shutdown().await;
}

#[test]
fn the_example_in_the_docs_parses() {
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/scenarios.md");
    let text = std::fs::read_to_string(docs).expect("docs page");
    let example = text
        .split("run a battery swap station")
        .nth(1)
        .and_then(|section| section.split("```toml\n").nth(1))
        .and_then(|rest| rest.split("```").next())
        .expect("toml example");
    let scenario = Scenario::from_toml(&format!("name = \"t\"\nocpp_version = \"2.1\"\n{example}"))
        .expect("the documented example loads");
    let names: Vec<&str> = scenario.steps.iter().map(|s| s.action.name()).collect();
    assert_eq!(names, ["set_variable", "battery_in", "battery_swap"]);
}

#[test]
fn the_steps_are_2_1_only() {
    let body = "[[steps]]\naction = \"battery_swap\"\nid_token = \"D\"\nbatteries = [{ serial = \"B\", soc = 10 }]\n";
    let parse = |version: &str| {
        Scenario::from_toml(&format!(
            "name = \"t\"\nocpp_version = \"{version}\"\n{body}"
        ))
        .map_err(|e| e.to_string())
    };
    let scenario = parse("2.1").expect("a 2.1 step");
    match &scenario.steps[0].action {
        Action::V201(action) => assert!(matches!(
            &**action,
            Action2::BatterySwap { id_token: Some(token), batteries, take: true, .. }
                if token == "D" && batteries.len() == 1
        )),
        other => panic!("{other:?}"),
    }
    let error = parse("2.0.1").expect_err("2.1 only");
    assert!(error.contains("not available for OCPP 2.0.1"), "{error}");
    for (step, message) in [
        (
            "action = \"battery_in\"\nevse = 0\nserial = \"B\"\nsoc = 10",
            "`evse`",
        ),
        (
            "action = \"battery_in\"\nevse = 1\nserial = \"\"\nsoc = 10",
            "`serial`",
        ),
        (
            "action = \"battery_in\"\nevse = 1\nserial = \"B\"\nsoc = 101",
            "`soc`",
        ),
        (
            "action = \"battery_swap\"\nbatteries = [{ serial = \"B\", soc = 10, size = 1 }]",
            "size",
        ),
        ("action = \"battery_swap\"\ntake = false", "give `id_token`"),
    ] {
        let error = Scenario::from_toml(&format!(
            "name = \"t\"\nocpp_version = \"2.1\"\n[[steps]]\n{step}\n"
        ))
        .expect_err(step)
        .to_string();
        assert!(error.contains(message), "{step}: {error}");
    }
}
