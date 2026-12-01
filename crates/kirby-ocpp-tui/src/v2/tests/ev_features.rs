//! Tests of the battery swap, ISO 15118 charging needs, V2X setpoint and network profile
//! parts of the OCPP 2.x UI: catalogue entries, dimmed states, forms, commands, answers and
//! details lines.

#![allow(
    clippy::assert_is_empty,
    reason = "`assert!(effects.is_empty())` reads as \"nothing was sent\""
)]

use chrono::{TimeZone, Utc};
use crossterm::event::KeyCode;
use kirby_ocpp_core::ocpp::v2::messages::{ConnectorStatus, Mutability};
use kirby_ocpp_core::ocpp::v2::types::{ChargingState, IdTokenType};
use kirby_ocpp_core::station2::{
    BatteryInput, BatteryView, Command2, NetworkProfileView, Outcome2, SwapView,
    TransactionSnapshot, VariableView,
};
use serde_json::json;

use super::features::{
    app, app21, done, form_error, form_title, notice, press, press_code, render, sent, stream,
    text_of,
};
use crate::app::NoticeLevel;
use crate::v2::actions::{ActionId2, is_v21_only};
use crate::v2::feature_panes::{evse_lines, station_lines};
use crate::v2::{App2, Effect2, Mode2, Msg2, Tab2, update2};

fn battery(evse: u32, serial: &str, soc: u8, eligible: bool) -> BatteryView {
    BatteryView {
        evse,
        serial: serial.to_owned(),
        soc,
        soh: 100,
        capacity_wh: 2000,
        eligible,
    }
}

/// A 2.1 swap station: the mode on, a charged battery in slot 1, slot 2 empty.
fn swap_station() -> App2 {
    let mut a = app21();
    a.snapshot.battery_swap.enabled = true;
    a.snapshot.battery_swap.batteries = vec![battery(1, "BAT-0001", 95, true)];
    a
}

fn transaction() -> TransactionSnapshot {
    TransactionSnapshot {
        transaction_id: "tx-1".to_owned(),
        next_seq_no: 1,
        charging_state: ChargingState::Charging,
        id_token: Some("TOKEN".to_owned()),
        started_at: Utc.timestamp_millis_opt(1_700_000_000_000).unwrap(),
        energy_wh: 0,
        remote_start_id: None,
    }
}

/// A transaction with the EV plugged in on the EVSE at index `i`.
fn plugged_transaction(a: &mut App2, i: usize) {
    a.snapshot.evses[i].transaction = Some(transaction());
    a.snapshot.evses[i].connectors[0].ev_connected = true;
}

fn reason(a: &App2, id: ActionId2) -> Option<String> {
    a.reason_for2(id)
}

fn form_labels(a: &App2) -> Vec<&'static str> {
    match &a.mode {
        Mode2::Form(f) => f.fields.iter().map(|x| x.label).collect(),
        other => panic!("expected a form, found {}", other.name()),
    }
}

fn form_options(a: &App2, i: usize) -> (Vec<String>, usize) {
    match &a.mode {
        Mode2::Form(f) => (f.fields[i].options.clone(), f.fields[i].option),
        other => panic!("expected a form, found {}", other.name()),
    }
}

// ---- catalogue ----------------------------------------------------------------------

#[test]
fn battery_swap_is_2_1_only_and_the_needs_exist_on_both_versions() {
    let ids = |a: &App2| a.catalog.iter().map(|d| d.id).collect::<Vec<_>>();
    let older = ids(&app("ocpp2.0.1"));
    let newer = ids(&app21());
    for id in [
        ActionId2::BatteryIn,
        ActionId2::BatteryOut,
        ActionId2::BatterySwap,
    ] {
        assert!(is_v21_only(id), "{id:?}");
        assert!(!older.contains(&id) && newer.contains(&id), "{id:?}");
    }
    assert!(!is_v21_only(ActionId2::EvChargingNeeds));
    assert!(older.contains(&ActionId2::EvChargingNeeds));
    assert!(newer.contains(&ActionId2::EvChargingNeeds));
    // The battery keys do nothing on 2.0.1.
    let mut b = app("ocpp2.0.1");
    b.set_tab(Tab2::Evse);
    for k in ["i", "o", "s"] {
        assert!(press(&mut b, k).is_empty(), "{k}");
        assert!(matches!(b.mode, Mode2::Normal), "{k}");
    }
}

