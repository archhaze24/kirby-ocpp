//! Drawing. `draw` is a pure function of the [`App`]; it never mutates it.

mod browser;
pub(crate) mod load;
pub(crate) mod overlays;
pub(crate) mod panes;

pub use overlays::{
    PendingRow, content_height, help_sections, pending_line, pending_list, visible_scroll,
};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::actions::Tab;
use crate::app::{App, ConfirmAction, Mode, NoticeLevel};
use crate::fleet::{FleetApp, station_marks, visible_range};
use crate::text::{sanitize, truncate, width};
use crate::theme::{Level, level_mark};

/// Width from which the three-column layout is used.
pub const WIDE: u16 = 110;
pub const MIN_SIZE: (u16, u16) = (24, 8);
/// Three stacked panes each need two borders and one content row.
pub(crate) const MIN_STACK_HEIGHT: u16 = 9;

/// Secondary text style (labels, hints, inactive items): readable, not dimmed.
pub fn dim() -> Style {
    crate::theme::secondary()
}

pub fn draw(f: &mut Frame<'_>, app: &App) {
    draw_in(f, app, f.area());
    if app.mono {
        crate::theme::apply_monochrome(f.buffer_mut());
    }
}

/// Draws the whole fleet UI: with several stations a selector row on top and the
/// selected station below; with one station exactly [`draw`].
pub fn draw_fleet(f: &mut Frame<'_>, fleet: &FleetApp) {
    draw_fleet_colored(f, fleet);
    if fleet.current().mono {
        crate::theme::apply_monochrome(f.buffer_mut());
    }
}

fn draw_fleet_colored(f: &mut Frame<'_>, fleet: &FleetApp) {
    if !fleet.is_fleet() || f.area().height < 2 {
        draw_in(f, fleet.current(), f.area());
        return;
    }
    let Some([strip, rest]) = split_selector(f) else {
        return;
    };
    let stations = fleet.apps.iter().map(|app| {
        let (glyph, tx) = station_marks(&app.snapshot);
        (app.snapshot.charge_point_id.as_str(), glyph, tx)
    });
    draw_selector(f, stations, fleet.selected, strip);
    draw_in(f, fleet.current(), rest);
    if let Some(popup) = &fleet.load {
        let ids: Vec<&str> = fleet
            .apps
            .iter()
            .map(|app| app.snapshot.charge_point_id.as_str())
            .collect();
        load::draw(f, rest, popup, &ids, fleet.selected);
    }
}

/// Splits the screen of a fleet into the selector row and the station below it. Draws the
/// "too small" notice and returns `None` when the terminal cannot hold both.
pub(crate) fn split_selector(f: &mut Frame<'_>) -> Option<[Rect; 2]> {
    // The selector row takes one line: a fleet needs one more row than a single station.
    let need = (MIN_SIZE.0, MIN_SIZE.1 + 1);
    if f.area().width < need.0 || f.area().height < need.1 {
        too_small(f, f.area(), need);
        return None;
    }
    Some(Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(f.area()))
}

/// How the selector draws a connection glyph of the fleet model: the shape tells the state
/// without the color.
fn selector_glyph(glyph: char) -> (char, Color, &'static str) {
    match glyph {
        '+' => ('●', Color::Green, "connected"),
        '~' => ('◐', Color::Yellow, "connecting"),
        _ => ('○', Color::Red, "offline"),
    }
}

