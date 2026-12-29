//! Key handling. Each [`Mode`] owns its keys; nothing falls through to another mode.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use kirby_ocpp_tui::app::{Detail, NoticeLevel};
use kirby_ocpp_tui::help::{HelpEvent, HelpState};
use kirby_ocpp_tui::text::TextInput;

use crate::actions::{self, ResultsList};
use crate::app::{
    App, ConfirmAction, Effect, Focus, Input, InputTarget, LogView, Mode, filter_label, next_filter,
};
use crate::form::{Form, FormEvent};

/// Rows a page key moves.
const PAGE: isize = 10;

pub fn handle(app: &mut App, key: KeyEvent, fx: &mut Vec<Effect>) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.quit = true;
        return;
    }
    match std::mem::replace(&mut app.mode, Mode::Normal) {
        Mode::Normal => normal(app, key, fx),
        Mode::Input(input) => text_input(app, input, key, fx),
        Mode::Help(mut state) => {
            let sections = crate::help::sections(app).len();
            if state.handle_key(key, sections) == HelpEvent::Stay {
                app.mode = Mode::Help(state);
            }
        }
        Mode::Detail(mut detail) => {
            if detail_key(app, &mut detail, key, fx) {
                app.mode = Mode::Detail(detail);
            }
        }
        Mode::Report(mut view) => {
            if let Some(detail) = &mut view.detail {
                if !detail_key(app, detail, key, fx) {
                    view.detail = None;
                }
            } else if !view.key(key) {
                return;
            }
            app.mode = Mode::Report(view);
        }
        Mode::Palette(p) => {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            actions::palette_key(app, p, key.code, ctrl, fx);
        }
        Mode::Form(form) => form_mode(app, *form, key, fx),
        Mode::Confirm(c) => match key.code {
            KeyCode::Char('y' | 'Y') => app.confirmed(c.action, fx),
            KeyCode::Char('q' | 'Q') if c.action == ConfirmAction::Quit => app.quit = true,
            _ => app.notify(NoticeLevel::Info, "cancelled"),
        },
        Mode::Results(list) => results_mode(app, list, key),
        Mode::Pending(sel) => pending_mode(app, sel, key, fx),
    }
}

/// Keys of the pending-commands list: move, `x` / `Delete` cancels the selected row.
fn pending_mode(app: &mut App, sel: usize, key: KeyEvent, fx: &mut Vec<Effect>) {
    let last = app.inflight.len().saturating_sub(1);
    let sel = match key.code {
        KeyCode::Esc | KeyCode::Char('q' | 'W') | KeyCode::Enter => return,
        KeyCode::Up | KeyCode::Char('k') => sel.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (sel + 1).min(last),
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::Char('x') | KeyCode::Delete => {
            app.mode = Mode::Pending(sel);
            app.cancel_call(sel, fx);
            return;
        }
        _ => sel,
    };
    app.mode = Mode::Pending(sel.min(last));
}

/// Pasted text goes into an open input, form or palette; elsewhere it is ignored.
pub fn paste(app: &mut App, text: &str, fx: &mut Vec<Effect>) {
    let one_line = text.replace(['\n', '\r'], " ");
    match &mut app.mode {
        Mode::Input(input) => {
            input.text.insert_str(&one_line);
            let (target, value) = (input.target, input.text.text().to_owned());
            apply_input(app, target, &value, fx);
        }
        Mode::Form(form) => form.paste(&one_line),
        Mode::Report(view) => view.paste(&one_line),
        Mode::Palette(p) => {
            p.query.insert_str(&one_line);
            p.refresh();
        }
        _ => {}
    }
}