// ---- battery swap -------------------------------------------------------------------

#[test]
fn battery_actions_are_dimmed_while_the_mode_is_off() {
    let mut a = app21();
    for id in [
        ActionId2::BatteryIn,
        ActionId2::BatteryOut,
        ActionId2::BatterySwap,
    ] {
        assert_eq!(
            reason(&a, id).as_deref(),
            Some("battery swap is off (BatterySwapCtrlr.Enabled)"),
            "{id:?}"
        );
    }
    assert_eq!(reason(&a, ActionId2::PlugToggle), None);
    a.set_tab(Tab2::Evse);
    a.action_sel[Tab2::Evse.index()] = a
        .tab_actions()
        .iter()
        .position(|i| a.catalog[*i].id == ActionId2::BatteryIn)
        .unwrap();
    let text = render(&a, 80, 24);
    assert!(
        text.contains("Battery in...: disabled, battery swap is off"),
        "{text}"
    );
    // The key explains instead of opening the form.
    assert!(press(&mut a, "i").is_empty());
    assert!(matches!(a.mode, Mode2::Normal));
    assert!(notice(&a).0.contains("BatterySwapCtrlr.Enabled"));
}

#[test]
fn a_swap_station_dims_plug_and_says_why() {
    let mut a = swap_station();
    let why = reason(&a, ActionId2::PlugToggle).expect("dimmed");
    assert!(why.contains("slots take batteries"), "{why}");
    a.set_tab(Tab2::Evse);
    assert!(press(&mut a, "p").is_empty());
    assert_eq!(notice(&a).1, NoticeLevel::Error);
    let help = crate::v2::ui::help_sections2(&a)
        .iter()
        .flat_map(|s| s.lines.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(help.contains("Battery swap is on"), "{help}");
    assert!(help.contains("Battery swap..."), "{help}");
    // Battery out needs a battery somewhere, battery in an empty slot.
    assert_eq!(reason(&a, ActionId2::BatteryOut), None);
    a.snapshot.battery_swap.batteries.clear();
    assert_eq!(
        reason(&a, ActionId2::BatteryOut).as_deref(),
        Some("no slot has a battery")
    );
    a.snapshot.battery_swap.batteries =
        vec![battery(1, "A", 50, false), battery(2, "B", 50, false)];
    let full = "no slot can take a battery (all full or busy)";
    assert_eq!(reason(&a, ActionId2::BatteryIn).as_deref(), Some(full));
    // Like the station: an empty slot takes a battery only while it is Available and has no
    // transaction.
    a.snapshot.battery_swap.batteries = vec![battery(1, "A", 50, false)];
    assert_eq!(reason(&a, ActionId2::BatteryIn), None);
    a.snapshot.evses[1].connectors[0].status = ConnectorStatus::Faulted;
    assert_eq!(reason(&a, ActionId2::BatteryIn).as_deref(), Some(full));
    a.snapshot.evses[1].connectors[0].status = ConnectorStatus::Available;
    a.snapshot.evses[1].transaction = Some(transaction());
    assert_eq!(reason(&a, ActionId2::BatteryIn).as_deref(), Some(full));
}

#[test]
fn battery_in_opens_on_an_empty_slot_and_sends_the_battery() {
    let mut a = swap_station();
    a.set_tab(Tab2::Evse);
    // EVSE 1 is full: the form offers the empty slots and opens on the first.
    press(&mut a, "i");
    assert_eq!(form_title(&a), "Battery in");
    assert_eq!(form_options(&a, 0), (vec!["EVSE 2".to_owned()], 0));
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(label, "battery in");
    assert_eq!(
        commands,
        vec![Command2::BatteryIn {
            evse: 2,
            serial: "BAT-0002".to_owned(),
            soc: 95,
            soh: None,
            capacity_wh: None,
        }]
    );
    // Typed values replace the prefill; SoC and SoH are checked.
    press(&mut a, "i");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "X-1");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "101");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("SoC must be a whole number, 0 to 100")
    );
    press_code(&mut a, KeyCode::Backspace);
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "90");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "5000");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::BatteryIn {
            evse: 2,
            serial: "X-1".to_owned(),
            soc: 10,
            soh: Some(90),
            capacity_wh: Some(5000),
        }]
    );
    // The selected EVSE wins when its slot is empty.
    a.snapshot.battery_swap.batteries.clear();
    a.evse = 2;
    press(&mut a, "i");
    assert_eq!(
        form_options(&a, 0),
        (vec!["EVSE 1".to_owned(), "EVSE 2".to_owned()], 1)
    );
    // A faulted slot is not offered, and the serial opens on one no slot holds (a third EVSE
    // holds BAT-0002).
    press_code(&mut a, KeyCode::Esc);
    a.snapshot.evses.push(super::features::evse(3));
    a.snapshot.evses[0].connectors[0].status = ConnectorStatus::Faulted;
    a.snapshot.battery_swap.batteries = vec![battery(3, "BAT-0002", 50, false)];
    press(&mut a, "i");
    assert_eq!(form_options(&a, 0), (vec!["EVSE 2".to_owned()], 0));
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(
        matches!(&commands[..], [Command2::BatteryIn { evse: 2, serial, .. }] if serial == "BAT-0003"),
        "{commands:?}"
    );
}

