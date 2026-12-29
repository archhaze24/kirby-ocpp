//! Drawing of the OCPP 2.x UI. `draw2` is a pure function of the [`App2`]; it never mutates
//! it.

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::types::WireEnum;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::actions::Tab2;
use super::app::{App2, ConfirmAction2, Mode2};
use super::{browser, panes};
use crate::app::{Focus, NoticeLevel};
use crate::help::{HelpSection, row};
use crate::text::{sanitize, truncate, width};
use crate::theme::{Level, level_mark};
use crate::ui::overlays::{self, PendingRow, help_everywhere, tab_rows};
use crate::ui::{MIN_SIZE, WIDE, chip, dim, hint_line, hint_line_pinned, too_small};

/// Draws the whole UI: header, panes, footer and the overlay of the current mode.
pub fn draw2(f: &mut Frame<'_>, app: &App2) {
    draw_in(f, app, f.area());
    if app.mono {
        crate::theme::apply_monochrome(f.buffer_mut());
    }
}

/// Draws the UI of one station into `area` of a larger screen (the fleet view puts a selector
/// row above it).
pub(crate) fn draw_in(f: &mut Frame<'_>, app: &App2, area: Rect) {
    if area.width < MIN_SIZE.0 || area.height < MIN_SIZE.1 {
        too_small(f, area, MIN_SIZE);
        return;
    }
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(3),
        Constraint::Length(2),
    ])
    .areas(area);
    draw_header(f, app, header);
    draw_body(f, app, body);
    draw_footer(f, app, footer);
    draw_overlay(f, app, area);
}

fn draw_body(f: &mut Frame<'_>, app: &App2, area: Rect) {
    if app.zoom || area.height < crate::ui::MIN_STACK_HEIGHT {
        match app.focus {
            Focus::Connectors => panes::evses(f, app, area),
            Focus::Details => panes::details(f, app, area),
            Focus::Actions => panes::actions(f, app, area),
            Focus::Log => panes::log(f, app, area),
        }
        return;
    }
    let rows: usize = app
        .snapshot
        .evses
        .iter()
        .map(|e| e.connectors.len().max(1))
        .sum();
    if area.width >= WIDE {
        let [evses, details, actions, log] =
            crate::ui::wide_areas(area, rows, app.tab_actions().len());
        panes::evses(f, app, evses);
        panes::details(f, app, details);
        panes::actions(f, app, actions);
        panes::log(f, app, log);
    } else {
        let rows = u16::try_from(rows).unwrap_or(u16::MAX);
        let list_h = crate::ui::list_height(usize::from(rows), area.height, 7);
        let mid_h = crate::ui::band_height(area.height, list_h);
        let [evses, mid, log] = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(mid_h),
            Constraint::Min(3),
        ])
        .areas(area);
        panes::evses(f, app, evses);
        if mid.width >= 60 {
            let [details, actions] =
                Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .areas(mid);
            panes::details(f, app, details);
            panes::actions(f, app, actions);
        } else if app.focus == Focus::Details {
            // No room for both: the pane that has the keys takes the place.
            panes::details(f, app, mid);
        } else {
            panes::actions(f, app, mid);
        }
        panes::log(f, app, log);
    }
}