fn normal(app: &mut App, key: KeyEvent, fx: &mut Vec<Effect>) {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return;
    }
    match key.code {
        KeyCode::Char('q') => app.request_quit(),
        KeyCode::Char('?') => app.mode = Mode::Help(HelpState::default()),
        KeyCode::Char(':') => app.open_palette(),
        KeyCode::Char('/') => open_input(app, input_target_for_focus(app.focus)),
        KeyCode::Char('s') if app.focus == Focus::Log => open_input(app, InputTarget::LogSearch),
        KeyCode::Tab | KeyCode::Right => {
            app.focus = match app.focus {
                Focus::Stations if app.details_focusable() => Focus::Details,
                _ => Focus::Log,
            }
        }
        KeyCode::BackTab | KeyCode::Left => {
            app.focus = match app.focus {
                Focus::Log if app.details_focusable() => Focus::Details,
                _ => Focus::Stations,
            }
        }
        // The zoom follows the focus: another pane is zoomed once the focus moves to it.
        KeyCode::Char('z') => app.zoom = !app.zoom,
        KeyCode::Char('o') if app.focus == Focus::Details => {
            if let Some(overview) = crate::ui::overview(app) {
                app.mode = Mode::Detail(overview);
            }
        }
        KeyCode::Up | KeyCode::Char('k') => step(app, -1, fx),
        KeyCode::Down | KeyCode::Char('j') => step(app, 1, fx),
        KeyCode::PageUp => step(app, -PAGE, fx),
        KeyCode::PageDown => step(app, PAGE, fx),
        KeyCode::Home => match app.focus {
            Focus::Stations => app.select_row(0, fx),
            Focus::Details => app.transaction_selection = 0,
            Focus::Log => app.log_mut().select_first(),
        },
        KeyCode::End => match app.focus {
            Focus::Stations => app.select_row(app.visible_len().saturating_sub(1), fx),
            Focus::Details => app.transaction_selection = app.transaction_count().saturating_sub(1),
            Focus::Log => app.log_mut().follow_tail(),
        },
        KeyCode::Char('G') => app.log_mut().follow_tail(),
        KeyCode::Char('a') => {
            app.view = match app.view {
                LogView::Station => LogView::All,
                LogView::All => LogView::Station,
            };
            let text = match app.view {
                LogView::Station => "log: selected station",
                LogView::All => "log: all stations",
            };
            app.notify(NoticeLevel::Info, text);
        }
        KeyCode::Char('f') => {
            let next = next_filter(app.log().filter);
            app.log_mut().set_filter(next);
            app.notify(NoticeLevel::Info, format!("filter: {}", filter_label(next)));
        }
        KeyCode::Char('p') => {
            app.log_mut().toggle_follow();
            let text = if app.log().follow {
                "following"
            } else {
                "paused"
            };
            app.notify(NoticeLevel::Info, text);
        }
        KeyCode::Char('y') => copy_row(app, fx),
        KeyCode::Char('Y') => copy_visible(app, fx),
        KeyCode::Char(c) => {
            if let Some(id) = app.action_for_key(c) {
                app.run_action(id, fx);
            } else if let Some(text) = app.unknown_key_notice(c) {
                // A key of the 2.x actions never does nothing silently.
                app.notify(NoticeLevel::Error, text);
            }
        }
        KeyCode::Esc => {
            if app.zoom {
                app.zoom = false;
            } else if !app.log().search.is_empty() {
                app.log_mut().search.clear();
                app.notify(NoticeLevel::Info, "search cleared");
            } else if !app.station_filter.is_empty() {
                app.set_station_filter("", fx);
                app.notify(NoticeLevel::Info, "filter cleared");
            }
        }
        KeyCode::Enter if app.focus == Focus::Log => app.open_detail(),
        KeyCode::Enter if app.focus == Focus::Details && app.transaction_count() == 0 => {
            app.notify(NoticeLevel::Info, "no transactions for this station");
        }
        // Only a row that is on screen is acted on.
        KeyCode::Enter if app.focus == Focus::Details && visible_transaction_rows(app) == 0 => {
            app.notify(
                NoticeLevel::Info,
                "no room for the transactions: z zooms this pane",
            );
        }
        KeyCode::Enter if app.focus == Focus::Details => {
            app.open_transaction_detail(app.transaction_selection);
        }
        _ => {}
    }
}

fn input_target_for_focus(focus: Focus) -> InputTarget {
    match focus {
        Focus::Stations | Focus::Details => InputTarget::Stations,
        Focus::Log => InputTarget::LogSearch,
    }
}

fn open_input(app: &mut App, target: InputTarget) {
    let current = match target {
        InputTarget::Stations => app.station_filter.clone(),
        InputTarget::LogSearch => app.log().search.clone(),
    };
    app.mode = Mode::Input(Input {
        target,
        text: TextInput::new(current),
    });
}

fn step(app: &mut App, delta: isize, fx: &mut Vec<Effect>) {
    match app.focus {
        Focus::Stations => app.move_cursor(delta, fx),
        Focus::Details => {
            app.transaction_selection = app
                .transaction_selection
                .saturating_add_signed(delta)
                .min(app.transaction_count().saturating_sub(1));
        }
        Focus::Log => app.log_mut().move_selection(delta),
    }
}

/// Rows of the transaction table that are on screen now.
fn visible_transaction_rows(app: &App) -> usize {
    crate::ui::visible_transaction_rows(app)
}