#[test]
fn battery_out_lists_the_full_slots_and_words_the_answer() {
    let mut a = swap_station();
    a.snapshot.battery_swap.batteries = vec![
        battery(1, "BAT-\u{1b}[31m1", 95, true),
        battery(2, "BAT-0002", 40, false),
    ];
    a.evse = 2;
    a.set_tab(Tab2::Evse);
    press(&mut a, "o");
    assert_eq!(form_title(&a), "Battery out");
    let (options, picked) = form_options(&a, 0);
    assert_eq!(picked, 1);
    assert_eq!(options[1], "EVSE 2: BAT-0002 40%");
    assert!(!options[0].contains('\u{1b}'), "{options:?}");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(commands, vec![Command2::BatteryOut { evse: 2 }]);
    done(
        &mut a,
        &label,
        json!({"evse": 2, "serial": "BAT-0002", "soc": 40, "soh": 100}),
    );
    assert_eq!(
        notice(&a),
        (
            "Battery BAT-0002 (40%) out of EVSE 2".to_owned(),
            NoticeLevel::Success
        )
    );
    done(
        &mut a,
        "battery in",
        json!({"evse": 2, "transaction_id": "tx-\u{1b}9"}),
    );
    let (text, _) = notice(&a);
    assert!(
        text.starts_with("Battery in EVSE 2: transaction tx-"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text}");
}

#[test]
fn battery_swap_sends_the_token_the_battery_and_the_take() {
    let mut a = swap_station();
    a.last_token = "DRIVER-1".to_owned();
    a.set_tab(Tab2::Evse);
    press(&mut a, "s");
    assert_eq!(form_title(&a), "Battery swap");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(label, "battery swap");
    assert_eq!(
        commands,
        vec![Command2::BatterySwap {
            id_token: Some("DRIVER-1".to_owned()),
            token_type: Some(IdTokenType::Iso14443),
            batteries: vec![BatteryInput {
                serial: "BAT-0100".to_owned(),
                soc: 12,
                soh: None,
                capacity_wh: None,
            }],
            take: true,
        }]
    );
    // Batteries offered: the form opens without a token or a battery, on taking them.
    a.snapshot.battery_swap.swap = Some(SwapView {
        request_id: 3,
        remote: false,
        phase: "offered".to_owned(),
        inserted: vec![2],
        offered: vec![1],
        until: None,
    });
    press(&mut a, "s");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::BatterySwap {
            id_token: None,
            token_type: None,
            batteries: Vec::new(),
            take: true,
        }]
    );
    // Not taking them with nothing else to do is refused on the form.
    press(&mut a, "s");
    for _ in 0..5 {
        press_code(&mut a, KeyCode::Down);
    }
    press_code(&mut a, KeyCode::Right);
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert!(
        form_error(&a).is_some_and(|e| e.starts_with("nothing to do")),
        "{:?}",
        form_error(&a)
    );
    // A returned battery needs its SoC.
    press_code(&mut a, KeyCode::Esc);
    press(&mut a, "s");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "BAT-9");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Backspace);
    press_code(&mut a, KeyCode::Backspace);
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("give the SoC of the returned battery")
    );
    // After a swap the returned BAT-0100 sits in a slot: the next swap opens on a serial no
    // slot holds, which the station takes.
    press_code(&mut a, KeyCode::Esc);
    a.snapshot.battery_swap.swap = None;
    a.snapshot.battery_swap.batteries = vec![
        battery(1, "BAT-0100", 12, false),
        battery(2, "BAT-0101", 95, true),
    ];
    press(&mut a, "s");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(
        matches!(&commands[..], [Command2::BatterySwap { batteries, .. }]
            if batteries.len() == 1 && batteries[0].serial == "BAT-0102"),
        "{commands:?}"
    );
}

