//! Tests of the certificate, DER, event stream, payment and dynamic external limit actions:
//! their catalogue entries per version, forms, commands, answers and details lines.

#![allow(
    clippy::assert_is_empty,
    reason = "`assert!(effects.is_empty())` reads as \"nothing was sent\""
)]

use std::collections::BTreeMap;

use chrono::{TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use kirby_ocpp_core::StationConfig;
use kirby_ocpp_core::ocpp::v2::messages::{CertificateAction, ConnectorStatus, RegistrationStatus};
use kirby_ocpp_core::ocpp::v2::types::{Component, Evse, Variable};
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use kirby_ocpp_core::station2::{
    CertificateRequestKind, Command2, ConnectorSnapshot2, DerAlarmView, DerControlView,
    EventStreamView, EvseSnapshot, Outcome2, PaymentSession, SettlementOutcome, Snapshot2,
    WebPaymentView,
};
use kirby_ocpp_core::ws::ConnectionState;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;

use crate::app::NoticeLevel;
use crate::v2::actions::{ActionId2, is_v21_only};
use crate::v2::feature_forms::GRID_EVENT_FAULTS;
use crate::v2::feature_panes::{evse_lines, station_lines};
use crate::v2::{App2, Effect2, Mode2, Msg2, Tab2, draw2, update2};

pub(super) fn evse(id: u32) -> EvseSnapshot {
    EvseSnapshot {
        id,
        last_transaction: None,
        pending_authorization: None,
        operative: true,
        connectors: vec![ConnectorSnapshot2 {
            id: 1,
            status: ConnectorStatus::Available,
            ev_connected: false,
            socket_cable: None,
            fault: false,
        }],
        transaction: None,
        meter_wh: 0,
        ev_soc: None,
        reservation: None,
        offered_w: None,
        external_limit: false,
        bay_occupied: false,
        ev_ready: true,
        transaction_limit: None,
        limit_reached: None,
        total_cost: None,
        cost_currency: None,
        tariff_id: None,
        default_tariff_id: None,
        priority_charging: false,
        ev_needs_status: None,
        export_wh: 0,
        operation_mode: None,
        power_w: 0.0,
    }
}

fn snapshot(protocol: &str) -> Snapshot2 {
    let mut snap = Snapshot2::initial(&StationConfig::new("ws://localhost/ocpp"));
    snap.protocol = protocol.to_owned();
    snap.connection = ConnectionState::Connected;
    snap.registration = Some(RegistrationStatus::Accepted);
    snap.evses = vec![evse(1), evse(2)];
    snap
}

pub(super) fn app(protocol: &str) -> App2 {
    App2::new(snapshot(protocol), "ws://localhost/ocpp", "vendor")
}

pub(super) fn app21() -> App2 {
    app("ocpp2.1")
}

fn control(control_type: &str, active: bool) -> DerControlView {
    DerControlView {
        id: format!("ctl-{control_type}"),
        control_type: control_type.to_owned(),
        is_default: true,
        is_superseded: false,
        active,
        priority: 1,
        start_time: None,
        duration_s: None,
    }
}

pub(super) fn stream(id: u32, state: &str) -> EventStreamView {
    EventStreamView {
        id,
        variable_monitoring_id: id + 100,
        component: "EVSE".to_owned(),
        evse: Some(1),
        connector: None,
        variable: "Power".to_owned(),
        instance: None,
        sample_s: 5,
        interval: Some(60),
        values: None,
        state: state.to_owned(),
        buffered: 3,
    }
}

fn key(code: KeyCode) -> Msg2 {
    Msg2::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub(super) fn press(app: &mut App2, text: &str) -> Vec<Effect2> {
    let mut all = Vec::new();
    for c in text.chars() {
        all.extend(update2(app, key(KeyCode::Char(c))));
    }
    all
}

pub(super) fn press_code(app: &mut App2, code: KeyCode) -> Vec<Effect2> {
    update2(app, key(code))
}

/// The commands of the only send among `effects`, with its label and `show_response`.
pub(super) fn sent(effects: &[Effect2]) -> (String, Vec<Command2>, bool) {
    let sends: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect2::Send {
                label,
                commands,
                show_response,
            } => Some((label.clone(), commands.clone(), *show_response)),
            _ => None,
        })
        .collect();
    assert_eq!(sends.len(), 1, "{effects:?}");
    sends.into_iter().next().expect("one send")
}

pub(super) fn form_title(app: &App2) -> String {
    match &app.mode {
        Mode2::Form(f) => f.title.clone(),
        other => panic!("expected a form, found {}", other.name()),
    }
}

