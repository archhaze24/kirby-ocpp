use std::sync::Arc;

use crossterm::event::KeyCode;
use kirby_csms_core::{MAX_REPORT_ROWS, ReportInfo, ReportRow};
use kirby_ocpp_tui::text::is_unsafe_char;

use super::tests::{app_v2, app_v2_on, loaded, render};
use crate::actions::ActionId;
use crate::app::{App, Effect, Mode, Msg, update};
use crate::tests::{press, type_text};

fn latest(app: &mut App) -> &mut ReportInfo {
    app.state
        .as_mut()
        .unwrap()
        .v2
        .as_mut()
        .unwrap()
        .last_report
        .as_mut()
        .unwrap()
}

fn row(i: usize) -> ReportRow {
    ReportRow {
        component: "EVSE".into(),
        component_instance: Some("left".into()),
        evse: Some(12),
        connector: Some(2),
        variable: format!("Limit{i}"),
        variable_instance: Some("DC".into()),
        attribute: "Actual".into(),
        value: Some(format!("Value{i}")),
        mutability: Some("ReadOnly".into()),
        data_type: Some("string".into()),
        unit: Some("Wh".into()),
    }
}

#[test]
fn browse_all_retained_rows_and_filter_on_both_versions() {
    for (protocol, w, h) in [("ocpp2.0.1", 80, 24), ("ocpp2.1", 120, 35)] {
        let mut app = app_v2_on(protocol);
        app.size = (w, h);
        let report = latest(&mut app);
        report.rows = Arc::new((1..=MAX_REPORT_ROWS).map(row).collect());
        report.truncated = true;
        report.incomplete = true;
        let screen = render(&app, w, h);
        assert!(!screen.contains("report #7 complete"), "{screen}");
        assert_eq!(app.action_for_key('v'), Some(ActionId::BrowseReport));
        assert_eq!(press(&mut app, KeyCode::Char('v')), Vec::<Effect>::new());
        let screen = render(&app, w, h);
        for expected in [
            "Report #7",
            "CP-1",
            "Row 1/2000",
            "More parts pending",
            "Missing parts",
            "Truncated",
            "EVSE/C",
            "12/2",
            "EVSE[left]",
            "Limit1[DC]",
            "Actual",
            "Value1",
            "filter",
            "detail",
        ] {
            assert!(screen.contains(expected), "{expected} in {screen}");
        }
        press(&mut app, KeyCode::PageDown);
        assert!(render(&app, w, h).contains("Row 11/2000"));
        press(&mut app, KeyCode::End);
        assert!(render(&app, w, h).contains("Limit2000[DC]"));
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste("vAlUe2000".into()));
        let screen = render(&app, w, h);
        assert!(screen.contains("Row 1/1 of 2000"), "{screen}");
        assert!(!screen.contains("Limit1[DC]"));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let screen = render(&app, w, h);
        for text in [
            "Attribute 1/1",
            "ReadOnly",
            "Value2000",
            "Wh",
            "Connector",
            "back",
        ] {
            assert!(screen.contains(text), "{text} in {screen}");
        }
        press(&mut app, KeyCode::Esc);
        assert!(render(&app, w, h).contains("Row 1/1 of 2000"));
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Esc);
        assert!(render(&app, w, h).contains("Row 1/2000"));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
    }
}

#[test]
fn narrow_reports_keep_warnings_and_the_selected_value_visible() {
    let mut app = app_v2_on("ocpp2.1");
    let report = latest(&mut app);
    report.rows = Arc::new((1..=MAX_REPORT_ROWS).map(row).collect());
    report.truncated = true;
    report.tbc = false;
    press(&mut app, KeyCode::Char('v'));
    type_text(&mut app, "/limit");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::End);
    for (w, h) in [(40, 12), (24, 8)] {
        let screen = render(&app, w, h);
        for expected in ["Report #7", "2000/2000", "Truncated", "limit", "> "] {
            assert!(screen.contains(expected), "{expected} in {screen}");
        }
    }

    let Mode::Report(view) = &mut app.mode else {
        panic!("report closed");
    };
    view.report.tbc = true;
    view.report.incomplete = true;
    let screen = render(&app, 24, 8);
    for expected in ["Pending", "Missing", "Truncated", "2000/2000", "> "] {
        assert!(screen.contains(expected), "{expected} in {screen}");
    }
}