/// `id<glyph>[*]` per station (id, glyph, transaction running), windowed around the selected
/// one, then the position and a legend of the markers in use. The ids are sanitized here.
pub(crate) fn draw_selector<'a>(
    f: &mut Frame<'_>,
    stations: impl ExactSizeIterator<Item = (&'a str, char, bool)>,
    selected: usize,
    area: Rect,
) {
    let stations: Vec<(&str, char, bool)> = stations.collect();
    let total = stations.len();
    let count = format!(" {}/{total}", selected + 1);
    let mut legend: Vec<String> = Vec::new();
    for g in ['+', '~', '-'] {
        let (shape, _, name) = selector_glyph(g);
        if stations.iter().any(|s| selector_glyph(s.1).0 == shape) {
            legend.push(format!("{shape} {name}"));
        }
    }
    if stations.iter().any(|s| s.2) {
        legend.push("* transaction".to_owned());
    }
    let mut legend = format!("  {}", legend.join("  "));
    let total_w = usize::from(area.width);
    // The legend gives way when it would squeeze the stations.
    if total_w < width(&legend) + width(&count) + 28 {
        legend.clear();
    }
    let avail = total_w.saturating_sub(width(&count) + width(&legend) + 4);
    let labels: Vec<(String, Color)> = stations
        .iter()
        .map(|&(id, glyph, tx)| {
            let (shape, color, _) = selector_glyph(glyph);
            let tx = if tx { "*" } else { "" };
            let id = crate::text::sanitize(id);
            (format!(" {id} {shape}{tx} "), color)
        })
        .collect();
    let widths: Vec<usize> = labels.iter().map(|(l, _)| width(l)).collect();
    let (start, end) = visible_range(&widths, selected, avail);
    let mut spans = vec![Span::styled(if start > 0 { "‹ " } else { "  " }, dim())];
    for (i, (label, color)) in labels.iter().enumerate().take(end).skip(start) {
        let style = if i == selected {
            Style::new().fg(Color::Black).bg(*color)
        } else {
            Style::new().fg(*color)
        };
        spans.push(Span::styled(truncate(label, avail.max(1)), style));
        spans.push(Span::raw(" "));
    }
    if end < total {
        spans.push(Span::styled("› ", dim()));
    }
    spans.push(Span::styled(count, dim()));
    spans.push(Span::styled(legend, dim()));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The marker for rows that are cut off above a pane.
#[must_use]
pub fn more_above(n: usize) -> String {
    format!("▲ {n} more")
}

/// The marker for rows that are cut off below a pane.
#[must_use]
pub fn more_below(n: usize) -> String {
    format!("▼ {n} more")
}

/// Puts the cut-off markers on the border of a pane: `▲ N more` top right, `▼ N more` bottom
/// right. Nothing is added for a count of zero.
pub(crate) fn with_markers(block: Block<'static>, above: usize, below: usize) -> Block<'static> {
    let mark = |n: usize, text: String| (n > 0).then(|| Line::styled(text, dim()).right_aligned());
    let mut block = block;
    if let Some(line) = mark(above, more_above(above)) {
        block = block.title_top(line);
    }
    if let Some(line) = mark(below, more_below(below)) {
        block = block.title_bottom(line);
    }
    block
}

/// The first row of a window of `rows` rows over `len` rows that keeps `selected` in view,
/// roughly in the middle.
#[must_use]
pub fn window_start(selected: usize, rows: usize, len: usize) -> usize {
    if rows == 0 || len <= rows {
        return 0;
    }
    selected.saturating_sub(rows / 2).min(len - rows)
}

/// ` n/N` for a pane title when a list of `len` rows is cut to `rows`; empty otherwise.
#[must_use]
pub fn count_of(selected: usize, rows: usize, len: usize) -> String {
    if len > rows {
        format!(" {}/{len}", selected + 1)
    } else {
        String::new()
    }
}

/// Leave the selection count and the scroll marker intact when the tab name is too long.
pub(crate) fn actions_title(tab: &str, count: &str, above: usize, w: u16) -> String {
    let marker = if above == 0 {
        0
    } else {
        width(&more_above(above)) + 1
    };
    let room = usize::from(w).saturating_sub(2 + marker + width(count));
    let title = format!("Actions: {tab}");
    if width(&title) <= room {
        format!("{title}{count}")
    } else if room >= "Actions".len() {
        format!("Actions{count}")
    } else {
        count.trim().to_owned()
    }
}

/// Wraps styled lines to `w` cells, keeping the styles: a row breaks after its last space, or
/// at the cell edge when a word is wider than the row. A pane that scrolls needs the number
/// of rows its text takes, which a word-wrapping widget does not tell.
#[must_use]
pub fn wrap_lines(lines: Vec<Line<'static>>, w: usize) -> Vec<Line<'static>> {
    use unicode_segmentation::UnicodeSegmentation;
    let w = w.max(1);
    let mut out = Vec::new();
    for line in lines {
        // One cell per grapheme: its text, style and width.
        let cells: Vec<(&str, Style, usize)> = line
            .spans
            .iter()
            .flat_map(|span| {
                span.content
                    .graphemes(true)
                    .map(move |g| (g, span.style, width(g)))
            })
            .collect();
        let mut start = 0;
        loop {
            let end = wrap_end(&cells, start, w);
            out.push(Line::from(cell_spans(&cells[start..end])).style(line.style));
            if end >= cells.len() {
                break;
            }
            // The space a row broke at does not start the next one.
            start = if cells[end].0 == " " { end + 1 } else { end };
            if start >= cells.len() {
                break;
            }
        }
    }
    out
}

/// Where the row that starts at cell `start` ends (exclusive): after the last space that
/// fits in `w` cells, or at the edge when the row has no space to break at.
fn wrap_end(cells: &[(&str, Style, usize)], start: usize, w: usize) -> usize {
    let mut used = 0;
    let mut end = start;
    while end < cells.len() && (used + cells[end].2 <= w || end == start) {
        used += cells[end].2;
        end += 1;
    }
    if end >= cells.len() {
        return cells.len();
    }
    // A space as the next cell is a break as good as the edge.
    if cells[end].0 == " " {
        return end;
    }
    match cells[start..end].iter().rposition(|c| c.0 == " ") {
        Some(i) if i > 0 => start + i + 1,
        _ => end,
    }
}

/// The cells of one row as spans, one per run of the same style.
fn cell_spans(cells: &[(&str, Style, usize)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (g, style, _) in cells {
        match spans.last_mut() {
            Some(last) if last.style == *style => last.content.to_mut().push_str(g),
            _ => spans.push(Span::styled((*g).to_owned(), *style)),
        }
    }
    spans
}

/// Draws `lines` (already wrapped) in a pane from row `scroll`, with the cut-off markers on
/// the border. `max_scroll` is set to the largest useful `scroll`.
pub(crate) fn scrolled_text(
    f: &mut Frame<'_>,
    area: Rect,
    block: Block<'static>,
    lines: Vec<Line<'static>>,
    scroll: usize,
    max_scroll: &std::cell::Cell<usize>,
) {
    let rows = usize::from(area.height.saturating_sub(2));
    let max = lines.len().saturating_sub(rows);
    max_scroll.set(max);
    let start = scroll.min(max);
    let shown: Vec<Line<'static>> = lines.into_iter().skip(start).take(rows).collect();
    let below = max - start;
    f.render_widget(
        Paragraph::new(shown).block(with_markers(block, start, below)),
        area,
    );
}

/// Popup width: `want` cells, or the whole width when the terminal is barely wider, so the
/// popup never leaves a one-cell strip of the pane borders behind it.
pub fn popup_width(area_width: u16, want: u16) -> u16 {
    if area_width < want.saturating_add(4) {
        area_width
    } else {
        want
    }
}

/// The notice drawn instead of the UI in a terminal below the minimum size. The needed size
/// comes first, so it survives a very narrow terminal.
pub fn too_small(f: &mut Frame<'_>, area: Rect, need: (u16, u16)) {
    let msg = format!(
        "need {}x{}, have {}x{}",
        need.0, need.1, area.width, area.height
    );
    f.render_widget(
        Paragraph::new(truncate(&msg, usize::from(area.width))),
        area,
    );
}

fn draw_in(f: &mut Frame<'_>, app: &App, area: Rect) {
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
    overlays::draw(f, app, area);
}

/// Rows of the left-hand list at a narrow width: its rows and header, borders included, but
/// never more than `cap`; the actions and details panes get the rest.
pub(crate) fn list_height(rows: usize, area_height: u16, cap: u16) -> u16 {
    let want = u16::try_from(rows + 3).unwrap_or(u16::MAX);
    // A short body keeps the header and about two rows.
    let cap = if area_height < 24 { cap.min(5) } else { cap };
    want.min(cap).min(area_height / 3).max(3)
}

/// Data rows and whether a column header fits above the selected connector or EVSE.
pub(crate) fn table_space(height: u16) -> (usize, bool) {
    let rows = usize::from(height.saturating_sub(2));
    let header = rows > 1;
    (rows - usize::from(header), header)
}

/// The panes of the wide layout as `[list, details, actions, log]`: the list (`rows` rows),
/// the details and the actions (`actions` of them) stacked on the left half, the log on the
/// right half. Log rows get the width; a short list or action list leaves its height to the
/// details.
pub(crate) fn wide_areas(area: Rect, rows: usize, actions: usize) -> [Rect; 4] {
    let [left, log] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Min(10)]).areas(area);
    let list_h = list_height(rows, area.height, area.height / 3);
    let rest = left.height.saturating_sub(list_h);
    let actions_h = u16::try_from(actions + 2)
        .unwrap_or(u16::MAX)
        .min(rest / 2)
        .max(3);
    let [list, details, actions] = Layout::vertical([
        Constraint::Length(list_h),
        Constraint::Min(3),
        Constraint::Length(actions_h),
    ])
    .areas(left);
    [list, details, actions, log]
}

/// Rows of the actions and details band below the list at a narrow width: a little more than
/// half of what the list leaves.
pub(crate) fn band_height(area_height: u16, list: u16) -> u16 {
    (area_height.saturating_sub(list) * 11 / 20).clamp(3, 16)
}

fn draw_body(f: &mut Frame<'_>, app: &App, area: Rect) {
    if app.zoom || area.height < MIN_STACK_HEIGHT {
        match app.focus {
            crate::app::Focus::Connectors => panes::connectors(f, app, area),
            crate::app::Focus::Details => panes::details(f, app, area),
            crate::app::Focus::Actions => panes::actions(f, app, area),
            crate::app::Focus::Log => panes::log(f, app, area),
        }
        return;
    }
    if area.width >= WIDE {
        let [conn, details, actions, log] =
            wide_areas(area, app.snapshot.connectors.len(), app.tab_actions().len());
        panes::connectors(f, app, conn);
        panes::details(f, app, details);
        panes::actions(f, app, actions);
        panes::log(f, app, log);
    } else {
        let rows = u16::try_from(app.snapshot.connectors.len()).unwrap_or(u16::MAX);
        let conn_h = list_height(usize::from(rows), area.height, 7);
        let mid_h = band_height(area.height, conn_h);
        let [conn, mid, log] = Layout::vertical([
            Constraint::Length(conn_h),
            Constraint::Length(mid_h),
            Constraint::Min(3),
        ])
        .areas(area);
        panes::connectors(f, app, conn);
        if mid.width >= 60 {
            let [details, actions] =
                Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .areas(mid);
            panes::details(f, app, details);
            panes::actions(f, app, actions);
        } else if app.focus == crate::app::Focus::Details {
            // No room for both: the pane that has the keys takes the place.
            panes::details(f, app, mid);
        } else {
            panes::actions(f, app, mid);
        }
        panes::log(f, app, log);
    }
}

pub(crate) fn chip(text: &str, color: Color) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(Color::Black).bg(color))
}

