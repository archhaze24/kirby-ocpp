//! Render tests: `draw2` into a `TestBackend` at several terminal sizes, and the device-model
//! browser.

use chrono::{TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use kirby_ocpp_core::StationConfig;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::{
    BootReason, ConnectorStatus, Mutability, RegistrationStatus,
};
use kirby_ocpp_core::ocpp::v2::types::{ChargingState, WireEnum};
use kirby_ocpp_core::station::{Direction, Event, FrameRecord, LogLevel, LogRecord};
use kirby_ocpp_core::station2::{
    ConnectorSnapshot2, EvseSnapshot, ReservationView2, Snapshot2, TransactionSnapshot,
    VariableView,
};
use kirby_ocpp_core::text::is_unsafe_char;
use kirby_ocpp_core::ws::ConnectionState;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use serde_json::json;

use super::super::browser::{BrowserEvent, DeviceBrowser, row_text};
use super::super::ui::help_sections2;
use super::super::{App2, Mode2, Tab2, draw2};
use crate::app::{NoticeLevel, PendingCall};
use crate::help::HelpState;

/// Every help line of every section of `a`, as one text.
fn help_text(a: &App2) -> String {
    help_sections2(a)
        .iter()
        .flat_map(|s| s.lines.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n")
}
use crate::palette::Palette;

const TX: &str = "0b9c1f3a-5d2e-4a77-9c61-7e8d2f4a1b30";
const STATUSES: [&str; 5] = [
    "Available",
    "Occupied",
    "Reserved",
    "Unavailable",
    "Faulted",
];
const SIZES: [(u16, u16); 3] = [(80, 24), (110, 30), (24, 8)];
/// Words of the 1.6 UI that must not describe 2.0.1 state.
const WORDS_16: [&str; 7] = [
    "Preparing",
    "Finishing",
    "idTag",
    "connector 0",
    "Soft",
    "Hard",
    "Suspended EV",
];

fn status(name: &str) -> ConnectorStatus {
    *ConnectorStatus::ALL
        .iter()
        .find(|s| s.as_str() == name)
        .expect("a connector status")
}

fn evse(id: u32, status_name: &str, plugged: bool, tx: Option<&str>) -> EvseSnapshot {
    EvseSnapshot {
        id,
        last_transaction: None,
        pending_authorization: None,
        operative: true,
        connectors: vec![ConnectorSnapshot2 {
            id: 1,
            status: status(status_name),
            ev_connected: plugged,
            socket_cable: None,
            fault: status_name == "Faulted",
        }],
        transaction: tx.map(|id_token| TransactionSnapshot {
            transaction_id: TX.to_owned(),
            next_seq_no: 3,
            charging_state: *ChargingState::ALL
                .iter()
                .find(|s| s.as_str() == "SuspendedEVSE")
                .expect("a charging state"),
            id_token: Some(id_token.to_owned()),
            started_at: Utc.timestamp_millis_opt(1_700_000_000_000).unwrap(),
            energy_wh: 240,
            remote_start_id: Some(7),
        }),
        meter_wh: 1200,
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

fn var(
    component: &str,
    instance: Option<&str>,
    variable: &str,
    value: Option<&str>,
    mutability: Mutability,
) -> VariableView {
    VariableView {
        component: component.to_owned(),
        instance: instance.map(str::to_owned),
        variable: variable.to_owned(),
        value: value.map(str::to_owned),
        mutability,
    }
}

fn app() -> App2 {
    let config = StationConfig::new("ws://csms.example/ocpp").with_charge_point_id("CP-2");
    let mut snapshot = Snapshot2::initial(&config);
    snapshot.connection = ConnectionState::Connected;
    snapshot.registration = Some(RegistrationStatus::Accepted);
    snapshot.boot_reason = Some(BootReason::ALL[0]);
    snapshot.evses = vec![
        evse(1, "Occupied", true, Some("TAG-1")),
        evse(2, "Available", false, None),
    ];
    snapshot.variables = vec![
        var(
            "OCPPCommCtrlr",
            None,
            "HeartbeatInterval",
            Some("30"),
            Mutability::ReadWrite,
        ),
        var(
            "ChargingStation",
            None,
            "SerialNumber",
            Some("X1"),
            Mutability::ReadOnly,
        ),
    ];
    let mut app = App2::new(snapshot, "ws://csms.example/ocpp", "Acme");
    let ts = Utc.timestamp_millis_opt(1_700_000_000_000).unwrap();
    app.log.push(Event::Frame(FrameRecord {
        ts,
        direction: Direction::Out,
        msg_id: Some("m1".into()),
        action: Some("BootNotification".into()),
        frame: json!([2, "m1", "BootNotification", {"reason": "PowerUp"}]),
    }));
    app.log.push(Event::Log(LogRecord {
        ts,
        level: LogLevel::Info,
        text: "connected".into(),
    }));
    app
}

fn draw_buffer(app: &App2, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw2(f, app)).unwrap();
    term.backend().buffer().clone()
}

#[test]
fn v2_views_use_no_dark_gray_or_dim() {
    let mut a = app();
    for connection in [ConnectionState::Disconnected, ConnectionState::Connected] {
        a.snapshot.connection = connection;
        for (w, h) in [(60, 20), (110, 30), (160, 40)] {
            for c in draw_buffer(&a, w, h).content() {
                assert_ne!(c.fg, ratatui::style::Color::DarkGray, "{c:?}");
                assert_ne!(c.bg, ratatui::style::Color::DarkGray, "{c:?}");
                assert!(!c.modifier.contains(ratatui::style::Modifier::DIM), "{c:?}");
            }
        }
    }
}

fn render(app: &App2, w: u16, h: u16) -> String {
    let buf = draw_buffer(app, w, h);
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

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn assert_clean(text: &str) {
    assert!(
        !text.chars().any(|c| c != '\n' && is_unsafe_char(c)),
        "unsafe character on screen:\n{text:?}"
    );
}

fn assert_no_16_words(text: &str, what: &str) {
    for word in WORDS_16 {
        assert!(!text.contains(word), "`{word}` on {what}:\n{text}");
    }
}

#[test]
fn header_chips_come_from_the_snapshot() {
    let mut a = app();
    let text = render(&a, 110, 30);
    assert!(text.contains("CP-2"), "{text}");
    assert!(text.contains("connected"), "{text}");
    assert!(text.contains("Accepted"), "{text}");
    assert!(text.contains("OCPP 2.0.1"), "{text}");
    for title in [
        "Station",
        "EVSE",
        "Transaction",
        "Data",
        "Logs",
        "Scenarios",
    ] {
        assert!(text.contains(title), "tab {title}:\n{text}");
    }
    assert!(!text.contains("Maintenance"), "{text}");
    // The chip is the snapshot's value, never a literal.
    a.snapshot.protocol = "ocpp2.1".to_owned();
    let text = render(&a, 110, 30);
    assert!(text.contains("OCPP 2.1"), "{text}");
    assert!(!text.contains("OCPP 2.0.1"), "{text}");
    a.snapshot.registration = None;
    assert!(render(&a, 110, 30).contains("not booted"));
}

#[test]
fn connector_status_is_one_of_the_five_wire_names() {
    for name in STATUSES {
        let mut a = app();
        a.snapshot.evses = vec![evse(1, name, name == "Occupied", None)];
        for (w, h) in [(80, 24), (110, 30)] {
            let text = render(&a, w, h);
            assert!(text.contains(name), "{name} at {w}x{h}:\n{text}");
            assert_no_16_words(&text, name);
            assert!(!text.contains("Charging "), "{text}");
        }
    }
}

#[test]
fn row_shows_eight_characters_of_the_transaction_id() {
    let mut a = app();
    a.set_tab(Tab2::Station);
    let text = render(&a, 80, 24);
    let row = text
        .lines()
        .find(|l| l.contains("Occupied") && l.contains(" P "))
        .expect("the EVSE row");
    assert!(row.contains(&TX[..8]), "{row}");
    assert!(!row.contains(&TX[..9]), "{row}");
    assert!(row.contains(" P "), "plug marker: {row}");
}

#[test]
fn details_show_the_full_transaction_id_and_wire_values() {
    for (w, h) in [(80, 24), (110, 30)] {
        let mut a = app();
        a.set_tab(Tab2::Transaction);
        let text = render(&a, w, h);
        assert!(text.contains(TX), "{w}x{h}:\n{text}");
        assert!(text.contains("SuspendedEVSE"), "{w}x{h}:\n{text}");
        assert!(text.contains("TAG-1"), "{w}x{h}:\n{text}");
        assert!(text.contains("running"), "{w}x{h}:\n{text}");
    }
    let mut a = app();
    a.set_tab(Tab2::Transaction);
    let text = render(&a, 110, 40);
    assert!(text.contains("remoteStartId"), "{text}");
    assert!(text.contains("energy"), "{text}");
    assert!(text.contains("240 Wh"), "{text}");
    assert!(text.contains("next seqNo"), "{text}");
}

#[test]
fn ev_readiness_is_visible_before_and_after_plugging_in() {
    let mut a = app();
    a.set_tab(Tab2::Evse);
    a.evse = 2;
    let text = render(&a, 80, 24);
    assert!(text.contains("ready for power"), "{text}");
    a.snapshot.evses[1].ev_ready = false;
    let text = render(&a, 80, 24);
    assert!(text.contains("EV unplugged"), "{text}");
    assert!(text.contains("will refuse power"), "{text}");
    a.snapshot.evses[1].connectors[0].ev_connected = true;
    let text = render(&a, 80, 24);
    assert!(text.contains("EV plugged in"), "{text}");
    assert!(text.contains("refuses power"), "{text}");
    a.snapshot.battery_swap.enabled = true;
    assert!(!render(&a, 80, 24).contains("refuses power"));
}

#[test]
fn evse_details_show_the_ev_battery_only_with_the_ev_model() {
    let mut a = app();
    a.set_tab(Tab2::Evse);
    let text = render(&a, 110, 40);
    assert!(!text.contains("EV battery"), "{text}");
    a.snapshot.evses[0].ev_soc = Some(45);
    let text = render(&a, 110, 40);
    assert!(text.contains("EV battery       45%"), "{text}");
}

#[test]
fn evse_details_show_the_reservation_and_the_limit() {
    let mut a = app();
    a.set_tab(Tab2::Evse);
    let text = render(&a, 110, 40);
    assert!(text.contains("reservation"), "{text}");
    assert!(!text.contains("reserved #"), "{text}");
    assert!(!text.contains(" kW"), "{text}");
    let at = Utc.timestamp_millis_opt(1_700_000_000_000).unwrap();
    a.snapshot.evses[0].reservation = Some(ReservationView2 {
        id: 7,
        id_token: "AB\u{1b}CD".to_owned(),
        expires_at: at,
    });
    a.snapshot.evses[0].offered_w = Some(7200.0);
    let text = render(&a, 110, 40);
    assert!(text.contains("reserved #7 for AB"), "{text}");
    assert!(text.contains("until 22:13:20 UTC"), "{text}");
    assert!(text.contains("limit"), "{text}");
    assert!(text.contains("7.2 kW"), "{text}");
    assert!(!text.contains("(external)"), "{text}");
    assert_clean(&text);
    a.snapshot.evses[0].external_limit = true;
    a.snapshot.evses[0].offered_w = Some(3000.0);
    let text = render(&a, 200, 40);
    assert!(text.contains("3.0 kW (external)"), "{text}");
}

#[test]
fn idle_evse_shows_the_final_amount_even_when_it_is_zero() {
    let mut a = app();
    a.set_tab(Tab2::Evse);
    let idle = &mut a.snapshot.evses[0];
    idle.transaction = None;
    idle.last_transaction = Some(kirby_ocpp_core::station2::LastTransaction {
        transaction_id: TX.to_owned(),
        cost_currency: Some("EUR".to_owned()),
        total_cost: Some(0.0),
    });
    let text = render(&a, 110, 42);
    assert!(text.contains("final cost       0.00 EUR"), "{text}");
    a.snapshot.evses[0]
        .last_transaction
        .as_mut()
        .unwrap()
        .total_cost = None;
    assert!(!render(&a, 110, 42).contains("final cost"));
}

#[test]
fn evse_details_show_the_transaction_limit_cost_tariff_and_priority() {
    use kirby_ocpp_core::station2::TransactionLimit2;
    let mut a = app();
    a.set_tab(Tab2::Evse);
    let text = render(&a, 200, 40);
    for absent in [
        "max energy",
        "max time",
        "max cost",
        "tariff",
        "priority charging",
    ] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
    let evse = &mut a.snapshot.evses[0];
    evse.transaction_limit = Some(TransactionLimit2 {
        max_energy_wh: Some(12_500.0),
        max_time_s: Some(1800),
        max_cost: Some(5.0),
    });
    // The rows fit the details pane at the usual 110 columns.
    let text = render(&a, 110, 40);
    assert!(text.contains("max energy       12.5 kWh"), "{text}");
    assert!(text.contains("max time         30 min"), "{text}");
    assert!(text.contains("max cost         5.00"), "{text}");
    assert!(!text.contains("reached"), "{text}");
    let evse = &mut a.snapshot.evses[0];
    evse.transaction_limit = Some(TransactionLimit2 {
        max_energy_wh: None,
        max_time_s: Some(90),
        max_cost: None,
    });
    evse.limit_reached = Some("EnergyLimitReached".to_owned());
    evse.total_cost = Some(1.234);
    evse.tariff_id = Some("T\u{1b}1".to_owned());
    evse.priority_charging = true;
    evse.default_tariff_id = Some("DEF".to_owned());
    let text = render(&a, 200, 60);
    assert!(text.contains("max time         90 s"), "{text}");
    assert!(!text.contains("max energy"), "{text}");
    assert!(
        text.contains("limit reached    EnergyLimitReached"),
        "{text}"
    );
    assert!(text.contains("1.23 \u{b7} tariff T"), "{text}");
    assert!(text.contains("priority charging"), "{text}");
    assert!(!text.contains("default tariff"), "{text}");
    assert_clean(&text);
    let evse = &mut a.snapshot.evses[0];
    evse.total_cost = None;
    let text = render(&a, 200, 60);
    assert!(!text.contains("cost 1.23"), "{text}");
    assert!(text.contains("tariff"), "{text}");
    let evse = &mut a.snapshot.evses[0];
    evse.tariff_id = None;
    let text = render(&a, 200, 60);
    assert!(text.contains("default tariff"), "{text}");
    assert!(text.contains("DEF"), "{text}");
}

#[test]
fn evse_costs_carry_the_currency_when_it_is_known() {
    use kirby_ocpp_core::station2::TransactionLimit2;
    let mut a = app();
    a.set_tab(Tab2::Evse);
    let evse = &mut a.snapshot.evses[0];
    evse.total_cost = Some(1.234);
    evse.tariff_id = Some("T-1".to_owned());
    evse.transaction_limit = Some(TransactionLimit2 {
        max_energy_wh: None,
        max_time_s: None,
        max_cost: Some(5.0),
    });
    let text = render(&a, 110, 40);
    assert!(
        text.contains("cost             1.23 \u{b7} tariff T-1"),
        "{text}"
    );
    assert!(text.contains("max cost         5.00 "), "{text}");
    assert!(!text.contains("5.00 EUR"), "{text}");
    for (w, h) in [(80, 24), (200, 60)] {
        assert_clean(&render(&a, w, h));
    }
    let evse = &mut a.snapshot.evses[0];
    evse.cost_currency = Some("EUR".to_owned());
    let text = render(&a, 110, 40);
    assert!(
        text.contains("cost             1.23 EUR \u{b7} tariff T-1"),
        "{text}"
    );
    assert!(text.contains("max cost         5.00 EUR"), "{text}");
    let evse = &mut a.snapshot.evses[0];
    evse.tariff_id = None;
    evse.cost_currency = Some("E\u{1b}UR".to_owned());
    let text = render(&a, 110, 40);
    assert!(text.contains("1.23 E\u{b7}UR"), "{text}");
    assert_clean(&text);
}

#[test]
fn station_tab_shows_the_local_list_and_the_profiles() {
    let mut a = app();
    a.snapshot.local_list_version = 4;
    a.snapshot.local_list_entries = 2;
    a.snapshot.charging_profiles = 3;
    let text = render(&a, 110, 40);
    assert!(text.contains("v4, 2 entries"), "{text}");
    assert!(text.contains("3 charging profiles"), "{text}");
}

#[test]
fn station_tab_shows_registration_boot_reason_and_event_counts() {
    let mut a = app();
    a.snapshot.queued_events = 4;
    a.security_events_sent = 2;
    a.snapshot.reconnect_stopped = Some("gave up".to_owned());
    let text = render(&a, 110, 40);
    assert!(text.contains("Accepted"), "{text}");
    assert!(text.contains(BootReason::ALL[0].as_str()), "{text}");
    assert!(text.contains("queued events"), "{text}");
    assert!(text.contains("2 sent (since UI start)"), "{text}");
    assert!(text.contains("stopped: gave up"), "{text}");
    assert!(text.contains("Operative"), "{text}");
}

#[test]
fn every_tab_is_free_of_1_6_words_at_every_size() {
    for (w, h) in SIZES {
        for tab in Tab2::ALL {
            let mut a = app();
            a.set_tab(tab);
            let text = render(&a, w, h);
            assert_no_16_words(&text, &format!("{} at {w}x{h}", tab.title()));
        }
    }
    // The overlays too.
    let mut a = app();
    a.mode = Mode2::Help(HelpState::default());
    assert_no_16_words(&render(&a, 110, 60), "help");
    assert_no_16_words(&help_text(&a), "help text");
    a.mode = Mode2::Palette(Palette::from_rows(
        &super::super::actions::palette_rows(&a.catalog),
        a.tab.title(),
    ));
    assert_no_16_words(&render(&a, 110, 60), "palette");
}

#[test]
fn small_and_narrow_terminals_do_not_panic() {
    for (w, h) in [
        (24, 8),
        (25, 9),
        (30, 10),
        (40, 12),
        (60, 16),
        (109, 30),
        (140, 20),
    ] {
        for tab in Tab2::ALL {
            let mut a = app();
            a.set_tab(tab);
            let _ = render(&a, w, h);
            a.mode = Mode2::Help(HelpState::default());
            let _ = render(&a, w, h);
            a.zoom = true;
            for focus in crate::app::Focus::ORDER {
                a.focus = focus;
                let _ = render(&a, w, h);
            }
            a.zoom = false;
            a.mode = Mode2::DeviceModel(DeviceBrowser::new());
            let _ = render(&a, w, h);
            a.mode = Mode2::Pending(0);
            let _ = render(&a, w, h);
        }
    }
    let text = render(&app(), 20, 6);
    assert!(text.contains("need 24x8"), "{text}");
    // No EVSE, nothing selected.
    let mut a = app();
    a.snapshot.evses.clear();
    a.evse = 0;
    for tab in Tab2::ALL {
        a.set_tab(tab);
        let _ = render(&a, 80, 24);
    }
}

#[test]
fn hostile_station_and_csms_text_cannot_inject_escapes() {
    let evil = "\u{1b}[2J\u{1b}]0;pwn\u{7}\u{9b}31m\u{202e}X\u{85}Y";
    let mut a = app();
    a.snapshot.charge_point_id = format!("CP{evil}");
    a.snapshot.protocol = format!("ocpp{evil}");
    a.snapshot.reconnect_stopped = Some(evil.to_owned());
    a.snapshot.evses[0].transaction.as_mut().unwrap().id_token = Some(evil.to_owned());
    a.snapshot.evses[0]
        .transaction
        .as_mut()
        .unwrap()
        .transaction_id = format!("{evil}{TX}");
    a.snapshot.variables.push(var(
        &format!("Comp{evil}"),
        Some(evil),
        &format!("Var{evil}"),
        Some(evil),
        Mutability::ReadWrite,
    ));
    a.url = format!("ws://h/{evil}");
    a.vendor = evil.to_owned();
    let ts = Utc.timestamp_millis_opt(1_700_000_000_500).unwrap();
    a.log.push(Event::Frame(FrameRecord {
        ts,
        direction: Direction::In,
        msg_id: Some("m9".into()),
        action: Some(format!("Evil{evil}")),
        frame: json!([2, "m9", "SecurityEventNotification", {"type": evil, "techInfo": evil}]),
    }));
    a.log.push(Event::Log(LogRecord {
        ts,
        level: LogLevel::Error,
        text: evil.to_owned(),
    }));
    a.notify(NoticeLevel::Error, evil);
    a.pending.push(PendingCall {
        label: evil.to_owned(),
        action: None,
        since: std::time::Instant::now(),
        done: None,
    });
    for tab in Tab2::ALL {
        a.set_tab(tab);
        for (w, h) in [(80, 24), (110, 30)] {
            assert_clean(&render(&a, w, h));
        }
    }
    a.mode = Mode2::DeviceModel(DeviceBrowser::new());
    assert_clean(&render(&a, 110, 30));
    a.mode = Mode2::Pending(0);
    assert_clean(&render(&a, 110, 30));
}

#[test]
fn monochrome_keeps_text_markers() {
    use ratatui::style::{Color, Modifier};
    let mut a = app();
    a.log.push(Event::Log(LogRecord {
        ts: Utc.timestamp_millis_opt(1_700_000_000_100).unwrap(),
        level: LogLevel::Error,
        text: "it broke".into(),
    }));
    a.mono = true;
    a.notify(NoticeLevel::Error, "failed");
    let buf = draw_buffer(&a, 130, 30);
    for cell in buf.content() {
        assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset), "{cell:?}");
    }
    let text = render(&a, 130, 30);
    assert!(text.contains("x it broke"), "{text}");
    assert!(text.contains(" x Failed"), "{text}");
    // States are words: the status name, the plug marker and the chips.
    assert!(text.contains("Occupied"), "{text}");
    assert!(text.contains("connected"), "{text}");
    assert!(
        buf.content()
            .iter()
            .any(|c| c.symbol() == "c" && c.modifier.contains(Modifier::REVERSED)),
        "the connection chip is reversed"
    );
    a.mono = false;
    assert!(render(&a, 130, 30).contains("● it broke"));
}

#[test]
fn actions_are_dimmed_and_explained_when_disabled() {
    let mut a = app();
    a.snapshot.connection = ConnectionState::Disconnected;
    let text = render(&a, 110, 30);
    assert!(text.contains("BootNotification"), "{text}");
    assert!(
        text.contains("BootNotification: disabled, not connected"),
        "{text}"
    );
    let buf = draw_buffer(&a, 110, 30);
    assert!(
        buf.content()
            .iter()
            .any(|c| c.fg == crate::theme::SECONDARY),
        "a dimmed row"
    );
    a.snapshot.connection = ConnectionState::Connected;
    let text = render(&a, 110, 30);
    assert!(text.contains("Send BootNotification."), "{text}");
}

#[test]
fn scenarios_tab_lists_the_built_in_scenarios() {
    let mut a = app();
    a.set_tab(Tab2::Scenarios);
    let text = render(&a, 110, 30);
    assert!(text.contains("Actions: Scenarios"), "{text}");
    assert!(text.contains("No scenario run yet"), "{text}");
    assert!(
        text.contains(&a.catalog[a.tab_actions()[0]].label),
        "{text}"
    );
}

#[test]
fn the_2_1_actions_are_listed_and_in_the_help_only_for_2_1() {
    let mut a = app();
    a.set_tab(Tab2::Transaction);
    assert_eq!(a.protocol, Protocol::V201);
    assert!(
        a.catalog
            .iter()
            .all(|d| d.label != "Transaction limit..." && d.label != "Priority charging")
    );
    let help = help_text(&a);
    assert!(!help.contains("ransaction limit"), "{help}");
    assert!(!help.to_lowercase().contains("priority"), "{help}");
    assert!(help.contains("g  "), "{help}");
    let mut snapshot = app().snapshot;
    snapshot.protocol = "ocpp2.1".to_owned();
    let mut v21 = App2::new(snapshot, "ws://csms.example/ocpp", "Acme");
    v21.set_tab(Tab2::Transaction);
    let help = help_text(&v21);
    assert!(help.contains("Transaction limit"), "{help}");
    assert!(help.contains("Priority charging"), "{help}");
}

#[test]
fn the_fleet_footer_hints_the_station_keys() {
    let mut a = app();
    let footer = |a: &App2, w: u16| render(a, w, 30).lines().last().unwrap().to_owned();
    assert!(!footer(&a, 120).contains("< > station"));
    a.in_fleet = true;
    let wide = footer(&a, 120);
    assert!(
        wide.contains("< > station") && wide.contains("[ ] EVSE"),
        "{wide}"
    );
    // At 80 columns `[ ] EVSE` makes room; quit and the pinned hints stay.
    let narrow = footer(&a, 80);
    assert!(narrow.contains("< > station"), "{narrow}");
    assert!(
        narrow.contains("q quit") && narrow.contains("? help"),
        "{narrow}"
    );
}

#[test]
fn a_2_1_station_shows_the_2_1_version_where_2_0_1_shows_its_own() {
    let mut snapshot = app().snapshot;
    snapshot.protocol = "ocpp2.1".to_owned();
    let mut a = App2::new(snapshot, "ws://csms.example/ocpp", "Acme");
    assert_eq!(a.protocol, Protocol::V21);
    let text = render(&a, 110, 30);
    assert!(text.contains("OCPP 2.1"), "{text}");
    a.mode = Mode2::Help(HelpState::default());
    let text = render(&a, 110, 60);
    assert!(text.contains("This tab"), "{text}");
    assert!(!text.contains("2.0.1"), "{text}");
    for def in &a.catalog {
        assert!(!def.desc.contains("2.0.1"), "{}: {}", def.label, def.desc);
    }
    assert!(
        a.catalog
            .iter()
            .any(|def| def.desc.contains("validated against the OCPP 2.1 schema"))
    );
    // The 2.0.1 station keeps its own text.
    let old = app();
    assert_eq!(old.protocol, Protocol::V201);
    assert!(
        old.catalog
            .iter()
            .any(|def| def.desc.contains("validated against the OCPP 2.0.1 schema"))
    );
}

#[test]
fn overlays_draw_for_each_mode() {
    let mut a = app();
    a.mode = Mode2::Help(HelpState::default());
    let text = render(&a, 110, 60);
    assert!(text.contains("This tab"), "{text}");
    assert!(text.contains("Send BootNotification"), "{text}");
    assert!(text.contains("Edit device model"), "{text}");
    a.set_tab(Tab2::Data);
    a.mode = Mode2::Help(HelpState::default());
    let text = render(&a, 110, 60);
    assert!(text.contains("d            Send DataTransfer"), "{text}");
    assert!(text.contains("r            Send raw CALL"), "{text}");

    a.mode = Mode2::Palette(Palette::from_rows(
        &super::super::actions::palette_rows(&a.catalog),
        a.tab.title(),
    ));
    let text = render(&a, 110, 40);
    assert!(text.contains("Command palette"), "{text}");
    assert!(text.contains("Station: Send BootNotification"), "{text}");

    a.pending.push(PendingCall {
        label: "boot notification".to_owned(),
        action: Some("BootNotification".to_owned()),
        since: std::time::Instant::now(),
        done: None,
    });
    a.mode = Mode2::Pending(0);
    let text = render(&a, 110, 30);
    assert!(text.contains("Pending calls (1)"), "{text}");
    assert!(text.contains("boot notification"), "{text}");
    assert!(!text.contains("(no cancel)"), "{text}");
}

// ---- device-model browser ----

fn model() -> Vec<VariableView> {
    vec![
        var(
            "OCPPCommCtrlr",
            None,
            "HeartbeatInterval",
            Some("30"),
            Mutability::ReadWrite,
        ),
        var(
            "SecurityCtrlr",
            None,
            "BasicAuthPassword",
            Some("sentinel-Pw-0123"),
            Mutability::ReadWrite,
        ),
        var(
            "SecurityCtrlr",
            Some("Slot2"),
            "Key",
            None,
            Mutability::WriteOnly,
        ),
        var(
            "ChargingStation",
            None,
            "SerialNumber",
            Some("X1"),
            Mutability::ReadOnly,
        ),
    ]
}

#[test]
fn browser_rows_have_the_documented_shape() {
    let vars = model();
    assert_eq!(
        row_text(&vars[0]),
        "OCPPCommCtrlr / HeartbeatInterval = 30 (ReadWrite)"
    );
    assert_eq!(
        row_text(&vars[2]),
        "SecurityCtrlr.Slot2 / Key = (hidden) (WriteOnly)"
    );
    assert_eq!(
        row_text(&vars[3]),
        "ChargingStation / SerialNumber = X1 (ReadOnly)"
    );
}

#[test]
fn browser_hides_secret_values_everywhere() {
    let vars = model();
    // A password that is ReadWrite is hidden too.
    assert!(row_text(&vars[1]).contains("(hidden)"));
    for v in &vars {
        assert!(!row_text(v).contains("sentinel"));
    }
    let mut a = app();
    a.snapshot.variables = vars;
    a.mode = Mode2::DeviceModel(DeviceBrowser::new());
    let text = render(&a, 110, 30);
    assert!(!text.contains("sentinel"), "{text}");
    assert!(text.contains("(hidden)"), "{text}");
    assert!(text.contains("station-level variables"), "{text}");
    assert!(text.contains("GetVariables"), "{text}");
}

#[test]
fn browser_filters_with_slash() {
    let vars = model();
    let mut b = DeviceBrowser::new();
    assert_eq!(b.rows(&vars).len(), vars.len());
    assert_eq!(
        b.handle_key(press(KeyCode::Char('/')), &vars),
        BrowserEvent::None
    );
    assert!(b.filtering);
    for c in "serial".chars() {
        b.handle_key(press(KeyCode::Char(c)), &vars);
    }
    let rows = b.rows(&vars);
    assert_eq!(rows.first().map(|r| r.0), Some(3), "{rows:?}");
    // `q` and `j` are text while typing.
    b.handle_key(press(KeyCode::Char('q')), &vars);
    assert!(b.filtering);
    assert_eq!(b.rows(&vars).len(), 0);
    b.handle_key(press(KeyCode::Backspace), &vars);
    // Enter keeps the filter; the row can then be opened.
    b.handle_key(press(KeyCode::Enter), &vars);
    assert!(!b.filtering);
    assert_eq!(b.query.text(), "serial");
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Show(3)
    );
    // Esc while typing clears the filter and stays open.
    b.handle_key(press(KeyCode::Char('/')), &vars);
    assert_eq!(b.handle_key(press(KeyCode::Esc), &vars), BrowserEvent::None);
    assert!(b.query.is_empty() && !b.filtering);
    assert_eq!(b.rows(&vars).len(), vars.len());
    // The filter line is drawn with the count.
    let mut a = app();
    a.snapshot.variables = vars;
    let mut b = DeviceBrowser::new();
    b.query.insert_str("heart");
    a.mode = Mode2::DeviceModel(b);
    let text = render(&a, 110, 30);
    assert!(text.contains("/ heart"), "{text}");
    assert!(text.contains("of 4"), "{text}");
}

#[test]
fn browser_enter_edits_writable_rows_and_shows_read_only_ones() {
    let vars = model();
    let mut b = DeviceBrowser::new();
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Edit(0)
    );
    b.handle_key(press(KeyCode::Down), &vars);
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Edit(1)
    );
    b.handle_key(press(KeyCode::Char('j')), &vars);
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Edit(2)
    );
    b.handle_key(press(KeyCode::Down), &vars);
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Show(3)
    );
    // The selection stops at the ends.
    for _ in 0..10 {
        b.handle_key(press(KeyCode::Down), &vars);
    }
    assert_eq!(b.selected, 3);
    b.handle_key(press(KeyCode::Home), &vars);
    assert_eq!(b.selected, 0);
    b.handle_key(press(KeyCode::Char('k')), &vars);
    assert_eq!(b.selected, 0);
    // No rows: Enter does nothing.
    assert_eq!(b.handle_key(press(KeyCode::Enter), &[]), BrowserEvent::None);
}