#[test]
fn battery_swap_answers_are_worded() {
    let mut a = swap_station();
    done(
        &mut a,
        "battery swap",
        json!({"status": "Accepted", "request_id": 3, "phase": "waiting_for_batteries",
            "in": [], "out": []}),
    );
    assert_eq!(
        notice(&a).0,
        "Battery swap #3 authorized: return the batteries with s"
    );
    done(
        &mut a,
        "battery swap",
        json!({"status": "Accepted", "request_id": 3, "phase": "offered",
            "in": [{"evse": 2, "serial": "BAT-0100", "soc": 12, "soh": 100}],
            "out": [{"evse": 1, "serial": "BAT-0001", "soc": 95, "soh": 100}]}),
    );
    assert_eq!(
        notice(&a).0,
        "Battery swap #3: BAT-0001 (EVSE 1) offered; s takes them"
    );
    done(
        &mut a,
        "battery swap",
        json!({"status": "Accepted", "request_id": 3, "phase": "done",
            "in": [{"evse": 2, "serial": "BAT-0100", "soc": 12, "soh": 100}],
            "out": [{"evse": 1, "serial": "BAT-0001", "soc": 95, "soh": 100}]}),
    );
    assert_eq!(
        notice(&a),
        (
            "Battery swap #3 done: in BAT-0100 (EVSE 2), out BAT-0001 (EVSE 1)".to_owned(),
            NoticeLevel::Success
        )
    );
    done(
        &mut a,
        "battery swap",
        json!({"status": "Rejected", "reason": "NoBatteryAvailable", "info": "no charged battery"}),
    );
    assert_eq!(
        notice(&a),
        (
            "Battery swap Rejected, NoBatteryAvailable: no charged battery".to_owned(),
            NoticeLevel::Error
        )
    );
}

