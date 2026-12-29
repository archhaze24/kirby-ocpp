//! The pane layout at a small and a wide terminal: details, scroll markers, zoom, the shared
//! first line of the details, and the request-first frame detail.

use crossterm::event::KeyCode;

use super::tests::{app_v2, loaded, render, tx2};
use crate::app::{App, Effect, Focus, Mode};
use crate::tests::press;

fn many_transactions(app: &mut App, count: usize) {
    let v2 = app
        .state
        .as_mut()
        .and_then(|s| s.v2.as_mut())
        .expect("a 2.x station");
    v2.transactions.clear();
    for i in 0..count {
        v2.transactions
            .push(tx2(&format!("tx{i:04}-id"), Some(1), &format!("TOK{i}")));
    }
}

fn sized(mut app: App, w: u16, h: u16) -> App {
    app.size = (w, h);
    app
}

/// The line of `screen` that holds `needle`.
fn line_with<'a>(screen: &'a str, needle: &str) -> &'a str {
    screen
        .lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle:?}:\n{screen}"))
}

#[test]
fn the_details_pane_gets_most_of_a_small_terminal_and_starts_with_a_summary() {
    let app = sized(app_v2(), 80, 24);
    let screen = render(&app, 80, 24);
    assert!(
        line_with(&screen, "1 EVSE").contains("2 tx") || screen.contains("1 EVSE \u{b7} 1 tx"),
        "{screen}"
    );
    // The list shrinks to the selected row and a count; the log to a few rows.
    let rows: Vec<&str> = screen.lines().collect();
    let station_title = rows
        .iter()
        .position(|l| l.contains("Station CP-1"))
        .expect("details title");
    let log_title = rows
        .iter()
        .position(|l| l.contains("Log: CP-1"))
        .expect("log title");
    assert!(
        log_title - station_title >= 11,
        "the details have at least 11 rows:\n{screen}"
    );
    assert!(station_title <= 6, "{screen}");
    assert!(screen.contains("Stations 1/1"), "{screen}");
    // The 1.6 station summarizes the same way.
    let screen = render(&sized(loaded(), 80, 24), 80, 24);
    assert!(
        screen.contains("1 connector \u{b7} 1 tx \u{b7} 7.2 kW"),
        "{screen}"
    );
}

#[test]
fn large_stations_show_evses_in_numeric_order_and_offer_the_report() {
    let mut app = sized(app_v2(), 80, 24);
    let v2 = app.state.as_mut().unwrap().v2.as_mut().unwrap();
    v2.transactions.clear();
    let template = v2.evses.get(&1).unwrap().clone();
    for id in 2..=64 {
        v2.evses.insert(id, template.clone());
    }
    let screen = render(&app, 80, 24);
    let second = screen.lines().filter(|l| l.contains("Occupied")).nth(1);
    assert!(second.is_some_and(|l| l.contains("2/1")), "{screen}");
    assert!(screen.contains("v report"), "{screen}");
    press(&mut app, KeyCode::Right);
    let screen = render(&app, 80, 24);
    assert!(!screen.contains("Enter transaction"), "{screen}");
    press(&mut app, KeyCode::Enter);
    assert!(
        app.notice
            .as_ref()
            .is_some_and(|n| n.text.contains("no transactions"))
    );
}

#[test]
fn overview_lists_the_last_connector_and_keeps_transaction_selection() {
    let mut app = sized(app_v2(), 80, 24);
    let v2 = app.state.as_mut().unwrap().v2.as_mut().unwrap();
    let template = v2.evses.get(&1).unwrap().clone();
    for id in 2..=64 {
        v2.evses.insert(id, template.clone());
    }
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::End);
    assert!(render(&app, 80, 24).contains("o overview"));
    press(&mut app, KeyCode::Char('?'));
    assert!(render(&app, 80, 24).contains("all connectors"));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('o'));
    let screen = render(&app, 80, 24);
    for expected in [
        "Overview",
        "64 EVSEs",
        "report #7",
        "PowerUp",
        "1/1",
        "Occupied",
        "▼",
    ] {
        assert!(screen.contains(expected), "{expected} in {screen}");
    }
    let first = line_with(&screen, "64 EVSEs");
    assert!(
        first.starts_with("  │") && first.ends_with('│'),
        "{first:?}"
    );
    for (w, h) in [(24, 8), (40, 12), (80, 24), (160, 40)] {
        app.size = (w, h);
        press(&mut app, KeyCode::End);
        let screen = render(&app, w, h);
        assert!(screen.contains("64/1"), "{screen}");
        if w >= 40 {
            assert!(line_with(&screen, "Overview").contains('▲'), "{screen}");
        }
        press(&mut app, KeyCode::Home);
        assert!(render(&app, w, h).contains("64 EVSEs"));
    }
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.focus, Focus::Details);
    assert_eq!(app.transaction_selection, 1);
    assert!(matches!(app.mode, Mode::Normal));
}