#[test]
fn browser_closes_with_escape_or_q() {
    let vars = model();
    let mut b = DeviceBrowser::new();
    assert_eq!(
        b.handle_key(press(KeyCode::Esc), &vars),
        BrowserEvent::Close
    );
    assert_eq!(
        b.handle_key(press(KeyCode::Char('q')), &vars),
        BrowserEvent::Close
    );
}

#[test]
fn browser_selection_follows_the_filtered_rows() {
    let vars = model();
    let mut b = DeviceBrowser::new();
    b.query.insert_str("Key");
    let rows = b.rows(&vars);
    assert_eq!(rows.first().map(|r| r.0), Some(2), "{rows:?}");
    assert_eq!(
        b.handle_key(press(KeyCode::Enter), &vars),
        BrowserEvent::Edit(2)
    );
}

#[test]
fn an_empty_transaction_limit_form_shows_why_it_stays_open() {
    use super::super::{Msg2, update2};
    let mut snapshot = app().snapshot;
    snapshot.protocol = "ocpp2.1".to_owned();
    let mut a = App2::new(snapshot, "ws://csms.example/ocpp", "Acme");
    for code in [KeyCode::Char('3'), KeyCode::Char('i'), KeyCode::Enter] {
        let fx = update2(&mut a, Msg2::Key(press(code)));
        assert!(fx.is_empty(), "nothing is sent: {fx:?}");
    }
    assert!(matches!(a.mode, Mode2::Form(_)));
    let text = render(&a, 110, 40);
    assert!(text.contains("Transaction limit"), "{text}");
    assert!(text.contains("enter at least one limit"), "{text}");
}