#[test]
fn battery_swap_and_needs_can_be_cancelled_while_they_wait() {
    let last_action = |a: &App2| a.pending.last().and_then(|p| p.action.clone());
    let mut a = swap_station();
    a.set_tab(Tab2::Evse);
    // A swap with a token waits for its `Authorize`; the `BatterySwap` events are sent after
    // the answer, so a swap without a token waits for no CALL.
    a.last_token = "DRIVER-1".to_owned();
    press(&mut a, "s");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("Authorize"));
    a.last_token.clear();
    press(&mut a, "s");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(
        a.pending.last().map(|p| p.label.as_str()),
        Some("battery swap")
    );
    assert_eq!(last_action(&a), None);
    a.ev_iso15118 = true;
    plugged_transaction(&mut a, 0);
    a.set_tab(Tab2::Transaction);
    press(&mut a, "n");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("NotifyEVChargingNeeds"));
    press(&mut a, "W");
    press_code(&mut a, KeyCode::End);
    let effects = press(&mut a, "x");
    assert!(
        effects.iter().any(
            |e| matches!(e, Effect2::CancelCall { action } if action == "NotifyEVChargingNeeds")
        ),
        "{effects:?}"
    );
}

// ---- ISO 15118 charging needs -------------------------------------------------------

#[test]
fn ev_charging_needs_need_an_iso_15118_ev_with_a_transaction() {
    let mut a = app("ocpp2.0.1");
    assert_eq!(
        reason(&a, ActionId2::EvChargingNeeds).as_deref(),
        Some("no transaction on EVSE 1")
    );
    a.snapshot.evses[0].transaction = Some(transaction());
    a.ev_iso15118 = true;
    // A token started the transaction before the cable: no EV to speak yet.
    assert_eq!(
        reason(&a, ActionId2::EvChargingNeeds).as_deref(),
        Some("no EV plugged in at EVSE 1")
    );
    a.snapshot.evses[0].ev_needs_status = Some("Accepted".to_owned());
    assert_eq!(
        reason(&a, ActionId2::EvChargingNeeds).as_deref(),
        Some("no EV plugged in at EVSE 1")
    );
    a.snapshot.evses[0].ev_needs_status = None;
    a.snapshot.evses[0].connectors[0].ev_connected = true;
    a.ev_iso15118 = false;
    assert_eq!(
        reason(&a, ActionId2::EvChargingNeeds).as_deref(),
        Some("the EV does not speak ISO 15118 (--ev-iso15118)")
    );
    a.ev_iso15118 = true;
    assert_eq!(reason(&a, ActionId2::EvChargingNeeds), None);
    a.snapshot.variables = vec![VariableView {
        component: "ISO15118Ctrlr".to_owned(),
        instance: None,
        variable: "Enabled".to_owned(),
        value: Some("false".to_owned()),
        mutability: Mutability::ReadWrite,
    }];
    assert_eq!(
        reason(&a, ActionId2::EvChargingNeeds).as_deref(),
        Some("ISO15118Ctrlr.Enabled is off")
    );
    // Needs that went out prove the EV takes part, whatever the UI was told.
    a.ev_iso15118 = false;
    a.snapshot.evses[0].ev_needs_status = Some("Accepted".to_owned());
    assert_eq!(reason(&a, ActionId2::EvChargingNeeds), None);
}

#[test]
fn ev_charging_needs_send_the_new_departure_and_target() {
    let mut a = app21();
    a.ev_iso15118 = true;
    plugged_transaction(&mut a, 1);
    a.evse = 2;
    a.set_tab(Tab2::Transaction);
    press(&mut a, "n");
    assert_eq!(form_title(&a), "EV charging needs");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(label, "EV charging needs");
    assert_eq!(
        commands,
        vec![Command2::EvChargingNeeds {
            evse: 2,
            departure_s: None,
            target_soc: None,
        }]
    );
    press(&mut a, "n");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "7200");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "0");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("target SoC must be a whole number, 1 to 100")
    );
    press_code(&mut a, KeyCode::Backspace);
    press(&mut a, "80");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::EvChargingNeeds {
            evse: 2,
            departure_s: Some(7200),
            target_soc: Some(80),
        }]
    );
    done(&mut a, "EV charging needs", json!({"status": "Accepted"}));
    assert_eq!(
        notice(&a),
        (
            "EV charging needs: Accepted".to_owned(),
            NoticeLevel::Success
        )
    );
    // Needs that wait for the connection complete with `Done`.
    update2(
        &mut a,
        Msg2::CommandDone {
            label: "EV charging needs".to_owned(),
            show_response: false,
            result: Ok(Outcome2::Done),
        },
    );
    assert!(
        notice(&a).0.contains("wait for the connection"),
        "{:?}",
        notice(&a)
    );
}

