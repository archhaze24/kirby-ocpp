//! Palette, form, confirmation and results list.

use kirby_ocpp_tui::forms::SECRET_HINT;
use kirby_ocpp_tui::text::{sanitize, truncate, width, wrap_text};
use kirby_ocpp_tui::theme::{Level, level_mark};
use kirby_ocpp_tui::ui::{dim, popup_width};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

use super::{centered, popup};
use crate::actions::{Palette, ResultsList, results_of};
use crate::app::{App, Confirm, ConfirmAction};
use crate::form::{Field, FieldKind, Form};

const SELECTED: Style = Style::new().add_modifier(Modifier::REVERSED);

pub(super) fn palette(f: &mut Frame<'_>, app: &App, p: &Palette, area: Rect) {
    let h = u16::try_from(p.results.len() + 3)
        .unwrap_or(u16::MAX)
        .min(area.height.saturating_sub(2))
        .max(4);
    let rect = centered(area, 78.min(area.width.saturating_sub(2)), h);
    let inner = popup(f, rect, "Actions");
    if inner.height < 2 {
        return;
    }
    let w = usize::from(inner.width);
    let (shown, col) = p.query.window(w.saturating_sub(3));
    let mut prompt = vec![
        Span::styled(": ", Style::new().fg(Color::Cyan)),
        Span::raw(sanitize(&shown)),
    ];
    if p.query.is_empty() {
        prompt.push(Span::styled("type to filter", dim()));
    }
    f.render_widget(
        Paragraph::new(Line::from(prompt)),
        Rect { height: 1, ..inner },
    );
    f.set_cursor_position(Position::new(
        inner.x + 2 + u16::try_from(col).unwrap_or(0),
        inner.y,
    ));
    let items: Vec<ListItem<'_>> = p
        .rows()
        .map(|a| {
            let why = app.reason_for(a.id);
            let key = a.key.map_or_else(|| "  ".to_owned(), |k| format!("{k} "));
            let text = match &why {
                Some(why) => format!("{key} {} ({why})", a.label()),
                None => format!("{key} {}", a.label()),
            };
            let style = if why.is_some() { dim() } else { Style::new() };
            ListItem::new(truncate(&text, w)).style(style)
        })
        .collect();
    let mut state =
        ListState::default().with_selected((!p.results.is_empty()).then_some(p.selected));
    let rows = inner.height - 1;
    f.render_stateful_widget(
        List::new(items).highlight_style(SELECTED),
        Rect {
            y: inner.y + 1,
            height: rows,
            ..inner
        },
        &mut state,
    );
    // Rows cut off above and below say so on the border, as the panes do.
    let above = state.offset();
    let below = p.results.len().saturating_sub(above + usize::from(rows));
    border_markers(f, rect, above, below);
}

/// `▲ N more` on the top border and `▼ N more` on the bottom border of the popup `rect`,
/// right-aligned; nothing for a count of zero.
pub(super) fn border_markers(f: &mut Frame<'_>, rect: Rect, above: usize, below: usize) {
    use kirby_ocpp_tui::ui::{more_above, more_below};
    if rect.width < 4 || rect.height < 2 {
        return;
    }
    let row = |y: u16| Rect::new(rect.x + 1, y, rect.width - 2, 1);
    for (count, text, y) in [
        (above, more_above(above), rect.y),
        (below, more_below(below), rect.bottom() - 1),
    ] {
        if count > 0 {
            let text = format!(" {text} ");
            let w = u16::try_from(width(&text)).unwrap_or(u16::MAX);
            let area = row(y);
            let x = area.right().saturating_sub(w).max(area.x);
            f.render_widget(
                Paragraph::new(Line::styled(text, dim())),
                Rect::new(x, y, area.right() - x, 1),
            );
        }
    }
}