#[test]
fn palette_rows_show_a_letter_only_for_the_current_tab_and_hint_at_typing() {
    use super::super::{Msg2, update2};
    let mut a = app();
    for code in [KeyCode::Char('3'), KeyCode::Char(':')] {
        update2(&mut a, Msg2::Key(press(code)));
    }
    let text = render(&a, 110, 40);
    assert!(text.contains("type to filter"), "{text}");
    assert!(text.contains("a  Transaction: Authorize token"), "{text}");
    assert!(text.contains("   Station: Send BootNotification"), "{text}");
    assert!(
        !text.contains("b  Station: Send BootNotification"),
        "{text}"
    );
    // The current tab's actions are on top.
    let authorize = text.find("Transaction: Authorize token").unwrap();
    let boot = text.find("Station: Send BootNotification").unwrap();
    assert!(authorize < boot, "{text}");
    update2(&mut a, Msg2::Key(press(KeyCode::Char('h'))));
    assert!(!render(&a, 110, 40).contains("type to filter"));
}

#[test]
fn zoom_fills_the_body_and_escape_restores_it() {
    use super::super::{Msg2, update2};
    let mut a = app();
    let keys = |a: &mut App2, codes: &[KeyCode]| {
        for c in codes {
            update2(a, Msg2::Key(press(*c)));
        }
    };
    keys(&mut a, &[KeyCode::Char('z')]);
    assert!(a.zoom);
    let text = render(&a, 80, 24);
    assert!(text.contains("z/Esc back"), "{text}");
    assert!(!text.contains("EVSEs") || !text.contains("Log ["), "{text}");
    keys(&mut a, &[KeyCode::Esc]);
    assert!(!a.zoom);
    let text = render(&a, 200, 50);
    assert!(text.contains("EVSEs"), "{text}");
    // The zoom follows the focus.
    keys(&mut a, &[KeyCode::Char('z'), KeyCode::Right]);
    assert!(a.zoom);
    keys(&mut a, &[KeyCode::Char('z')]);
    assert!(!a.zoom);
}

