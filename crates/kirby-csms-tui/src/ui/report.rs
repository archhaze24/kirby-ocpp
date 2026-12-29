//! Report list. Only the visible rows need display formatting.

use std::fmt::Write as _;

use kirby_ocpp_tui::text::{sanitize, truncate, truncate_middle, width};
use kirby_ocpp_tui::ui::dim;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Paragraph;

use crate::report::{ReportView, name, value};

use super::{overlays::border_markers, popup};

fn status(view: &ReportView, w: usize) -> (String, Option<String>) {
    let report = &view.report;
    let row = (view.selected + 1).min(view.len());
    let position = format!("{row}/{}", view.len());
    let mut count = format!("Row {position}");
    if !view.filter.is_empty() {
        let _ = write!(count, " of {}", report.rows.len());
    }
    let mut line = count.clone();
    if report.tbc {
        line.push_str("  More parts pending");
    } else if !report.incomplete && !report.truncated {
        line.push_str("  All parts received");
    }
    if report.incomplete {
        line.push_str("  Missing parts");
    }
    if report.truncated {
        line.push_str("  Truncated");
    }
    if line.len() <= w {
        return (line, None);
    }

    // Keep every warning and at least one data row even at 24x8.
    let flags = match (report.incomplete, report.truncated) {
        (true, true) => "Missing, Truncated",
        (true, false) => "Missing parts",
        (false, true) => "Truncated",
        (false, false) if report.tbc => "Pending",
        (false, false) => "Complete",
    };
    if report.tbc && (report.incomplete || report.truncated) {
        count = format!("{position}  Pending");
    }
    if count.len() + 2 + flags.len() <= w {
        (format!("{count}  {flags}"), None)
    } else {
        (count, Some(flags.into()))
    }
}

/// Keep names and values visible at every width. Enter shows the full attribute.
fn columns(w: usize, cells: [&str; 5]) -> String {
    let available = w.saturating_sub(2);
    let (location, attribute) = if w >= 62 { (8, 11) } else { (0, 0) };
    let rest = available.saturating_sub(location + attribute);
    let third = rest / 3;
    let sizes = [location, third, third, attribute, rest - third * 2];
    let mut out = String::new();
    for (text, size) in cells.into_iter().zip(sizes) {
        if size > 0 {
            let cell = truncate(text, size - 1);
            out.push_str(&cell);
            out.push_str(&" ".repeat(size.saturating_sub(width(&cell))));
        }
    }
    out
}

pub(super) fn draw(f: &mut Frame<'_>, view: &ReportView, area: Rect) {
    let rect = Rect {
        height: area.height.saturating_sub(2),
        ..area
    };
    let mut title = format!("Report #{}", view.report.request_id);
    let room = usize::from(rect.width.saturating_sub(15));
    let show_above = room >= title.len();
    let station_width = room.saturating_sub(title.len() + 2);
    if station_width >= 4 {
        let station = truncate_middle(&sanitize(&view.station), station_width);
        let _ = write!(title, "  {station}");
    }
    let inner = popup(f, rect, &title);
    let w = usize::from(inner.width);
    let line = |n: u16| Rect::new(inner.x, inner.y + n, inner.width, 1);
    let style = if view.report.incomplete || view.report.truncated {
        Style::new().fg(Color::Yellow)
    } else {
        Style::new()
    };
    let (progress, flags) = status(view, w);
    f.render_widget(Paragraph::new(progress).style(style), line(0));
    let filter_y = if let Some(flags) = flags {
        f.render_widget(Paragraph::new(flags).style(style), line(1));
        2
    } else {
        1
    };
    let field = line(filter_y);
    let prefix = "Filter  ";
    let (shown, cursor) = view.filter.window(w.saturating_sub(prefix.len() + 1));
    let (filter, style) = if view.editing {
        let x = field
            .x
            .saturating_add(u16::try_from(prefix.len() + cursor).unwrap_or_default());
        f.set_cursor_position((x.min(field.right().saturating_sub(1)), field.y));
        (shown, Style::new().fg(Color::Cyan))
    } else if view.filter.is_empty() {
        let hint = "Press / and type a name, value or attribute";
        let text = if w >= hint.len() + prefix.len() {
            hint
        } else {
            "Press /"
        };
        (text.to_owned(), dim())
    } else {
        (shown, Style::new())
    };
    f.render_widget(
        Paragraph::new(format!("{prefix}{}", sanitize(&filter))).style(style),
        field,
    );
    let mut first = filter_y + 1;
    if inner.height > first + 1 {
        let headings = columns(w, ["EVSE/C", "Component", "Variable", "Attribute", "Value"]);
        f.render_widget(
            Paragraph::new(format!("  {headings}")).style(dim()),
            line(first),
        );
        first += 1;
    }
    let height = inner.height.saturating_sub(first);
    let count = usize::from(height);
    let start = view
        .selected
        .saturating_sub(count / 2)
        .min(view.len().saturating_sub(count));
    if view.len() == 0 {
        let empty = if view.report.rows.is_empty() {
            "No visible attributes"
        } else {
            "No matching attributes"
        };
        f.render_widget(Paragraph::new(empty).style(dim()), line(first));
    }
    for offset in 0..height {
        let i = start + usize::from(offset);
        let Some(row) = view.row(i) else { break };
        let mut location = row.evse.map_or_else(|| "-".into(), |id| id.to_string());
        if let Some(connector) = row.connector {
            let _ = write!(location, "/{connector}");
        }
        let cells = columns(
            w,
            [
                &location,
                &name(&row.component, row.component_instance.as_deref()),
                &name(&row.variable, row.variable_instance.as_deref()),
                &sanitize(&row.attribute),
                &value(row),
            ],
        );
        let (mark, style) = if i == view.selected {
            ("> ", Style::new().add_modifier(Modifier::REVERSED))
        } else {
            ("  ", Style::new())
        };
        f.render_widget(
            Paragraph::new(format!("{mark}{cells}")).style(style),
            line(first + offset),
        );
    }
    let above = if show_above { start } else { 0 };
    border_markers(f, rect, above, view.len().saturating_sub(start + count));
}