#[test]
fn scrolling_up_after_end_moves_the_report_detail_immediately() {
    let mut app = app_v2();
    app.size = (40, 12);
    let mut long = row(9);
    long.value = Some(format!("{} END", "x".repeat(350)));
    latest(&mut app).rows = Arc::new(vec![long]);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::End);
    let last = render(&app, 40, 12);
    assert!(last.contains("END"), "{last}");
    press(&mut app, KeyCode::Up);
    let above = render(&app, 40, 12);
    assert!(!above.contains("END"), "{above}");
}

#[test]
fn report_parts_update_the_filtered_rows_and_replace_stale_details() {
    let mut app = app_v2();
    press(&mut app, KeyCode::Char('v'));
    assert!(render(&app, 80, 24).contains("No visible attributes"));
    type_text(&mut app, "/limit7");
    press(&mut app, KeyCode::Enter);
    let refresh = |app: &mut App| {
        let state = app.state.clone().map(Box::new);
        update(
            app,
            Msg::Refreshed {
                states: vec![("CP-1".into(), state)],
                info: None,
            },
        );
    };
    let report = latest(&mut app);
    report.rows = Arc::new(vec![row(7)]);
    report.seq_no += 1;
    refresh(&mut app);
    assert!(render(&app, 80, 24).contains("Limit7[DC]"));
    press(&mut app, KeyCode::Enter);
    let report = latest(&mut app);
    Arc::make_mut(&mut report.rows).push(row(70));
    report.seq_no += 1;
    report.tbc = false;
    refresh(&mut app);
    assert!(render(&app, 80, 24).contains("ReadOnly"));
    press(&mut app, KeyCode::Esc);
    let screen = render(&app, 80, 24);
    assert!(
        screen.contains("Row 1/2 of 2") && screen.contains("All parts received"),
        "{screen}"
    );
    press(&mut app, KeyCode::Enter);
    let next = latest(&mut app);
    next.request_id += 1;
    next.seq_no = 0;
    next.rows = Arc::new(vec![row(4)]);
    refresh(&mut app);
    let screen = render(&app, 80, 24);
    assert!(
        screen.contains("Report #8") && screen.contains("No matching attributes"),
        "{screen}"
    );
    assert!(!screen.contains("Value7"));
}

#[test]
fn terminal_and_copy_exclude_control_characters_and_hidden_values() {
    let mut app = app_v2();
    let mut visible = row(9);
    let mut hidden = row(1);
    let mut secret = row(2);
    visible.component.push('\x1b');
    visible.variable.push('\u{202e}');
    visible.value = Some(format!("{}\n\x1bEND", "x".repeat(240)));
    visible.unit = Some("Wh\u{202e}".into());
    hidden.mutability = Some("WriteOnly".into());
    hidden.value = Some("private-marker".into());
    secret.variable = "AuthorizationKey".into();
    secret.value = Some("private-marker".into());
    latest(&mut app).rows = Arc::new(vec![visible, hidden, secret]);
    press(&mut app, KeyCode::Char('v'));
    for (w, h) in [(24, 8), (80, 24), (120, 35)] {
        let screen = render(&app, w, h);
        assert!(!screen.lines().any(|l| l.chars().any(is_unsafe_char)));
        assert!(!screen.contains("private-marker") && !screen.contains("AuthorizationKey"));
        if w >= 80 {
            assert!(screen.contains("(write only)"), "{screen}");
        }
    }
    press(&mut app, KeyCode::Enter);
    let screen = render(&app, 80, 24);
    assert!(screen.contains("END"), "{screen}");
    let effects = press(&mut app, KeyCode::Char('c'));
    assert!(matches!(effects.as_slice(), [Effect::Copy { text, .. }]
        if text.contains("END") && !text.lines().any(|l| l.chars().any(is_unsafe_char))));
    press(&mut app, KeyCode::Esc);
    type_text(&mut app, "/private-marker");
    assert!(render(&app, 80, 24).contains("No matching attributes"));
}

#[test]
fn browsing_a_report_needs_a_2_x_report_but_no_live_connection() {
    let mut old = loaded();
    press(&mut old, KeyCode::Char('v'));
    assert!(old.notice.unwrap().text.contains("OCPP 1.6"));
    let mut app = app_v2();
    app.stations[0].connected = false;
    assert!(app.reason_for(ActionId::BrowseReport).is_none());
    app.state.as_mut().unwrap().v2.as_mut().unwrap().last_report = None;
    press(&mut app, KeyCode::Char('v'));
    assert!(app.notice.as_ref().unwrap().text.contains("disconnected"));
    app.stations[0].connected = true;
    press(&mut app, KeyCode::Char('v'));
    assert!(app.notice.unwrap().text.contains("GetBaseReport"));
}