// ---- V2X setpoint -------------------------------------------------------------------

#[test]
fn update_external_limit_takes_a_signed_setpoint() {
    let mut a = app21();
    a.set_tab(Tab2::Evse);
    press(&mut a, "u");
    assert!(form_labels(&a).iter().any(|l| l.starts_with("setpoint")));
    for _ in 0..5 {
        press_code(&mut a, KeyCode::Down);
    }
    press(&mut a, "-3000");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(
        matches!(
            commands.as_slice(),
            [Command2::UpdateExternalLimit { setpoint: Some(s), .. }] if (*s + 3000.0).abs() < 1e-9
        ),
        "{commands:?}"
    );
    press(&mut a, "u");
    for _ in 0..5 {
        press_code(&mut a, KeyCode::Down);
    }
    press(&mut a, "lots");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("setpoint must be a number (below 0 discharges)")
    );
}

// ---- close event stream -------------------------------------------------------------

/// The monitor choice follows the picked stream by id, also when the snapshot changed while
/// the form was open.
#[test]
fn close_event_stream_follows_the_picked_stream_by_id() {
    let mut a = app21();
    a.set_tab(Tab2::Data);
    a.snapshot.event_streams = vec![stream(5, "open"), stream(3, "monitor")];
    press(&mut a, "O");
    // The station reorders its streams (one closed and opened again) while the form is open.
    let mut snap = a.snapshot.clone();
    snap.event_streams = vec![stream(3, "monitor"), stream(5, "open")];
    update2(&mut a, Msg2::Snapshot(Box::new(snap)));
    assert_eq!(form_title(&a), "Close event stream");
    press_code(&mut a, KeyCode::Right);
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::CloseEventStream {
            id: 3,
            remove_monitor: true,
        }]
    );
}

// ---- details ------------------------------------------------------------------------

fn profile(slot: u8, url: &str, command_line: bool) -> NetworkProfileView {
    NetworkProfileView {
        slot,
        command_line,
        url: url.to_owned(),
        security_profile: if command_line { 0 } else { 2 },
        identity: Some("CP-2".to_owned()),
        has_password: true,
    }
}

#[test]
fn station_details_show_the_network_profiles_without_passwords() {
    let mut a = app21();
    // The command line alone adds nothing: the header shows its URL.
    a.snapshot.network.priority = vec![0];
    a.snapshot.network.profiles = vec![profile(0, "ws://localhost/ocpp", true)];
    assert!(station_lines(&a.snapshot).is_empty());
    a.snapshot.network.active_slot = 1;
    a.snapshot.network.priority = vec![1, 0];
    a.snapshot.network.profiles = vec![
        profile(0, "ws://localhost/ocpp", true),
        profile(1, "wss://csms-b.example/ocpp\u{1b}[2J", false),
    ];
    let lines = text_of(&station_lines(&a.snapshot));
    assert_eq!(
        lines,
        [
            "network          slot 1 active, priority 1, 0",
            "  slot 0         ws://localhost/ocpp, profile 0 (command line)",
            "  slot 1         wss://csms-b.example/ocpp\u{b7}[2J, profile 2",
        ]
    );
}