fn draw_header(f: &mut Frame<'_>, app: &App2, area: Rect) {
    let s = &app.snapshot;
    let w = usize::from(area.width);
    let (conn_text, conn_color) = if s.powered_off {
        ("Power off".to_owned(), Color::Yellow)
    } else {
        panes::connection_text(s.connection)
    };
    let (reg_text, reg_color) = match s.registration {
        _ if s.powered_off => ("1 P to restart".to_owned(), Color::Yellow),
        Some(r) if s.booted() => (r.as_str().to_owned(), Color::Green),
        Some(r) => (r.as_str().to_owned(), Color::Yellow),
        None => ("not booted".to_owned(), crate::theme::SECONDARY),
    };
    // The chips in the order they give way to a narrow terminal: the connection and the
    // registration always stay.
    let mut chips = vec![chip(&conn_text, conn_color), chip(&reg_text, reg_color)];
    let protocol = s.protocol.strip_prefix("ocpp").unwrap_or(&s.protocol);
    let mut optional = vec![chip(&format!("OCPP {}", sanitize(protocol)), Color::Blue)];
    match app.ev_waits.waits.as_slice() {
        [] => {}
        [one] => optional.push(chip(
            &format!("EVSE {} waits for the EV", one.evse),
            Color::Yellow,
        )),
        many => optional.push(chip(
            &format!("{} EVSEs wait for the EV", many.len()),
            Color::Yellow,
        )),
    }
    if !app.pending.is_empty() {
        optional.push(chip(
            &format!("{} pending", app.pending.len()),
            Color::Yellow,
        ));
    }
    let scenario = &app.scenario;
    if scenario.running {
        optional.push(chip("scenario running", Color::Yellow));
    } else if let Some(r) = &scenario.report {
        optional.push(if r.passed {
            chip("scenario passed", Color::Green)
        } else if r.cancelled {
            chip("scenario cancelled", Color::Yellow)
        } else {
            chip("scenario failed", Color::Red)
        });
    }
    for c in optional {
        let used: usize = chips.iter().map(|c| c.width() + 1).sum();
        if used + c.width() + 1 + 10 <= w {
            chips.push(c);
        }
    }
    let mut spans = crate::ui::station_status(&s.charge_point_id, chips, w);
    let used: usize = spans.iter().map(Span::width).sum();
    if w > used + 4 {
        spans.push(Span::styled(
            format!("  {}", truncate(&sanitize(&app.url), w - used - 2)),
            dim(),
        ));
    }
    let evse_line = match app.selected_evse() {
        Some(e) => {
            let status = e.connectors.first().map_or("-", |c| c.status.as_str());
            if e.transaction.is_none() && app.ev_waits.at(e.id).is_some() {
                format!(" EVSE {} | EV wait | {status} | {} Wh", e.id, e.meter_wh)
            } else {
                let tx = e.transaction.as_ref().map_or_else(
                    || "no transaction".to_owned(),
                    |t| {
                        format!(
                            "tx {}",
                            sanitize(&t.transaction_id)
                                .chars()
                                .take(8)
                                .collect::<String>()
                        )
                    },
                );
                format!(" EVSE {} | {status} | {tx} | {} Wh", e.id, e.meter_wh)
            }
        }
        None => " no EVSE".to_owned(),
    };
    let lines = vec![
        Line::from(spans),
        Line::styled(truncate(&evse_line, w), dim()),
        tab_line(app, w),
    ];
    f.render_widget(Paragraph::new(lines), area);
}

fn tab_line(app: &App2, w: usize) -> Line<'static> {
    let full: usize = Tab2::ALL.iter().map(|t| width(t.title()) + 5).sum();
    let active = Style::new()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    if let Some(line) =
        crate::ui::compact_tabs(w, Tab2::ALL.len(), app.tab.index(), app.tab.title(), active)
    {
        return line;
    }
    let spans: Vec<Span<'static>> = Tab2::ALL
        .iter()
        .flat_map(|t| {
            let on = *t == app.tab;
            let label = if full <= w || on {
                format!(" {} {} ", t.index() + 1, t.title())
            } else {
                format!(" {} ", t.index() + 1)
            };
            [
                Span::styled(label, if on { active } else { Style::new() }),
                Span::raw(" "),
            ]
        })
        .collect();
    Line::from(spans)
}