pub(super) fn form_error(app: &App2) -> Option<String> {
    match &app.mode {
        Mode2::Form(f) => f.fields.iter().find_map(|x| x.error.clone()),
        _ => None,
    }
}

pub(super) fn notice(app: &App2) -> (String, NoticeLevel) {
    let n = app.notice.as_ref().expect("a notice");
    (n.text.clone(), n.level)
}

pub(super) fn done(app: &mut App2, label: &str, payload: serde_json::Value) {
    update2(
        app,
        Msg2::CommandDone {
            label: label.to_owned(),
            show_response: true,
            result: Ok(Outcome2::Response { payload }),
        },
    );
}

pub(super) fn render(app: &App2, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
    term.draw(|f| draw2(f, app)).expect("draw");
    let buf = term.backend().buffer().clone();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- catalogue ----------------------------------------------------------------------

#[test]
fn certificates_are_offered_on_both_versions_and_the_2_1_actions_only_on_2_1() {
    let ids = |a: &App2| a.catalog.iter().map(|d| d.id).collect::<Vec<_>>();
    let older = ids(&app("ocpp2.0.1"));
    let newer = ids(&app21());
    for id in [
        ActionId2::RequestCertificate,
        ActionId2::CertificateStatus,
        ActionId2::EvCertificate,
    ] {
        assert!(older.contains(&id) && newer.contains(&id), "{id:?}");
        assert!(!is_v21_only(id));
    }
    for id in [
        ActionId2::DerAlarm,
        ActionId2::UpdateExternalLimit,
        ActionId2::PayByCard,
        ActionId2::ValidateVatNumber,
        ActionId2::WebPaymentUrl,
        ActionId2::OpenEventStream,
        ActionId2::CloseEventStream,
    ] {
        assert!(is_v21_only(id), "{id:?}");
        assert!(!older.contains(&id), "{id:?}");
        assert!(newer.contains(&id), "{id:?}");
    }
}

#[test]
fn the_2_1_keys_do_nothing_on_2_0_1() {
    let mut a = app("ocpp2.0.1");
    a.snapshot.der_controls = vec![control("FreqDroop", true)];
    a.snapshot.event_streams = vec![stream(1, "open")];
    for (tab, keys) in [
        (Tab2::Station, "A"),
        (Tab2::Evse, "u"),
        (Tab2::Transaction, "yVu"),
        (Tab2::Data, "oO"),
    ] {
        a.set_tab(tab);
        for k in keys.chars() {
            assert!(press(&mut a, &k.to_string()).is_empty(), "{k}");
            assert!(
                matches!(a.mode, Mode2::Normal),
                "{k} opened {}",
                a.mode.name()
            );
        }
    }
}

#[test]
fn the_help_lists_the_new_actions_of_the_tab() {
    let help = |a: &App2| {
        crate::v2::ui::help_sections2(a)
            .iter()
            .flat_map(|s| s.lines.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut a = app21();
    a.set_tab(Tab2::Data);
    let text = help(&a);
    assert!(text.contains("periodic event streams"), "{text}");
    assert!(text.contains("Open event stream"), "{text}");
    a.set_tab(Tab2::Transaction);
    let text = help(&a);
    // `p` of the flow line plugs in on the EVSE tab; paying by card has its own letter.
    assert!(
        text.lines()
            .any(|l| l.starts_with('y') && l.ends_with("Pay by card...")),
        "{text}"
    );
    let mut b = app("ocpp2.0.1");
    b.set_tab(Tab2::Data);
    assert!(!help(&b).contains("event stream"));
}

#[test]
fn the_new_actions_appear_in_the_palette_by_name() {
    let mut a = app21();
    press(&mut a, ":");
    press(&mut a, "web payment");
    let effects = press_code(&mut a, KeyCode::Enter);
    assert!(effects.is_empty());
    assert_eq!(form_title(&a), "Web payment URL");
}

// ---- certificates -------------------------------------------------------------------

#[test]
fn request_certificate_sends_the_chosen_kind_and_waits_for_sign_certificate() {
    let mut a = app("ocpp2.0.1");
    press(&mut a, "C");
    assert_eq!(form_title(&a), "Request certificate");
    press_code(&mut a, KeyCode::Right);
    let effects = press_code(&mut a, KeyCode::Enter);
    let (label, commands, _) = sent(&effects);
    assert_eq!(
        commands,
        vec![Command2::RequestCertificate {
            certificate_type: CertificateRequestKind::V2g
        }]
    );
    assert_eq!(
        a.pending.last().and_then(|p| p.action.as_deref()),
        Some("SignCertificate")
    );
    done(&mut a, &label, json!({"status": "Rejected"}));
    assert_eq!(
        notice(&a),
        (
            "Request certificate: Rejected".to_owned(),
            NoticeLevel::Error
        )
    );
}

#[test]
fn certificate_status_is_sent_at_once_and_shows_the_answer() {
    let mut a = app("ocpp2.0.1");
    let effects = press(&mut a, "O");
    let (label, commands, show) = sent(&effects);
    assert_eq!(commands, vec![Command2::CertificateStatus]);
    assert!(show);
    done(&mut a, &label, json!({"status": "Accepted"}));
    assert!(matches!(a.mode, Mode2::Detail(_)));
}

#[test]
fn ev_certificate_needs_base64_and_takes_max_chains_on_2_1_only() {
    let mut a = app("ocpp2.0.1");
    press(&mut a, "E");
    assert_eq!(form_title(&a), "EV contract certificate");
    press(&mut a, "not base64!");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("the EXI request must be base64")
    );
    for _ in 0.."not base64!".len() {
        press_code(&mut a, KeyCode::Backspace);
    }
    press(&mut a, "QUJD");
    let (_, commands, show) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(show);
    assert_eq!(
        commands,
        vec![Command2::EvCertificate {
            action: CertificateAction::Install,
            exi_request: "QUJD".to_owned(),
            schema_version: None,
            max_chains: None,
        }]
    );
    let mut b = app21();
    press(&mut b, "E");
    match &b.mode {
        Mode2::Form(f) => assert_eq!(f.fields.len(), 4),
        other => panic!("{}", other.name()),
    }
    press(&mut b, "QUJD");
    press_code(&mut b, KeyCode::Down);
    press_code(&mut b, KeyCode::Down);
    press(&mut b, "2");
    let (_, commands, _) = sent(&press_code(&mut b, KeyCode::Enter));
    assert!(matches!(
        commands.as_slice(),
        [Command2::EvCertificate {
            max_chains: Some(2),
            ..
        }]
    ));
}

// ---- DER ----------------------------------------------------------------------------

#[test]
fn der_alarm_needs_an_active_control_and_lists_its_types() {
    let mut a = app21();
    a.snapshot.der_controls = vec![control("FreqWatt", false)];
    assert_eq!(
        a.reason_for2(ActionId2::DerAlarm).as_deref(),
        Some("no DER control is active")
    );
    a.snapshot.der_controls = vec![
        control("FreqDroop", true),
        control("FreqDroop", true),
        control("Gradients", true),
        control("FreqWatt", false),
    ];
    press(&mut a, "A");
    match &a.mode {
        Mode2::Form(f) => assert_eq!(f.fields[0].options, ["FreqDroop", "Gradients"]),
        other => panic!("{}", other.name()),
    }
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::DerAlarm {
            control_type: "FreqDroop".to_owned(),
            grid_event_fault: "CurrentImbalance".to_owned(),
            ended: false,
            extra_info: None,
        }]
    );
    assert_eq!(
        a.pending.last().and_then(|p| p.action.as_deref()),
        Some("NotifyDERAlarm")
    );
}