#[test]
fn a_cut_actions_pane_counts_its_rows_and_marks_the_rest() {
    let a = app();
    let small = render(&a, 80, 24);
    let title = small
        .lines()
        .find(|l| l.contains("Actions: Station"))
        .unwrap_or_else(|| panic!("{small}"));
    assert!(title.contains(" 1/"), "{title}");
    assert!(small.contains("▼ ") && small.contains(" more"), "{small}");
    let wide = render(&a, 200, 50);
    let title = wide
        .lines()
        .find(|l| l.contains("Actions: Station"))
        .unwrap_or_else(|| panic!("{wide}"));
    assert!(!title.contains("1/") && !title.contains('▼'), "{title}");
}

#[test]
fn the_token_forms_open_with_the_last_token_and_a_long_value_shows_its_start() {
    use super::super::forms::{authorize_form, present_token_form};
    let f = authorize_form(Protocol::V201, "");
    assert_eq!(f.focus, 0);
    assert_eq!(f.fields[0].input.text(), "");
    let f = authorize_form(Protocol::V201, "TOKEN-7");
    assert_eq!(f.fields[0].input.text(), "TOKEN-7");
    assert!(f.fields[0].fresh, "the next key replaces it");
    let f = present_token_form(1, Protocol::V201, "TOKEN-7");
    assert_eq!(f.fields[f.focus].input.text(), "TOKEN-7");
    // A value wider than the field opens at its start.
    let long = format!("START-{}", "x".repeat(60));
    let mut a = app();
    a.mode = Mode2::Form(authorize_form(Protocol::V201, &long));
    for (w, h) in [(80, 24), (200, 50)] {
        let text = render(&a, w, h);
        assert!(text.contains("START-"), "{w}x{h}\n{text}");
    }
}