fn field_value(fl: &Field, w: usize, focused: bool, secret: bool) -> (String, Option<usize>) {
    if fl.kind == FieldKind::Select {
        let cur = fl.chosen().unwrap_or("(none)");
        if fl.options.len() == 1 {
            // Nothing to choose: the value without the arrows.
            return (cur.to_owned(), None);
        }
        let short = format!("◀ {cur} ▶");
        let full = format!("{short}  ({}/{})", fl.option + 1, fl.options.len());
        let value = if width(&full) <= w {
            full
        } else if width(&short) <= w {
            short
        } else {
            truncate(cur, w)
        };
        (value, None)
    } else {
        let (shown, col) = if secret {
            fl.input.masked().window(w)
        } else {
            fl.input.window(w)
        };
        (shown, focused.then_some(col))
    }
}

/// Lines a hint or an error may take under its field.
const NOTE_LINES: usize = 3;
/// The widest a form gets: room for long hints and JSON values on a wide terminal.
const FORM_MAX: u16 = 120;
/// The width a form asks for on a terminal of the usual sizes.
const FORM_MIN: u16 = 90;

/// Lines under a field: its error, the hint of a hidden value, or the hint of the focused
/// field, each wrapped to three lines. A required field nobody edited yet shows `required`
/// (its hint while focused) as a hint, not as an error.
fn field_notes(fl: &Field, secret: bool, focused: bool, w: usize) -> Vec<(String, bool)> {
    let wrapped = |text: &str, is_error: bool| -> Vec<(String, bool)> {
        wrap_text(&sanitize(text), w, NOTE_LINES)
            .into_iter()
            .map(|l| (l, is_error))
            .collect()
    };
    if fl.error.is_some() && fl.is_quiet() {
        let text = if focused && !fl.hint.is_empty() {
            fl.hint
        } else {
            "required"
        };
        wrapped(text, false)
    } else if let Some(err) = &fl.error {
        wrapped(err, true)
    } else if secret {
        vec![(truncate(SECRET_HINT, w), false)]
    } else if focused && !fl.hint.is_empty() {
        wrapped(fl.hint, false)
    } else {
        vec![(String::new(), false)]
    }
}

/// Widths of a form at terminal width `area_width`: the popup, the label column and the room
/// for the value or note beside it. Hidden fields take no column. The form grows with the
/// terminal from 90 up to 120 columns.
pub(super) fn form_columns(form: &Form, area_width: u16) -> (u16, usize, usize) {
    let want = area_width.saturating_sub(4).clamp(FORM_MIN, FORM_MAX);
    let width_cells = popup_width(area_width, want);
    let inner_w = usize::from(width_cells.saturating_sub(2));
    let label_w = form
        .fields
        .iter()
        .filter(|x| !x.is_hidden())
        .map(|x| width(x.label))
        .max()
        .unwrap_or(0)
        .min(inner_w / 2)
        + 2;
    let note_w = inner_w.saturating_sub(label_w).max(1);
    (width_cells, label_w, note_w)
}