/// Keep the connection and registration readable, even when only the two states fit.
pub(crate) fn station_status(
    id: &str,
    mut chips: Vec<Span<'static>>,
    w: usize,
) -> Vec<Span<'static>> {
    let chip_width = |chips: &[Span<'_>]| {
        chips.iter().map(Span::width).sum::<usize>() + chips.len().saturating_sub(1)
    };
    // Allow room for at least the first and last characters and an ellipsis.
    if chip_width(&chips) + 5 > w {
        for chip in &mut chips {
            chip.content = chip.content.trim().to_owned().into();
        }
    }
    let id_room = w.saturating_sub(chip_width(&chips) + 2);
    let mut spans = Vec::new();
    if id_room >= 3 {
        let id = crate::text::truncate_middle(&sanitize(id), id_room);
        spans.push(Span::styled(
            format!(" {id} "),
            Style::new().add_modifier(Modifier::BOLD),
        ));
    }
    for (i, chip) in chips.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(chip);
    }
    spans
}

fn draw_header(f: &mut Frame<'_>, app: &App, area: Rect) {
    use kirby_ocpp_core::ws::ConnectionState as C;
    let s = &app.snapshot;
    let (conn_text, conn_color) = match s.connection {
        C::Connected => ("connected".to_owned(), Color::Green),
        C::Connecting => ("connecting".to_owned(), Color::Yellow),
        C::Backoff { attempt } => (format!("retry #{attempt}"), Color::Yellow),
        C::Disconnected => ("disconnected".to_owned(), Color::Red),
    };
    let (reg_text, reg_color) = match s.registration {
        Some(r) if s.booted() => (r.to_string(), Color::Green),
        Some(r) => (r.to_string(), Color::Yellow),
        None => ("not booted".to_owned(), crate::theme::SECONDARY),
    };
    let w = usize::from(area.width);
    let conn_chip = chip(&conn_text, conn_color);
    let reg_chip = chip(&reg_text, reg_color);
    let mut spans = station_status(&s.charge_point_id, vec![conn_chip, reg_chip], w);
    // The protocol chip goes after the registration when the line has room for it.
    let protocol = chip("OCPP 1.6", Color::Blue);
    let used: usize = spans.iter().map(Span::width).sum();
    if w >= used + protocol.width() + 1 + 10 {
        spans.push(Span::raw(" "));
        spans.push(protocol);
    }
    let used: usize = spans.iter().map(Span::width).sum();
    if w > used + 4 {
        spans.push(Span::styled(
            format!(
                "  {}",
                truncate(&crate::text::sanitize(&app.url), w - used - 2)
            ),
            dim(),
        ));
    }
    let conn_line = match s.connector(app.connector) {
        Some(c) => {
            let tx = c
                .tx_id()
                .map_or_else(|| "no tx".to_owned(), |t| format!("tx {t}"));
            let prefix = format!(" connector {} | {}", c.id, c.status);
            if width(&prefix) >= w {
                format!(" #{} | {} | {tx}", c.id, c.status)
            } else {
                format!("{prefix} | {tx} | {} Wh", c.meter_wh)
            }
        }
        None => " no connector".to_owned(),
    };
    let lines = vec![
        Line::from(spans),
        Line::styled(truncate(&conn_line, w), dim()),
        tab_line(app, w),
    ];
    f.render_widget(Paragraph::new(lines), area);
}