#[test]
fn der_alarm_in_force_opens_on_its_end() {
    let mut a = app21();
    a.snapshot.der_controls = vec![control("FreqDroop", true), control("Gradients", true)];
    a.snapshot.der_alarm = Some(DerAlarmView {
        control_type: "Gradients".to_owned(),
        grid_event_fault: "OverVoltage".to_owned(),
        since: Utc::now(),
    });
    press(&mut a, "A");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::DerAlarm {
            control_type: "Gradients".to_owned(),
            grid_event_fault: "OverVoltage".to_owned(),
            ended: true,
            extra_info: None,
        }]
    );
}

#[test]
fn the_grid_event_faults_are_the_2_1_schema_values() {
    let schemas = SchemaRegistry::for_protocol(Protocol::V21).expect("schemas");
    for fault in GRID_EVENT_FAULTS {
        let payload = json!({
            "controlType": "FreqDroop",
            "gridEventFault": fault,
            "timestamp": "2026-01-01T00:00:00Z",
        });
        assert!(
            schemas.validate_request("NotifyDERAlarm", &payload).is_ok(),
            "{fault}"
        );
    }
}

// ---- external limits ----------------------------------------------------------------

#[test]
fn external_limit_has_a_kind_on_2_1_only() {
    let mut a = app("ocpp2.0.1");
    a.set_tab(Tab2::Evse);
    press(&mut a, "l");
    match &a.mode {
        Mode2::Form(f) => assert_eq!(f.fields.len(), 3),
        other => panic!("{}", other.name()),
    }
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(matches!(
        commands.as_slice(),
        [Command2::SetExternalLimit {
            local_generation: false,
            ..
        }]
    ));
    let mut b = app21();
    b.set_tab(Tab2::Evse);
    press(&mut b, "l");
    for _ in 0..3 {
        press_code(&mut b, KeyCode::Down);
    }
    press_code(&mut b, KeyCode::Right);
    let (label, commands, _) = sent(&press_code(&mut b, KeyCode::Enter));
    assert_eq!(label, "set local generation");
    assert!(matches!(
        commands.as_slice(),
        [Command2::SetExternalLimit {
            evse: 0,
            local_generation: true,
            ..
        }]
    ));
}