#[test]
fn overview_sanitizes_legacy_connector_info_for_display_and_copy() {
    let mut app = sized(loaded(), 80, 24);
    let state = app.state.as_mut().unwrap();
    state.connectors.get_mut(&1).unwrap().info = Some("plug\x1bged".into());
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Char('o'));
    let screen = render(&app, 80, 24);
    assert!(screen.contains("plug·ged"), "{screen}");
    let effects = press(&mut app, KeyCode::Char('c'));
    assert!(matches!(&effects[..], [Effect::Copy { text, .. }]
        if text.contains("plug·ged") && text.contains("NoError") && !text.contains('\x1b')));
}

#[test]
fn every_cut_pane_says_how_much_is_cut_and_the_selection_stays_visible() {
    let mut app = sized(app_v2(), 80, 24);
    many_transactions(&mut app, 20);
    let screen = render(&app, 80, 24);
    assert!(
        screen.contains("\u{25bc}"),
        "rows below are marked:\n{screen}"
    );
    assert!(screen.contains("tx0019"), "the newest row:\n{screen}");
    // Move to the last row: it scrolls into view and the rows above are marked.
    press(&mut app, KeyCode::Right);
    assert_eq!(app.focus, Focus::Details);
    for _ in 0..19 {
        press(&mut app, KeyCode::Down);
    }
    let screen = render(&app, 80, 24);
    assert!(screen.contains("tx0000"), "the selected row:\n{screen}");
    assert!(
        screen.contains("\u{25b2}"),
        "rows above are marked:\n{screen}"
    );
    // The station list is cut too: its marker sits on the border.
    let (mut many, _) = crate::tests::app_with(&["A", "B", "C", "D", "E"]);
    many.size = (80, 24);
    let screen = render(&many, 80, 24);
    assert!(
        line_with(&screen, "Stations 5/5").len() > 10 && screen.contains("\u{25bc} 4 more"),
        "{screen}"
    );
}

#[test]
fn enter_acts_only_on_a_row_that_is_on_screen() {
    let mut app = sized(app_v2(), 80, 24);
    press(&mut app, KeyCode::Right);
    assert_eq!(app.focus, Focus::Details);
    assert!(crate::ui::visible_transaction_rows(&app) > 0);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.mode, Mode::Detail(_)), "{:?}", app.mode);
    // A terminal with no room for the table: Enter says so, and `z` makes room.
    let mut cramped = sized(app_v2(), 40, 12);
    press(&mut cramped, KeyCode::Right);
    assert_eq!(crate::ui::visible_transaction_rows(&cramped), 0);
    press(&mut cramped, KeyCode::Enter);
    assert!(matches!(cramped.mode, Mode::Normal));
    assert!(
        cramped
            .notice
            .as_ref()
            .is_some_and(|n| n.text.contains("z zooms")),
        "{:?}",
        cramped.notice
    );
    press(&mut cramped, KeyCode::Char('z'));
    assert!(crate::ui::visible_transaction_rows(&cramped) > 0);
    press(&mut cramped, KeyCode::Enter);
    assert!(matches!(cramped.mode, Mode::Detail(_)));
}

#[test]
fn z_zooms_the_focused_pane_and_esc_or_z_restores_it() {
    for (w, h) in [(80, 24), (200, 50)] {
        let mut app = sized(loaded(), w, h);
        let normal = render(&app, w, h);
        assert!(normal.contains("Stations") && normal.contains("Log: CP-1"));
        // The list is focused: it fills the body.
        press(&mut app, KeyCode::Char('z'));
        assert!(app.zoom);
        let screen = render(&app, w, h);
        assert!(screen.contains("Stations 2/2"), "{screen}");
        assert!(!screen.contains("Log: CP-1") && !screen.contains("Station CP-1"));
        assert!(screen.contains("z unzoom"), "{screen}");
        press(&mut app, KeyCode::Esc);
        assert!(!app.zoom);
        assert_eq!(render(&app, w, h), normal);
        // The log.
        press(&mut app, KeyCode::BackTab);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, Focus::Log);
        press(&mut app, KeyCode::Char('z'));
        let screen = render(&app, w, h);
        assert!(screen.contains("Log: CP-1"), "{screen}");
        assert!(!screen.contains("Stations 2/2") && !screen.contains("Station CP-1"));
        press(&mut app, KeyCode::Char('z'));
        assert!(!app.zoom);
        // The details.
        press(&mut app, KeyCode::Left);
        assert_eq!(app.focus, Focus::Details);
        press(&mut app, KeyCode::Char('z'));
        let screen = render(&app, w, h);
        assert!(screen.contains("Station CP-1"), "{screen}");
        assert!(!screen.contains("Stations 2/2") && !screen.contains("Log: CP-1"));
    }
}