/// At the narrowest widths, show the current tab and the range of tab keys.
pub(crate) fn compact_tabs(
    w: usize,
    count: usize,
    index: usize,
    title: &str,
    active: Style,
) -> Option<Line<'static>> {
    // Each number takes four cells with padding and a separator.
    (w < count * 4 + width(title)).then(|| {
        Line::from(vec![
            Span::styled(format!(" {} {title} ", index + 1), active),
            Span::raw(format!(" 1-{count} tabs")),
        ])
    })
}

fn tab_line(app: &App, w: usize) -> Line<'static> {
    // Whole names when they fit, else short ones (the active tab keeps its whole name), else
    // only the numbers.
    let full: usize = Tab::ALL.iter().map(|t| width(t.title()) + 5).sum();
    let short: usize = Tab::ALL
        .iter()
        .map(|t| width(if *t == app.tab { t.title() } else { t.short() }) + 5)
        .sum();
    let active = Style::new()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    if let Some(line) = compact_tabs(w, Tab::ALL.len(), app.tab.index(), app.tab.title(), active) {
        return line;
    }
    let spans: Vec<Span<'static>> = Tab::ALL
        .iter()
        .flat_map(|t| {
            let on = *t == app.tab;
            let label = if full <= w || on {
                format!(" {} {} ", t.index() + 1, t.title())
            } else if short <= w {
                format!(" {} {} ", t.index() + 1, t.short())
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

fn draw_footer(f: &mut Frame<'_>, app: &App, area: Rect) {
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
        if matches!(app.mode, Mode::Normal)
            && let Some(rows) = long_notice(&text, Style::new().fg(color), w)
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
                    " waiting... {} {elapsed}{more}  (W: list, cancel)",
                    sanitize(&label.label)
                ),
                w,
            ),
            Style::new().fg(Color::Yellow),
        )
    } else if let (Mode::Normal, Some(a)) = (&app.mode, app.selected_action()) {
        match app.reason_for(a.id) {
            Some(why) => Line::styled(
                truncate(&format!(" {}: disabled, {why}", a.label), w),
                Style::new().fg(Color::Yellow),
            ),
            None => Line::styled(truncate(&format!(" {}", a.desc), w), dim()),
        }
    } else {
        Line::raw("")
    };
    let line = if matches!(app.mode, Mode::Normal) {
        hint_line_pinned(&hints(app), PINNED_HINTS, w)
    } else {
        hint_line(&hints(app), w)
    };
    f.render_widget(Paragraph::new(vec![first, line]), area);
}