#[test]
fn update_external_limit_sends_the_dynamic_update() {
    let mut a = app21();
    a.set_tab(Tab2::Evse);
    press(&mut a, "u");
    assert_eq!(form_title(&a), "Update external limit");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::UpdateExternalLimit {
            evse: 0,
            profile_id: None,
            limit: Some(11000.0),
            unit: None,
            local_generation: false,
            setpoint: None,
        }]
    );
    // A profile id (external ones are negative), 0 W renews nothing but is a valid limit.
    press(&mut a, "u");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "-3");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "0");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Right);
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Right);
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert!(matches!(
        commands.as_slice(),
        [Command2::UpdateExternalLimit {
            profile_id: Some(-3),
            limit: Some(l),
            unit: Some(_),
            local_generation: true,
            ..
        }] if *l == 0.0
    ));
    press(&mut a, "u");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "-1");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("limit must be a number, 0 or more")
    );
}

#[test]
fn external_limits_and_card_payments_can_be_cancelled_while_they_wait() {
    let last_action = |a: &App2| a.pending.last().and_then(|p| p.action.clone());
    let mut a = app21();
    a.set_tab(Tab2::Evse);
    press(&mut a, "l");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("NotifyChargingLimit"));
    press(&mut a, "u");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("NotifyChargingLimit"));
    press(&mut a, "L");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("ClearedChargingLimit"));
    a.set_tab(Tab2::Transaction);
    press(&mut a, "y");
    press_code(&mut a, KeyCode::Enter);
    assert_eq!(last_action(&a).as_deref(), Some("Authorize"));
    // `x` in the pending list cancels the card payment's Authorize.
    press(&mut a, "W");
    press_code(&mut a, KeyCode::End);
    let effects = press(&mut a, "x");
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect2::CancelCall { action } if action == "Authorize")),
        "{effects:?}"
    );
}

// ---- payment ------------------------------------------------------------------------

#[test]
fn pay_by_card_uses_the_selected_evse_and_words_the_answer() {
    let mut a = app21();
    a.set_tab(Tab2::Transaction);
    press(&mut a, "y");
    assert_eq!(form_title(&a), "Pay by card");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "PSP-1");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Right);
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::PayByCard {
            evse: Some(1),
            psp_ref: Some("PSP-1".to_owned()),
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Rejected,
        }]
    );
    done(
        &mut a,
        &label,
        json!({"status": "Accepted", "transaction_id": "tx-1", "evse": 1, "psp_ref": "PSP-1"}),
    );
    assert_eq!(
        notice(&a),
        (
            "Card payment PSP-1 accepted on EVSE 1; transaction tx-1 runs".to_owned(),
            NoticeLevel::Success
        )
    );
    done(
        &mut a,
        &label,
        json!({"status": "Invalid", "transaction_id": null, "evse": 1, "psp_ref": "PSP-1"}),
    );
    assert_eq!(
        notice(&a),
        (
            "Card payment PSP-1 on EVSE 1: Invalid".to_owned(),
            NoticeLevel::Error
        )
    );
}

fn payment_terminal(a: &mut App2, enabled: &str) {
    a.snapshot.variables = vec![kirby_ocpp_core::station2::VariableView {
        component: "PaymentCtrlr".to_owned(),
        instance: None,
        variable: "Enabled".to_owned(),
        value: Some(enabled.to_owned()),
        mutability: kirby_ocpp_core::ocpp::v2::messages::Mutability::ReadWrite,
    }];
}

#[test]
fn an_approved_card_payment_without_a_transaction_does_not_assume_an_unplugged_ev() {
    let mut a = app21();
    a.set_tab(Tab2::Transaction);
    let connector = &mut a.snapshot.evses[0].connectors[0];
    connector.ev_connected = true;
    connector.socket_cable = Some(kirby_ocpp_core::station2::SocketCable::LockFailed);
    press(&mut a, "y");
    let (label, _, _) = sent(&press_code(&mut a, KeyCode::Enter));
    done(
        &mut a,
        &label,
        json!({"status": "Accepted", "transaction_id": null, "evse": 1, "psp_ref": "PSP-1"}),
    );
    let text = notice(&a).0;
    assert!(text.contains("No transaction started"), "{text}");
    assert!(!text.contains("plugged in"), "{text}");
}