#[test]
fn both_protocols_start_the_details_with_the_same_line() {
    for app in [loaded(), app_v2()] {
        let screen = render(&sized(app, 120, 30), 120, 30);
        let line = line_with(&screen, "OCPP ");
        for part in ["connected for", "booted", "heartbeat"] {
            assert!(line.contains(part), "{part} is missing in {line:?}");
        }
    }
    let screen = render(&sized(app_v2(), 120, 30), 120, 30);
    assert!(screen.contains("events 4  duplicates 1"), "{screen}");
    let screen = render(&sized(loaded(), 120, 30), 120, 30);
    assert!(screen.contains("calls received"), "{screen}");
}

#[test]
fn log_rows_carry_the_key_fields_of_the_command() {
    use crate::app::update;
    use crate::tests::frame_msg;
    use kirby_csms_core::{Direction, Frame};
    use serde_json::json;
    let mut app = loaded();
    for (id, action, payload) in [
        ("c1", "Reset", json!({"type": "Soft"})),
        ("c2", "RemoteStartTransaction", json!({"idTag": "TAG1"})),
        (
            "c3",
            "RequestStartTransaction",
            json!({"remoteStartId": 1, "idToken": {"idToken": "TAG1", "type": "Central"}}),
        ),
        (
            "c4",
            "TriggerMessage",
            json!({"requestedMessage": "StatusNotification"}),
        ),
    ] {
        update(
            &mut app,
            frame_msg("CP-1", Direction::Out, Frame::call(id, action, payload)),
        );
    }
    let screen = render(&sized(app, 200, 50), 200, 50);
    for want in [
        "Reset type=Soft",
        "RemoteStartTransaction idTag=TAG1",
        "RequestStartTransaction remoteStartId=1 idToken=TAG1",
        "TriggerMessage requestedMessage=StatusNotification",
    ] {
        assert!(screen.contains(want), "{want}:\n{screen}");
    }
}

/// A detail popup wraps a long line (a JSON string with the station's reason) instead of
/// cutting it, and the keys scroll down to its last row.
#[test]
fn a_detail_popup_wraps_long_strings_and_scrolls_to_the_end() {
    let reason = "the station is not a battery swap station now (BatterySwapCtrlr.Enabled is false), see the device model";
    let mut lines: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
    lines.push(format!("    \"additionalInfo\": \"{reason}\""));
    let mut app = loaded();
    app.size = (80, 24);
    app.mode = Mode::Detail(kirby_ocpp_tui::app::Detail {
        title: "RequestBatterySwap: Rejected".to_owned(),
        lines,
        scroll: 0,
        copy: String::new(),
    });
    press(&mut app, KeyCode::End);
    let screen = render(&app, 80, 24);
    for part in [
        "    \"additionalInfo\": \"the station is not a battery swap station now",
        "      (BatterySwapCtrlr.Enabled is false), see the device model\"",
    ] {
        assert!(screen.contains(part), "the reason is cut:\n{screen}");
    }
}

/// A SEND frame of OCPP 2.1 reads as a row of its own kind with its key fields, not as raw
/// JSON.
#[test]
fn send_frames_show_as_send_rows_with_their_key_fields() {
    use kirby_csms_core::{Direction, Frame};
    let mut app = loaded();
    let payload = serde_json::json!({
        "id": 1, "pending": 0, "basetime": "2026-01-01T00:00:00Z",
        "data": [{"t": 0, "v": "1"}, {"t": 1, "v": "2"}],
    });
    crate::app::update(
        &mut app,
        crate::tests::frame_msg(
            "CP-1",
            Direction::In,
            Frame::send("s1", "NotifyPeriodicEventStream", payload),
        ),
    );
    app.size = (120, 30);
    let screen = render(&app, 120, 30);
    let row = line_with(&screen, "NotifyPeriodicEventStream");
    assert!(row.contains("SEND NotifyPeriodicEventStream id=1"), "{row}");
    assert!(!row.contains("RAW") && !row.contains("[6,"), "{row}");
}

/// The Error column fits the longest error code; the Info column takes what is left.
#[test]
fn the_error_column_shows_the_whole_error_code() {
    use kirby_ocpp_core::ocpp::types::ChargePointErrorCode;
    let mut app = loaded();
    if let Some(connector) = app.state.as_mut().and_then(|s| s.connectors.get_mut(&1)) {
        connector.error_code = ChargePointErrorCode::ConnectorLockFailure;
        connector.info = None;
    }
    for w in [160, 110] {
        app.size = (w, 40);
        let screen = render(&app, w, 40);
        assert!(
            line_with(&screen, "Charging").contains("ConnectorLockFailure"),
            "{w}:\n{screen}"
        );
    }
}

#[test]
fn the_frame_detail_shows_the_request_before_the_answer() {
    let mut app = loaded();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.focus, Focus::Log);
    // Select the answer row (the last): the request still comes first.
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Enter);
    let Mode::Detail(detail) = &app.mode else {
        panic!("frame detail: {:?}", app.mode);
    };
    let at = |needle: &str| {
        detail
            .lines
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no {needle}: {:?}", detail.lines))
    };
    assert!(at("--- request ---") < at("--- answer ---"));
    assert!(at("\"idTag\"") < at("\"idTagInfo\""));
}