/// Always on the footer in normal mode; the last hints to go in a narrow terminal.
const PINNED_HINTS: &[(&str, &str)] = &[("?", "help"), (":", "palette")];

/// `(key, label)` pairs, most important first.
fn hints(app: &App) -> Vec<(&'static str, &'static str)> {
    use crate::app::Focus;
    match &app.mode {
        Mode::Normal => {
            let mut v = Vec::new();
            if !app.pending.is_empty() {
                v.push(("W", "pending"));
            }
            if app.focus == Focus::Log {
                v.push(("Enter", "detail"));
                // The log letters are accelerators of the Logs tab only.
                if app.tab == Tab::Logs {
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
                // Enter on the connector list does nothing, so it is not hinted there.
                v.push(("Enter", "run"));
            }
            if app.zoom {
                v.insert(0, ("z/Esc", "back"));
            }
            v.extend([("↑↓", "move"), ("←→", "pane"), ("1-7", "tab")]);
            if app.in_fleet {
                // `[ ]` goes last: at 80 columns the line has room for one hint less.
                v.extend([("< >", "station"), ("q", "quit"), ("[ ]", "connector")]);
            } else {
                v.extend([("[ ]", "connector"), ("q", "quit")]);
            }
            if !app.zoom {
                v.push(("z", "zoom"));
            }
            v
        }
        Mode::Pending(_) => vec![("x", "cancel"), ("↑↓", "select"), ("Esc", "close")],
        Mode::Palette(_) => vec![("Enter", "run"), ("Esc", "close"), ("↑↓", "select")],
        Mode::Form(_) => vec![
            ("Enter", "submit"),
            ("Esc", "cancel"),
            ("Tab", "next field"),
            ("←→", "choose/move"),
        ],
        Mode::Choice(_) => vec![("Enter", "select"), ("Esc", "cancel"), ("↑↓", "move")],
        Mode::Help(_) => vec![("←→", "section"), ("↑↓", "scroll"), ("Esc", "close")],
        Mode::Detail(_) => vec![("Esc", "close"), ("↑↓", "scroll"), ("c", "copy")],
        Mode::Confirm(c) if c.action == ConfirmAction::Quit => {
            vec![("y/q", "quit"), ("n/Esc", "stay")]
        }
        Mode::Confirm(_) => vec![("y", "yes"), ("n", "no")],
        Mode::Browser(b) if b.filtering => {
            vec![("Enter", "keep"), ("Esc", "clear"), ("↑↓", "move")]
        }
        Mode::Browser(b) => {
            let mut v = match b.page {
                crate::browser::Page::Config => vec![("Enter", "edit")],
                crate::browser::Page::LocalList => {
                    vec![
                        ("a", "add"),
                        ("Enter", "edit"),
                        ("d", "remove"),
                        ("c", "clear"),
                    ]
                }
                crate::browser::Page::Certificates => Vec::new(),
                crate::browser::Page::Profiles => vec![
                    ("i", "install"),
                    ("e", "edit"),
                    ("Enter", "show"),
                    ("d", "delete"),
                    ("c", "clear"),
                ],
            };
            v.extend([
                ("/", "filter"),
                ("Tab", "page"),
                ("↑↓", "move"),
                ("Esc", "close"),
            ]);
            v
        }
    }
}

/// The footer of a notice too long for one row: both footer rows, wrapped between words (the
/// key hints come back when the notice expires). `None` when the notice fits in one row.
pub(crate) fn long_notice(text: &str, style: Style, w: usize) -> Option<Vec<Line<'static>>> {
    if width(text) <= w {
        return None;
    }
    let rows = crate::text::wrap_text(text, w.saturating_sub(1), 2);
    Some(
        rows.into_iter()
            .map(|row| Line::styled(format!(" {row}"), style))
            .collect(),
    )
}