#[test]
fn pay_by_card_is_dimmed_while_the_payment_terminal_is_off_and_says_how_to_enable_it() {
    let mut a = app21();
    payment_terminal(&mut a, "false");
    let reason = a.reason_for2(ActionId2::PayByCard).expect("dimmed");
    assert!(reason.contains("PaymentCtrlr.Enabled"), "{reason}");
    assert!(reason.contains("1 then K"), "{reason}");
    a.set_tab(Tab2::Transaction);
    assert!(press(&mut a, "y").is_empty());
    assert!(matches!(a.mode, Mode2::Normal), "no form opens");
    assert_eq!(
        notice(&a),
        (crate::app::capitalize(&reason), NoticeLevel::Error)
    );
    payment_terminal(&mut a, "true");
    assert_eq!(a.reason_for2(ActionId2::PayByCard), None);
}

#[test]
fn a_concurrent_tx_answer_is_explained_in_words() {
    let mut a = app21();
    a.set_tab(Tab2::Transaction);
    press(&mut a, "y");
    let (label, _, _) = sent(&press_code(&mut a, KeyCode::Enter));
    done(
        &mut a,
        &label,
        json!({"status": "ConcurrentTx", "transaction_id": null, "evse": 1, "psp_ref": "PSP-9"}),
    );
    let (text, level) = notice(&a);
    assert_eq!(level, NoticeLevel::Error);
    assert!(
        text.starts_with("Card payment PSP-9 on EVSE 1: ConcurrentTx"),
        "{text}"
    );
    // Both meanings: the CSMS says the token is busy elsewhere (the spec's meaning), the
    // station says another token holds the EVSE (C01.FR.23).
    assert!(
        text.contains("the token is already in another transaction, or another token holds EVSE 1"),
        "{text}"
    );
    assert_eq!(
        crate::v2::update::status_in_words("ConcurrentTx", None),
        "ConcurrentTx (the token is already in another transaction, or another token holds the EVSE)"
    );
}

// ---- remote start waiting for the EV ---------------------------------------------------

#[test]
fn narrow_headers_keep_the_active_tab_and_the_restart_key() {
    let mut a = app21();
    for tab in Tab2::ALL {
        a.set_tab(tab);
        let text = render(&a, 24, 8);
        let status = text.lines().next().unwrap();
        assert!(
            status.contains("connected") && status.contains("Accepted"),
            "{text}"
        );
        let label = format!("{} {}", tab.index() + 1, tab.title());
        assert!(text.lines().nth(2).unwrap().contains(&label), "{text}");
    }
    a.snapshot.powered_off = true;
    let text = render(&a, 24, 8);
    let status = text.lines().next().unwrap();
    assert!(
        status.contains("Power off") && status.contains("1 P to restart"),
        "{text}"
    );
}

#[test]
fn the_power_confirmation_fits_the_terminal() {
    let mut a = app21();
    press(&mut a, "1P");
    for (w, h) in [(24, 8), (47, 16), (80, 24), (140, 42)] {
        let text = render(&a, w, h);
        assert!(
            text.contains("Charging") && text.contains("stops."),
            "{text}"
        );
        assert!(
            text.contains("restart.") && text.contains("[y/N]"),
            "{text}"
        );
    }
}

#[test]
fn narrow_action_titles_keep_the_full_selection_count() {
    let mut a = app21();
    press(&mut a, "6");
    for (key, selected) in [(KeyCode::Home, 1), (KeyCode::End, a.tab_actions().len())] {
        press_code(&mut a, key);
        let text = render(&a, 24, 8);
        let count = format!("{selected}/{}", a.tab_actions().len());
        assert!(text.lines().nth(3).unwrap().contains(&count), "{text}");
    }
}

#[test]
fn the_master_pass_choice_fits_the_smallest_terminal() {
    let mut a = app21();
    let mut snap = a.snapshot.clone();
    snap.master_pass_evses = vec![1, 2];
    update2(&mut a, Msg2::Snapshot(Box::new(snap)));
    let text = render(&a, 24, 8);
    assert!(text.contains("All transactions"), "{text}");
    assert!(text.contains("Esc"), "{text}");
    assert!(
        text.lines().any(|l| l.starts_with("┌Master pass")),
        "{text}"
    );
}

#[test]
fn station_power_requires_confirmation_and_has_a_restart_key() {
    let mut app = app21();
    assert!(press(&mut app, "1P").is_empty());
    assert!(matches!(app.mode, Mode2::Confirm(_)));
    assert!(press_code(&mut app, KeyCode::Esc).is_empty());
    assert_eq!(sent(&press(&mut app, "Py")).1, [Command2::PowerOff]);
    let mut snap = app.snapshot.clone();
    snap.powered_off = true;
    update2(&mut app, Msg2::Snapshot(Box::new(snap)));
    assert!(render(&app, 120, 35).contains("Power off"));
    assert!(press(&mut app, "b").is_empty());
    assert_eq!(sent(&press(&mut app, "P")).1, [Command2::PowerOn]);
}