#[test]
fn a_wide_terminal_gives_the_log_half_the_width_and_shows_every_evse_column() {
    let a = app();
    let text = render(&a, 160, 48);
    let top = text
        .lines()
        .find(|l| l.contains("EVSEs"))
        .unwrap_or_else(|| panic!("{text}"));
    let log_x = top.find("┌Log").map(|x| top[..x].chars().count());
    assert!(log_x.is_some_and(|x| x >= 79), "{text}");
    // The EVSE list is wide enough for its last column.
    assert!(text.contains("Op"), "{text}");
    assert!(text.contains("Operative"), "{text}");
}

#[test]
fn a_detail_popup_wraps_long_values() {
    let mut a = app();
    let lines = vec![
        "{".to_owned(),
        "  \"additionalInfo\": \"the station is not a battery swap station now (BatterySwapCtrlr.Enabled is false)\",".to_owned(),
        "  \"status\": \"Rejected\"".to_owned(),
        "}".to_owned(),
    ];
    a.mode = Mode2::Detail(crate::app::Detail {
        title: "Response to battery swap".to_owned(),
        copy: lines.join("\n"),
        lines,
        scroll: 0,
    });
    let text = render(&a, 80, 24);
    assert!(
        text.contains("(BatterySwapCtrlr.Enabled is false)"),
        "{text}"
    );
    assert!(text.contains("\"status\": \"Rejected\""), "{text}");
}