/// As many hints as fit in `w` cells; later ones (lower priority) are dropped, never clipped.
pub fn hint_line(hints: &[(&str, &str)], w: usize) -> Line<'static> {
    hint_line_pinned(hints, &[], w)
}

fn hint_cost(k: &str, label: &str) -> usize {
    width(k) + 1 + width(label) + 2
}

/// Like [`hint_line`], with `pinned` hints (most important first) that go last on the line and
/// are the last to be dropped: they are reserved room before the regular hints are placed.
pub fn hint_line_pinned(
    hints: &[(&str, &str)],
    pinned: &[(&str, &str)],
    w: usize,
) -> Line<'static> {
    let mut used = 1;
    let mut keep = 0;
    for (k, label) in pinned {
        let need = hint_cost(k, label);
        if used + need > w + 1 {
            break;
        }
        used += need;
        keep += 1;
    }
    let mut room = w + 1 - used.min(w + 1);
    let mut spans = vec![Span::raw(" ")];
    for (k, label) in hints {
        let need = hint_cost(k, label);
        if need > room {
            break;
        }
        room -= need;
        push_hint(&mut spans, k, label);
    }
    for (k, label) in pinned.iter().take(keep) {
        push_hint(&mut spans, k, label);
    }
    Line::from(spans)
}

fn push_hint(spans: &mut Vec<Span<'static>>, k: &str, label: &str) {
    spans.push(Span::styled(
        k.to_owned(),
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(format!(" {label}  "), dim()));
}

#[cfg(test)]
mod tests;