fn remote_start_accepted(a: &mut App2) {
    let mut snap = a.snapshot.clone();
    snap.evses[0].pending_authorization = Some(kirby_ocpp_core::station2::PendingAuthorization {
        id_token: "RTAG21".to_owned(),
        remote_start_id: Some(7),
        expires_at: Some(Utc::now() + chrono::Duration::seconds(60)),
    });
    update2(a, Msg2::Snapshot(Box::new(snap)));
}

#[test]
fn short_terminals_show_the_selected_evse_and_its_wait() {
    let mut a = app21();
    remote_start_accepted(&mut a);
    press(&mut a, "3");
    assert!(render(&a, 24, 8).contains("a Authorize token"));
    press_code(&mut a, KeyCode::Left);
    press_code(&mut a, KeyCode::Left);
    for (w, h) in [(24, 8), (47, 16), (80, 16), (110, 16), (80, 17)] {
        let text = render(&a, w, h);
        assert!(text.contains("│1    Available"), "{text}");
        assert!(text.contains("EV wait"), "{text}");
    }
}

#[test]
fn a_remote_start_on_another_evse_explains_how_to_select_it() {
    let mut a = app21();
    press(&mut a, "]");
    remote_start_accepted(&mut a);
    let text = notice(&a).0;
    assert!(
        text.contains("select EVSE 1") && text.contains("[ ]"),
        "{text}"
    );
    assert_eq!(a.evse, 2);
}

#[test]
fn an_accepted_remote_start_without_a_cable_shows_that_it_waits_for_the_ev() {
    let mut a = app21();
    remote_start_accepted(&mut a);
    let (text, _) = notice(&a);
    assert!(text.starts_with("Remote start #7 for RTAG21"), "{text}");
    assert!(text.contains("waiting for the EV"), "{text}");
    // The panes and the header say it after the status line is gone.
    a.notice = None;
    a.set_tab(Tab2::Transaction);
    let screen = render(&a, 80, 24);
    assert!(screen.contains("waiting for the EV"), "{screen}");
    assert!(screen.contains("RTAG21"), "{screen}");
    assert!(screen.contains("s left"), "{screen}");
    assert!(screen.contains("EV wait"), "the EVSE list:\n{screen}");
    let wide = render(&a, 160, 48);
    assert!(wide.contains("EVSE 1 waits for the EV"), "{wide}");
    // The transaction starts when the EV is plugged in: the wait is over.
    let mut snap = a.snapshot.clone();
    snap.evses[0].connectors[0].ev_connected = true;
    update2(&mut a, Msg2::Snapshot(Box::new(snap)));
    assert!(!render(&a, 80, 24).contains("waiting for the EV"));
}

#[test]
fn only_the_snapshot_can_end_the_wait() {
    let mut a = app21();
    remote_start_accepted(&mut a);
    a.notice = None;
    a.set_tab(Tab2::Transaction);
    assert!(render(&a, 80, 24).contains("waiting for the EV"));
    update2(
        &mut a,
        Msg2::Event(kirby_ocpp_core::station::Event::Log(
            kirby_ocpp_core::station::LogRecord {
                ts: Utc::now(),
                level: kirby_ocpp_core::station::LogLevel::Warn,
                text: "EV did not connect to EVSE 1 in time: authorization dropped".to_owned(),
            },
        )),
    );
    assert!(render(&a, 80, 24).contains("waiting for the EV"));
    let mut next = a.snapshot.clone();
    next.evses[0].pending_authorization = None;
    update2(&mut a, Msg2::Snapshot(Box::new(next)));
    assert!(!render(&a, 80, 24).contains("waiting for the EV"));
}

#[test]
fn a_local_authorization_already_in_the_snapshot_survives_startup() {
    let mut a = app21();
    let mut initial = a.snapshot.clone();
    initial.evses[0].pending_authorization =
        Some(kirby_ocpp_core::station2::PendingAuthorization {
            id_token: "LOCAL".to_owned(),
            remote_start_id: None,
            expires_at: None,
        });
    a = App2::new(initial, "ws://localhost", "vendor");
    a.set_tab(Tab2::Transaction);
    assert!(render(&a, 80, 24).contains("token LOCAL"));
    assert_eq!(a.ev_waits.waits.len(), 1);
}