#[test]
fn a_long_status_line_wraps_onto_the_hint_row() {
    let mut a = app();
    a.notify(
        NoticeLevel::Error,
        "Rejected (NotEnabled) — the station is not a battery swap station now (BatterySwapCtrlr.Enabled is false)",
    );
    let text = render(&a, 80, 24);
    let rows: Vec<&str> = text.lines().collect();
    let footer = format!("{}\n{}", rows[22], rows[23]);
    assert!(footer.contains("Rejected (NotEnabled)"), "{text}");
    assert!(
        footer.contains("(BatterySwapCtrlr.Enabled is false)"),
        "{text}"
    );
    // A short one keeps the key hints.
    a.notify(NoticeLevel::Info, "done");
    assert!(render(&a, 80, 24).contains("? help"));
}

#[test]
fn the_palette_and_the_device_model_say_that_more_rows_follow() {
    let mut a = app();
    a.mode = Mode2::Palette(Palette::from_rows(
        &super::super::actions::palette_rows(&a.catalog),
        a.tab.title(),
    ));
    let text = render(&a, 80, 24);
    assert!(text.contains("▼") && text.contains("more"), "{text}");
    // Up on the first row wraps to the last row, regardless of the catalog size.
    crate::v2::update2(&mut a, crate::v2::Msg2::Key(press(KeyCode::Up)));
    let text = render(&a, 80, 24);
    assert!(text.contains("▲") && text.contains("more"), "{text}");

    let mut a = app();
    a.snapshot.variables = (0..147)
        .map(|i| {
            var(
                "Ctrlr",
                None,
                &format!("Var{i:03}"),
                Some("1"),
                Mutability::ReadWrite,
            )
        })
        .collect();
    a.mode = Mode2::DeviceModel(DeviceBrowser::new());
    let text = render(&a, 80, 24);
    assert!(text.contains("147 variables"), "{text}");
    assert!(text.contains("▼") && text.contains("more"), "{text}");
}