fn draw_footer(f: &mut Frame<'_>, app: &App2, area: Rect) {
    let w = usize::from(area.width);
    let first = if let Some(n) = &app.notice {
        let (color, level) = match n.level {
            NoticeLevel::Info => (Color::Cyan, Level::Info),
            NoticeLevel::Success => (Color::Green, Level::Success),
            NoticeLevel::Error => (Color::Red, Level::Error),
        };
        let mark = if app.mono {
            format!(" {}", level_mark(level))
        } else {
            String::new()
        };
        let text = format!("{mark} {}", n.text);
        if matches!(app.mode, Mode2::Normal)
            && let Some(rows) = crate::ui::long_notice(&text, Style::new().fg(color), w)
        {
            f.render_widget(Paragraph::new(rows), area);
            return;
        }
        Line::styled(truncate(&text, w), Style::new().fg(color))
    } else if let Some(label) = app.pending.first() {
        let more = match app.pending.len() {
            0 | 1 => String::new(),
            n => format!(" (+{})", n - 1),
        };
        let elapsed = crate::app::elapsed_text(app.now.saturating_duration_since(label.since));
        Line::styled(
            truncate(
                &format!(
                    " waiting... {} {elapsed}{more}  (W: list)",
                    sanitize(&label.label)
                ),
                w,
            ),
            Style::new().fg(Color::Yellow),
        )
    } else if let (Mode2::Normal, Some(a)) = (&app.mode, app.selected_action()) {
        match app.reason_for2(a.id) {
            Some(why) => Line::styled(
                truncate(&format!(" {}: disabled, {why}", a.label), w),
                Style::new().fg(Color::Yellow),
            ),
            None => Line::styled(truncate(&format!(" {}", a.desc), w), dim()),
        }
    } else {
        Line::raw("")
    };
    let line = if matches!(app.mode, Mode2::Normal) {
        hint_line_pinned(&hints(app), PINNED_HINTS, w)
    } else {
        hint_line(&hints(app), w)
    };
    f.render_widget(Paragraph::new(vec![first, line]), area);
}

/// Always on the footer in normal mode; the last hints to go in a narrow terminal.
const PINNED_HINTS: &[(&str, &str)] = &[("?", "help"), (":", "palette")];

/// `(key, label)` pairs, most important first.
fn hints(app: &App2) -> Vec<(&'static str, &'static str)> {
    match &app.mode {
        Mode2::Normal => {
            let mut v = Vec::new();
            if !app.pending.is_empty() {
                v.push(("W", "pending"));
            }
            if app.focus == Focus::Log {
                v.push(("Enter", "detail"));
                if app.tab == Tab2::Logs {
                    v.extend([
                        ("y", "copy"),
                        ("f", "filter"),
                        ("s", "search"),
                        ("p", "pause"),
                    ]);
                } else {
                    v.push(("5", "log keys"));
                }
            } else if app.focus == Focus::Actions {
                v.push(("Enter", "run"));
            }
            if app.zoom {
                v.insert(0, ("z/Esc", "back"));
            }
            v.extend([("↑↓", "move"), ("←→", "pane"), ("1-6", "tab")]);
            if app.in_fleet {
                // `[ ]` goes last: at 80 columns the line has room for one hint less.
                v.extend([("< >", "station"), ("q", "quit"), ("[ ]", "EVSE")]);
            } else {
                v.extend([("[ ]", "EVSE"), ("q", "quit")]);
            }
            if !app.zoom {
                v.push(("z", "zoom"));
            }
            v
        }
        Mode2::Pending(_) => vec![("↑↓", "select"), ("x/Del", "cancel"), ("Esc", "close")],
        Mode2::Palette(_) => vec![("Enter", "run"), ("Esc", "close"), ("↑↓", "select")],
        Mode2::Form(_) => vec![
            ("Enter", "submit"),
            ("Esc", "cancel"),
            ("Tab", "next field"),
            ("←→", "choose/move"),
        ],
        Mode2::Choice(c) if super::forms::is_master_choice(c) => {
            vec![("Enter", "stop"), ("Esc", "cancel"), ("↑↓", "move")]
        }
        Mode2::Choice(_) => vec![("Enter", "select"), ("Esc", "cancel"), ("↑↓", "move")],
        Mode2::Help(_) => vec![("←→", "section"), ("↑↓", "scroll"), ("Esc", "close")],
        Mode2::Detail(_) => vec![("Esc", "close"), ("↑↓", "scroll"), ("c", "copy")],
        Mode2::Confirm(c) if c.action == ConfirmAction2::Quit => {
            vec![("y/q", "quit"), ("n/Esc", "stay")]
        }
        Mode2::Confirm(_) => vec![("y", "yes"), ("n", "no")],
        Mode2::DeviceModel(b) if b.filtering => {
            vec![("Enter", "keep"), ("Esc", "clear"), ("↑↓", "move")]
        }
        Mode2::DeviceModel(_) => vec![
            ("Enter", "edit/show"),
            ("/", "filter"),
            ("↑↓", "move"),
            ("Esc", "close"),
        ],
    }
}