#[test]
fn a_fault_on_the_evse_ends_the_wait() {
    // The station drops a waiting authorization on a fault without a log line.
    let mut a = app21();
    remote_start_accepted(&mut a);
    a.notice = None;
    a.set_tab(Tab2::Transaction);
    assert!(render(&a, 80, 24).contains("waiting for the EV"));
    let mut snap = a.snapshot.clone();
    snap.evses[0].connectors[0].fault = true;
    snap.evses[0].connectors[0].status =
        kirby_ocpp_core::ocpp::v2::messages::ConnectorStatus::Faulted;
    update2(&mut a, Msg2::Snapshot(Box::new(snap)));
    let screen = render(&a, 80, 24);
    assert!(!screen.contains("waiting for the EV"), "{screen}");
    assert!(!screen.contains("EV wait"), "{screen}");
    assert!(a.ev_waits.waits.is_empty());
}

#[test]
fn vat_number_is_required_and_goes_to_the_selected_evse() {
    let mut a = app21();
    a.set_tab(Tab2::Transaction);
    press(&mut a, "V");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert!(form_error(&a).is_some());
    press(&mut a, "DE123456789");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::ValidateVatNumber {
            vat_number: "DE123456789".to_owned(),
            evse: Some(1),
        }]
    );
    assert_eq!(
        a.pending.last().and_then(|p| p.action.as_deref()),
        Some("VatNumberValidation")
    );
    done(
        &mut a,
        &label,
        json!({"status": "Accepted", "vatNumber": "DE123456789"}),
    );
    assert_eq!(notice(&a).1, NoticeLevel::Success);
}

#[test]
fn web_payment_url_opens_a_popup_that_copies_the_bare_url() {
    let mut a = app21();
    a.set_tab(Tab2::Transaction);
    press(&mut a, "u");
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "10");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: Some(10_000.0),
            max_time_s: None,
            max_cost: None,
        }]
    );
    let url = format!(
        "https://pay.example.com/qr?evse=1&totp=123456&pad={}",
        "x".repeat(200)
    );
    done(&mut a, &label, json!({ "url": url }));
    match &a.mode {
        Mode2::Detail(d) => {
            assert_eq!(d.copy, url);
            assert!(d.lines.len() > 2, "the URL is split over lines");
        }
        other => panic!("{}", other.name()),
    }
    let effects = press(&mut a, "c");
    assert_eq!(
        effects,
        vec![Effect2::Copy {
            text: url,
            what: "detail".to_owned()
        }]
    );
}

// ---- event streams ------------------------------------------------------------------

#[test]
fn open_event_stream_starts_on_the_power_of_the_selected_evse() {
    let mut a = app21();
    a.set_tab(Tab2::Data);
    press(&mut a, "o");
    assert_eq!(form_title(&a), "Open event stream");
    let (label, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::OpenEventStream {
            component: Component {
                evse: Some(Evse {
                    id: 1,
                    connector_id: None,
                    custom_data: None,
                }),
                name: "EVSE".to_owned(),
                instance: None,
                custom_data: None,
            },
            variable: Variable {
                name: "Power".to_owned(),
                instance: None,
                custom_data: None,
            },
            sample_s: 5,
            interval: Some(60),
            values: None,
        }]
    );
    done(&mut a, &label, json!({"status": "Rejected", "id": 4}));
    assert_eq!(
        notice(&a),
        (
            "Event stream 4: Rejected; the monitor reports with NotifyEvent".to_owned(),
            NoticeLevel::Error
        )
    );
}

#[test]
fn open_event_stream_checks_its_numbers() {
    let mut a = app21();
    a.set_tab(Tab2::Data);
    // No send period and no value count.
    press(&mut a, "o");
    for _ in 0..6 {
        press_code(&mut a, KeyCode::Down);
    }
    press_code(&mut a, KeyCode::Backspace);
    press_code(&mut a, KeyCode::Backspace);
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        form_error(&a).as_deref(),
        Some("give a send period or values per message above 0")
    );
    press_code(&mut a, KeyCode::Esc);
    // A connector without an EVSE.
    press(&mut a, "o");
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Backspace);
    press_code(&mut a, KeyCode::Down);
    press(&mut a, "1");
    assert!(press_code(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(form_error(&a).as_deref(), Some("a connector needs an EVSE"));
}

#[test]
fn close_event_stream_picks_a_stream_and_removes_a_lone_monitor() {
    let mut a = app21();
    a.set_tab(Tab2::Data);
    assert_eq!(
        a.reason_for2(ActionId2::CloseEventStream).as_deref(),
        Some("no event stream is open")
    );
    a.snapshot.event_streams = vec![stream(3, "monitor"), stream(5, "open")];
    press(&mut a, "O");
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::CloseEventStream {
            id: 3,
            remove_monitor: true,
        }]
    );
    // The monitor choice follows the picked stream: an open one is kept by default.
    press(&mut a, "O");
    press_code(&mut a, KeyCode::Right);
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::CloseEventStream {
            id: 5,
            remove_monitor: false,
        }]
    );
    // ... and may still be changed after the pick; picking back the lone monitor removes it.
    press(&mut a, "O");
    press_code(&mut a, KeyCode::Right);
    press_code(&mut a, KeyCode::Down);
    press_code(&mut a, KeyCode::Right);
    let (_, commands, _) = sent(&press_code(&mut a, KeyCode::Enter));
    assert_eq!(
        commands,
        vec![Command2::CloseEventStream {
            id: 5,
            remove_monitor: true,
        }]
    );
    a.snapshot.event_streams = vec![stream(5, "open"), stream(3, "monitor")];
    press(&mut a, "O");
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