pub(super) fn form(f: &mut Frame<'_>, form: &Form, area: Rect) {
    let (width_cells, label_w, note_w) = form_columns(form, area.width);
    let inner_w = usize::from(width_cells.saturating_sub(2));
    let form_error: Vec<String> = form
        .error
        .as_deref()
        .map(|e| wrap_text(&sanitize(e), inner_w.max(1), 3))
        .unwrap_or_default();
    let mut fields: Vec<_> = form
        .fields
        .iter()
        .enumerate()
        .filter(|(_, fl)| !fl.is_hidden())
        .map(|(i, fl)| {
            let notes = field_notes(fl, form.is_secret(i), i == form.focus, note_w);
            (i, fl, notes)
        })
        .collect();
    // Keep the footer and any request error visible. Drop blank lines before hiding fields.
    let room = usize::from(area.height.saturating_sub(4)).saturating_sub(form_error.len());
    let mut rows: usize = fields.iter().map(|(_, _, notes)| 1 + notes.len()).sum();
    if rows > room {
        for (_, _, notes) in &mut fields {
            notes.retain(|(text, _)| !text.is_empty());
        }
        rows = fields.iter().map(|(_, _, notes)| 1 + notes.len()).sum();
    }
    let h = u16::try_from(rows.min(room) + form_error.len() + 2).unwrap_or(u16::MAX);
    let rect = centered(area, width_cells, h);
    let mut start = 0;
    let mut used = 0;
    for (index, (i, _, notes)) in fields.iter().enumerate().rev() {
        if *i > form.focus {
            continue;
        }
        used += 1 + notes.len();
        if used > room && *i < form.focus {
            start = index + 1;
            break;
        }
    }
    let title_room = if start > 0 {
        inner_w.saturating_sub(12)
    } else {
        inner_w
    };
    let inner = popup(f, rect, &truncate(&sanitize(&form.title), title_room));
    let value_w = usize::from(inner.width).saturating_sub(label_w).max(1);
    let mut y = inner.y;
    let bottom = inner
        .bottom()
        .saturating_sub(u16::try_from(form_error.len()).unwrap_or_default());
    let mut below = fields.len().saturating_sub(start);
    for (i, fl, notes) in fields.into_iter().skip(start) {
        if y >= bottom {
            break;
        }
        below -= 1;
        let focused = i == form.focus;
        let (value, cursor) = field_value(fl, value_w, focused, form.is_secret(i));
        let label_style = if focused {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            dim()
        };
        let label = truncate(fl.label, label_w.saturating_sub(2));
        let line = Line::from(vec![
            Span::styled(format!("{label:<label_w$}"), label_style),
            Span::raw(sanitize(&value)),
        ]);
        f.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
        if let Some(col) = cursor {
            let x = inner.x + u16::try_from(label_w + col).unwrap_or(0);
            f.set_cursor_position(Position::new(x.min(inner.right().saturating_sub(1)), y));
        }
        y += 1;
        for (text, is_error) in notes {
            if y >= bottom {
                break;
            }
            let style = if is_error {
                Style::new().fg(Color::Red)
            } else {
                dim()
            };
            f.render_widget(
                Paragraph::new(Line::styled(
                    format!("{}{text}", " ".repeat(label_w)),
                    style,
                )),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }
    for text in &form_error {
        if y >= inner.y + inner.height {
            break;
        }
        f.render_widget(
            Paragraph::new(Line::styled(text.clone(), Style::new().fg(Color::Red))),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    border_markers(f, rect, start, below);
}

pub(super) fn confirm(f: &mut Frame<'_>, c: &Confirm, area: Rect) {
    // The quit question names its keys, as the emulator's does.
    let keys = if c.action == ConfirmAction::Quit {
        "[y/q quit, n/Esc stay]"
    } else {
        "[y/N]"
    };
    let w = u16::try_from(width(&c.message) + width(keys) + 4)
        .unwrap_or(u16::MAX)
        .max(24)
        .min(area.width);
    let rect = centered(area, w, 3);
    let inner = popup(f, rect, "Confirm");
    f.render_widget(
        Paragraph::new(truncate(
            &format!("{}  {keys}", sanitize(&c.message)),
            usize::from(inner.width),
        )),
        inner,
    );
}

pub(super) fn results(f: &mut Frame<'_>, app: &App, list: &ResultsList, area: Rect) {
    let rows: Vec<_> = results_of(app, &list.station).collect();
    let h = u16::try_from(rows.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height.saturating_sub(2))
        .max(3);
    let rect = centered(area, 90.min(area.width.saturating_sub(2)), h);
    let title = truncate(
        &format!("Results of {}", sanitize(&list.station)),
        usize::from(rect.width.saturating_sub(4)),
    );
    let inner = popup(f, rect, &title);
    let w = usize::from(inner.width);
    let items: Vec<ListItem<'_>> = rows
        .iter()
        .map(|r| {
            let color = if r.ok { Color::Green } else { Color::Red };
            let mark = match (app.mono, r.ok) {
                (false, _) => String::new(),
                (true, true) => format!("{} ", level_mark(Level::Success)),
                (true, false) => format!("{} ", level_mark(Level::Error)),
            };
            ListItem::new(truncate(
                &format!(
                    "{}  {mark}{}: {}",
                    r.at.format("%H:%M:%S"),
                    r.label,
                    r.summary
                ),
                w,
            ))
            .style(Style::new().fg(color))
        })
        .collect();
    let mut state = ListState::default().with_selected((!rows.is_empty()).then_some(list.selected));
    f.render_stateful_widget(
        List::new(items).highlight_style(SELECTED),
        inner,
        &mut state,
    );
}