fn draw_overlay(f: &mut Frame<'_>, app: &App2, area: Rect) {
    match &app.mode {
        Mode2::Normal => {}
        Mode2::Palette(p) => overlays::palette(f, p, area, |i| {
            app.catalog.get(i).map_or_else(
                || (String::new(), true),
                |a| {
                    // A letter works on its own tab only, so other rows show none.
                    let key = if a.tab == app.tab { a.key } else { None };
                    (
                        format!(
                            "{}{}: {}",
                            overlays::key_column(key),
                            a.tab.title(),
                            a.label
                        ),
                        app.reason_for2(a.id).is_some(),
                    )
                },
            )
        }),
        Mode2::Form(form) => overlays::form(f, form, area),
        Mode2::Choice(c) => overlays::choice(f, c, area),
        Mode2::Help(state) => crate::help::draw(f, area, &help_sections2(app), state),
        Mode2::Detail(d) => overlays::detail(f, d, area, &app.details.popup_max),
        Mode2::Confirm(c) => {
            overlays::confirm(f, &c.message, c.action == ConfirmAction2::Quit, area);
        }
        Mode2::DeviceModel(b) => browser::draw(f, &app.snapshot.variables, b, area),
        Mode2::Pending(sel) => {
            let rows: Vec<PendingRow> = app
                .pending
                .iter()
                .map(|p| PendingRow {
                    elapsed: crate::app::elapsed_text(app.now.saturating_duration_since(p.since)),
                    text: sanitize(&p.label),
                    cancellable: p.action.as_deref().is_some_and(|a| a != "TransactionEvent"),
                })
                .collect();
            overlays::pending_list(f, area, &rows, *sel);
        }
    }
}

/// The sections of the help popup of an OCPP 2.x station: the current tab first.
pub fn help_sections2(app: &App2) -> Vec<HelpSection> {
    let mut lines = Vec::new();
    match app.tab {
        Tab2::Station => lines.push(row(
            "",
            "The station connects and boots at startup; the header shows the state.",
        )),
        Tab2::Evse if app.snapshot.battery_swap.enabled => lines.push(row(
            "",
            "Battery swap is on. Each EVSE is a battery slot, so cable and EV readiness controls are disabled. i inserts a battery, o removes it, s runs a swap.",
        )),
        Tab2::Evse => lines.push(row(
            "",
            "Use [ ] to select an EVSE. Press v before or after plugging in to make the EV accept or refuse power. The connector status follows the EVSE state.",
        )),
        Tab2::Transaction => lines.push(row(
            "Flow",
            "p plug → a authorize → t start/present → m meter → e stop (p is on the EVSE tab; t acts as TxStartPoint says)",
        )),
        Tab2::Data => lines.push(row(
            "",
            if app.protocol == Protocol::V21 {
                "Vendor messages, raw CALLs checked against the OCPP schema, and periodic event streams of device-model variables."
            } else {
                "Vendor messages and raw CALLs checked against the OCPP schema."
            },
        )),
        Tab2::Logs => lines.push(row(
            "",
            "The log pane has the keys; Enter opens the detail of the selected row.",
        )),
        Tab2::Scenarios => lines.push(row(
            "",
            "Run a built-in scenario or a scenario file; the Scenario pane shows the steps.",
        )),
    }
    lines.extend(tab_rows(
        app.catalog
            .iter()
            .filter(|a| a.tab == app.tab)
            .map(|a| (a.key, a.label.as_str())),
    ));
    if app.tab == Tab2::Station {
        lines.push(row(
            "",
            "In the device model, / filters and Enter edits a writable variable.",
        ));
    }
    vec![
        HelpSection::new("This tab", lines),
        help_everywhere("1-6", "EVSE", Tab2::Logs.index() + 1, app.in_fleet),
    ]
}