fn copy_row(app: &App, fx: &mut Vec<Effect>) {
    if let Some(entry) = app.log().selected() {
        fx.push(Effect::Copy {
            text: app.entry_text(entry),
            what: "row".to_owned(),
        });
    }
}

fn copy_visible(app: &App, fx: &mut Vec<Effect>) {
    let text: String = app
        .log()
        .visible()
        .into_iter()
        .map(|e| app.entry_text(e) + "\n")
        .collect();
    if !text.is_empty() {
        fx.push(Effect::Copy {
            text,
            what: "visible rows".to_owned(),
        });
    }
}

/// Applies the text of an input live, so the list and log narrow as one types.
fn apply_input(app: &mut App, target: InputTarget, text: &str, fx: &mut Vec<Effect>) {
    match target {
        InputTarget::Stations => app.set_station_filter(text, fx),
        InputTarget::LogSearch => text.clone_into(&mut app.log_mut().search),
    }
}

fn text_input(app: &mut App, mut input: Input, key: KeyEvent, fx: &mut Vec<Effect>) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            apply_input(app, input.target, "", fx);
            return;
        }
        KeyCode::Enter => {
            let n = match input.target {
                InputTarget::Stations => app.visible_len(),
                InputTarget::LogSearch => app.log().visible_count(),
            };
            if !input.text.is_empty() {
                app.notify(NoticeLevel::Info, format!("{n} matching rows"));
            }
            return;
        }
        KeyCode::Char('u') if ctrl => input.text = TextInput::new(""),
        KeyCode::Char(_) if ctrl || key.modifiers.contains(KeyModifiers::ALT) => {}
        KeyCode::Char(c) => input.text.insert_char(c),
        KeyCode::Backspace => input.text.backspace(),
        KeyCode::Delete => input.text.delete(),
        KeyCode::Left => input.text.left(),
        KeyCode::Right => input.text.right(),
        KeyCode::Home => input.text.home(),
        KeyCode::End => input.text.end(),
        _ => {}
    }
    let (target, value) = (input.target, input.text.text().to_owned());
    apply_input(app, target, &value, fx);
    app.mode = Mode::Input(input);
}

fn detail_key(app: &App, d: &mut Detail, key: KeyEvent, fx: &mut Vec<Effect>) -> bool {
    // The popup wraps long lines: scroll over the rows it draws.
    let rows = crate::ui::detail_rows(&d.lines, app.size.0).len();
    let height = kirby_ocpp_tui::ui::content_height(app.size.1, rows);
    let max = rows.saturating_sub(usize::from(height.saturating_sub(2)));
    d.scroll = d.scroll.min(max);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => return false,
        KeyCode::Up | KeyCode::Char('k') => d.scroll = d.scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => d.scroll = (d.scroll + 1).min(max),
        KeyCode::PageUp => d.scroll = d.scroll.saturating_sub(10),
        KeyCode::PageDown => d.scroll = (d.scroll + 10).min(max),
        KeyCode::Home | KeyCode::Char('g') => d.scroll = 0,
        KeyCode::End | KeyCode::Char('G') => d.scroll = max,
        KeyCode::Char('c' | 'y') => fx.push(Effect::Copy {
            text: d.copy.clone(),
            what: "detail".to_owned(),
        }),
        _ => {}
    }
    true
}

fn form_mode(app: &mut App, mut form: Form, key: KeyEvent, fx: &mut Vec<Effect>) {
    match form.handle_key(key) {
        FormEvent::None => app.mode = Mode::Form(Box::new(form)),
        FormEvent::Cancel => {}
        FormEvent::Submit => match form.submit() {
            Some(submitted) => {
                let station = form.station.clone();
                app.submitted(&station, submitted, fx);
            }
            None => app.mode = Mode::Form(Box::new(form)),
        },
    }
}

fn results_mode(app: &mut App, mut list: ResultsList, key: KeyEvent) {
    let count = actions::results_of(app, &list.station).count();
    let max = count.saturating_sub(1);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q' | 'r') => return,
        KeyCode::Up | KeyCode::Char('k') => list.selected = list.selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => list.selected = (list.selected + 1).min(max),
        KeyCode::Home | KeyCode::Char('g') => list.selected = 0,
        KeyCode::End | KeyCode::Char('G') => list.selected = max,
        KeyCode::Enter => {
            let detail = actions::results_of(app, &list.station)
                .nth(list.selected)
                .map(actions::ResultRecord::detail);
            if let Some(detail) = detail {
                app.mode = Mode::Detail(detail);
            }
            return;
        }
        _ => {}
    }
    app.mode = Mode::Results(list);
}