#[test]
fn station_details_show_the_batteries_and_the_swap_in_progress() {
    let mut a = swap_station();
    a.snapshot
        .battery_swap
        .batteries
        .push(battery(2, "BAT-0100", 12, false));
    a.snapshot.battery_swap.pending_messages = 2;
    a.snapshot.battery_swap.swap = Some(SwapView {
        request_id: 3,
        remote: true,
        phase: "waiting_for_batteries".to_owned(),
        inserted: vec![2],
        offered: Vec::new(),
        until: Some(Utc.timestamp_millis_opt(1_700_000_000_000).unwrap()),
    });
    let lines = text_of(&station_lines(&a.snapshot));
    assert_eq!(
        lines,
        [
            "battery swap     on, 2 batteries, 1 charged, 2 to send",
            "  EVSE 1         BAT-0001 95%, SoH 100%, charged",
            "  EVSE 2         BAT-0100 12%, SoH 100%",
            "swap in progress #3 waiting for batteries (in: EVSE 2) until 22:13:20",
        ]
    );
    a.snapshot.battery_swap.swap = None;
    a.snapshot.battery_swap.enabled = false;
    a.snapshot.battery_swap.batteries.clear();
    a.snapshot.battery_swap.pending_messages = 0;
    assert!(station_lines(&a.snapshot).is_empty());
}

#[test]
fn evse_details_show_v2x_needs_and_the_battery() {
    let mut a = swap_station();
    {
        let e = &mut a.snapshot.evses[0];
        e.transaction = Some(transaction());
        e.power_w = -3000.0;
        e.operation_mode = Some("CentralSetpoint".to_owned());
        e.export_wh = 1200;
        e.ev_needs_status = Some("Processing".to_owned());
    }
    assert_eq!(
        text_of(&evse_lines(&a.snapshot, 1)),
        [
            "power            -3.0 kW (discharging)",
            "operation mode   CentralSetpoint",
            "export           1200 Wh",
            "EV needs         Processing",
            "battery          BAT-0001 95%, SoH 100%, charged",
        ]
    );
    a.snapshot.evses[0].power_w = 7400.0;
    assert_eq!(
        text_of(&evse_lines(&a.snapshot, 1))[0],
        "power            7.4 kW"
    );
    // An idle EVSE without any of it shows nothing.
    assert!(evse_lines(&a.snapshot, 2).is_empty());
    a.set_tab(Tab2::Transaction);
    let text = render(&a, 120, 40);
    assert!(text.contains("7.4 kW"), "{text}");
    assert!(text.contains("CentralSetpoint"), "{text}");
    // At 80x24 the lines follow the transaction and the pane says that more follow.
    let text = render(&a, 80, 24);
    assert!(text.contains("more"), "{text}");
}

#[test]
fn every_new_form_fits_80x24() {
    let mut a = swap_station();
    a.ev_iso15118 = true;
    plugged_transaction(&mut a, 0);
    // Whole labels: none is cut at 80 columns.
    for (tab, k, labels) in [
        (
            Tab2::Evse,
            "i",
            vec![
                "slot",
                "serial number (1-50 characters)",
                "SoC, % (0-100)",
                "SoH, % (optional, default 100)",
                "capacity, Wh (optional)",
            ],
        ),
        (Tab2::Evse, "o", vec!["slot"]),
        (
            Tab2::Evse,
            "s",
            vec![
                "idToken (empty: swap of the CSMS)",
                "type",
                "returned battery serial (optional)",
                "returned battery SoC, %",
                "returned battery SoH, % (optional)",
                "take the offered batteries",
            ],
        ),
        (
            Tab2::Evse,
            "u",
            vec!["local generation", "setpoint (optional, <0 discharges)"],
        ),
        (
            Tab2::Transaction,
            "n",
            vec![
                "EVSE",
                "departure in, s (optional)",
                "target SoC, % (optional, 1-100)",
            ],
        ),
    ] {
        a.set_tab(tab);
        press(&mut a, k);
        let text = render(&a, 80, 24);
        for label in labels {
            assert!(text.contains(label), "{k}: {label} missing:\n{text}");
        }
        let _ = render(&a, 24, 8);
        press_code(&mut a, KeyCode::Esc);
        assert!(matches!(a.mode, Mode2::Normal));
    }
}