// ---- render -------------------------------------------------------------------------

fn busy_station() -> App2 {
    let mut a = app21();
    let s = &mut a.snapshot;
    s.pending_certificate_requests = 1;
    s.pending_security_events = 2;
    s.der_controls = vec![control("FreqDroop", true), control("Gradients", false)];
    s.der_alarm = Some(DerAlarmView {
        control_type: "FreqDroop".to_owned(),
        grid_event_fault: "OverFrequency".to_owned(),
        since: Utc.timestamp_millis_opt(1_700_000_000_000).unwrap(),
    });
    s.event_streams = vec![stream(1, "open"), stream(2, "opening")];
    s.payment.sessions = vec![PaymentSession {
        evse: 1,
        psp_ref: "PSP-\u{1b}[31mX".to_owned(),
        authorized_by_csms: false,
        settlement: SettlementOutcome::Settled,
        transaction_id: None,
        authorized_amount: 50.0,
        last_cost: None,
        energy_wh: 0.0,
    }];
    s.payment.web_payments = vec![WebPaymentView {
        evse: 1,
        url: Some("https://pay.example.com/qr?e=1".to_owned()),
        url_valid_until: None,
        held_until: None,
    }];
    s.payment.pending_settlements = 1;
    a
}

#[test]
fn station_details_show_certificates_der_streams_and_payments() {
    let a = busy_station();
    let lines = text_of(&station_lines(&a.snapshot));
    assert_eq!(
        lines,
        [
            "certificates     0 installed, 1 request pending",
            "security outbox  2 waiting for the CSMS",
            "DER controls     2 stored, active FreqDroop",
            "DER alarm        FreqDroop OverFrequency since 22:13:20",
            "event streams    2 monitors, 1 open, 6 values buffered",
            "card payments    1 open, 1 settlement waiting",
        ]
    );
    // A station without any of it shows none of the lines.
    assert!(station_lines(&app21().snapshot).is_empty());
    // At 80x24 the lines come after the others and the pane says that more follow.
    let text = render(&a, 80, 24);
    assert!(text.contains("more"), "{text}");
}

#[test]
fn evse_details_show_the_card_payment_and_the_qr_code_url() {
    let mut a = busy_station();
    assert_eq!(
        text_of(&evse_lines(&a.snapshot, 1)),
        [
            "card payment     PSP-\u{b7}[31mX, 50.00 reserved",
            "QR code URL      https://pay.example.com/qr?e=1",
        ]
    );
    assert!(evse_lines(&a.snapshot, 2).is_empty());
    a.set_tab(Tab2::Transaction);
    let text = render(&a, 80, 24);
    assert!(text.contains("card payment"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
}

pub(super) fn text_of(lines: &[ratatui::text::Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

#[test]
fn every_new_form_fits_80x24() {
    let mut a = busy_station();
    for (tab, k, labels) in [
        (Tab2::Station, "C", vec!["certificate type"]),
        (
            Tab2::Station,
            "E",
            vec!["action", "EXI request", "schema version", "max chains"],
        ),
        (
            Tab2::Station,
            "A",
            vec!["control type", "grid event fault", "report", "extra info"],
        ),
        (
            Tab2::Evse,
            "u",
            vec!["profile id", "limit", "unit", "local generation"],
        ),
        (Tab2::Transaction, "y", vec!["PSP reference", "settlement"]),
        (Tab2::Transaction, "V", vec!["VAT number"]),
        (Tab2::Transaction, "u", vec!["max energy", "max cost"]),
        (
            Tab2::Data,
            "o",
            vec![
                "component",
                "variable",
                "EVSE (optional)",
                "connector",
                "variable instance",
                "sample every",
                "send every",
                "values per message",
            ],
        ),
        (Tab2::Data, "O", vec!["stream", "monitor"]),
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
