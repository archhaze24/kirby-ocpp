//! The fleet load popup (`Alt-l`): totals, one row per station and one per action, from
//! [`kirby_ocpp_core::stats`]. It is shared by the OCPP 1.6 and 2.x fleet UIs.
//!
//! The event loop refreshes the popup from the station handles on every tick while it is open
//! ([`LoadPopup::set`]); drawing only reads what was stored.

use std::cell::Cell;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use kirby_ocpp_core::stats::{CallMetrics, FleetLoad, LoadSnapshot};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Padding};

use super::overlays::{SELECTED, centered};
use super::{dim, popup_width, scrolled_text};
use crate::text::{sanitize, truncate, width, wrap_text};

/// Width of the popup on a wide terminal.
const WIDTH: u16 = 100;
/// Cells between two columns.
const GAP: usize = 2;
/// The first column (station or action) is cut to this width before a column is dropped.
const MIN_FIRST: usize = 8;
/// Placeholder for a value that does not exist yet.
const NONE: &str = "—";

const STATION_COLUMNS: [&str; 10] = [
    "Station", "Booted", "CALLs", "p50 ms", "p95 ms", "max ms", "Err", "T/O", "Disc", "Reconn",
];
const ACTION_COLUMNS: [&str; 7] = [
    "Action", "CALLs", "p50 ms", "p95 ms", "max ms", "Err", "T/O",
];
/// Columns that give way on a narrow popup, first to go first.
const DROP_ORDER: [&str; 5] = ["Reconn", "Disc", "T/O", "Err", "p95 ms"];

/// What a key did to the open popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadKey {
    Stay,
    Close,
    /// Close, and let the station handle the key too (Ctrl-C asks to quit).
    Forward,
}

/// The open popup: scroll position and the measurements it shows.
#[derive(Debug, Default)]
pub struct LoadPopup {
    scroll: usize,
    /// Filled by the last draw: rows the body shows and the largest useful scroll. The key
    /// handler cannot know the terminal size, so it clamps with what was drawn.
    view: Cell<(usize, usize)>,
    stations: Vec<LoadSnapshot>,
    fleet: Option<FleetLoad>,
}

impl LoadPopup {
    /// Whether measurements were stored yet.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.fleet.is_some()
    }

    /// Stores fresh snapshots (one per station, in fleet order) and merges them.
    pub fn set(&mut self, stations: Vec<LoadSnapshot>) {
        self.fleet = Some(FleetLoad::from_snapshots(&stations));
        self.stations = stations;
    }

    /// Stores snapshots together with a merged result built by the caller.
    #[cfg(test)]
    pub(crate) fn set_parts(&mut self, stations: Vec<LoadSnapshot>, fleet: FleetLoad) {
        self.stations = stations;
        self.fleet = Some(fleet);
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> LoadKey {
        if key.kind == KeyEventKind::Release {
            return LoadKey::Stay;
        }
        let (rows, max) = self.view.get();
        self.scroll = self.scroll.min(max);
        let page = rows.saturating_sub(1).max(1);
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return if key.code == KeyCode::Char('c') {
                LoadKey::Forward
            } else {
                LoadKey::Stay
            };
        }
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return LoadKey::Close,
            KeyCode::Char('l') if alt => return LoadKey::Close,
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll = (self.scroll + 1).min(max),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(page).min(max),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = max,
            _ => {}
        }
        LoadKey::Stay
    }
}

/// Opens the popup, or keeps it as it is when it is open already.
pub(crate) fn open(slot: &mut Option<LoadPopup>) {
    slot.get_or_insert_with(LoadPopup::default);
}

/// Gives `key` to the popup when one is open. `true` when the popup used the key.
pub(crate) fn intercept(slot: &mut Option<LoadPopup>, key: KeyEvent) -> bool {
    let Some(popup) = slot.as_mut() else {
        return false;
    };
    match popup.handle_key(key) {
        LoadKey::Stay => true,
        LoadKey::Close => {
            *slot = None;
            true
        }
        LoadKey::Forward => {
            *slot = None;
            false
        }
    }
}

/// Draws the popup over `area`. `ids` are the station ids in fleet order, `selected` the
/// station selected in the fleet.
pub(crate) fn draw(
    f: &mut Frame<'_>,
    area: Rect,
    popup: &LoadPopup,
    ids: &[&str],
    selected: usize,
) {
    if area.width < 8 || area.height < 5 {
        return;
    }
    let rect_w = popup_width(area.width, WIDTH);
    // The border and one cell of padding on each side.
    let text_w = usize::from(rect_w.saturating_sub(4));
    let lines = body(popup, ids, selected, text_w);
    let room = if area.height > 12 {
        area.height - 2
    } else {
        area.height
    };
    let h = u16::try_from(lines.len() + 2).unwrap_or(u16::MAX).min(room);
    let rect = centered(area, rect_w, h);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_style(Style::new().fg(Color::Cyan))
        .title(" Fleet load ")
        .padding(Padding::horizontal(1));
    let max = Cell::new(0);
    scrolled_text(f, rect, block, lines, popup.scroll, &max);
    popup
        .view
        .set((usize::from(rect.height.saturating_sub(2)), max.get()));
}

/// The text of the popup for a body `w` cells wide.
fn body(popup: &LoadPopup, ids: &[&str], selected: usize, w: usize) -> Vec<Line<'static>> {
    let Some(fleet) = &popup.fleet else {
        return vec![Line::styled("collecting...", dim())];
    };
    let mut out: Vec<Line<'static>> = Vec::new();
    // One phrase per line, so a narrow popup wraps between phrases rather than inside one.
    let texts = [
        Some(summary_line(fleet)),
        rtt_line(fleet),
        Some(error_line(fleet)),
    ];
    for text in texts.into_iter().flatten() {
        out.extend(wrap_text(&text, w, usize::MAX).into_iter().map(Line::raw));
    }

    let station_rows: Vec<Vec<String>> = ids
        .iter()
        .zip(&popup.stations)
        .map(|(id, load)| station_row(id, load))
        .collect();
    let mut actions: Vec<(&String, &CallMetrics)> = fleet.calls.by_action.iter().collect();
    // Stable: equal counts stay in name order.
    actions.sort_by_key(|a| std::cmp::Reverse(a.1.counts.sent));
    let action_rows: Vec<Vec<String>> = actions
        .into_iter()
        .map(|(name, metrics)| action_row(name, metrics))
        .collect();

    let layout = fit(
        &[
            (&STATION_COLUMNS[..], &station_rows),
            (&ACTION_COLUMNS[..], &action_rows),
        ],
        w,
    );
    out.push(Line::raw(""));
    table(
        &mut out,
        &STATION_COLUMNS,
        &station_rows,
        layout,
        w,
        Some(selected),
    );
    out.push(Line::raw(""));
    table(&mut out, &ACTION_COLUMNS, &action_rows, layout, w, None);
    if action_rows.is_empty() {
        out.push(Line::styled("no CALLs sent yet", dim()));
    }
    out
}

fn summary_line(load: &FleetLoad) -> String {
    use std::fmt::Write as _;

    let mut line = format!("{}/{} booted", load.accepted, load.stations);
    if let Some(ms) = load.ramp_up_ms.accepted_max {
        let seconds = Duration::from_millis(ms).as_secs_f64();
        let _ = write!(line, " in {seconds:.1} s");
    }
    let sent = load.calls.overall.counts.sent;
    let _ = write!(line, " · {sent} CALL{}", if sent == 1 { "" } else { "s" });
    line
}

/// The round trip of the whole fleet, when there is at least one answer.
fn rtt_line(load: &FleetLoad) -> Option<String> {
    let rtt = &load.calls.overall.rtt_ms;
    let (p50, p95, max) = (rtt.p50?, rtt.p95?, rtt.max?);
    Some(format!(
        "round trip p50 {p50:.1} ms  p95 {p95:.1} ms  max {max:.1} ms"
    ))
}

fn error_line(load: &FleetLoad) -> String {
    let counts = &load.calls.overall.counts;
    format!(
        "CALLERRORs {} · timeouts {} · closed {} · disconnects {} · reconnects {}",
        counts.errors, counts.timeouts, counts.closed, load.disconnects, load.reconnects
    )
}

fn ms(value: Option<f64>) -> String {
    value.map_or_else(|| NONE.to_owned(), |v| format!("{v:.1}"))
}

fn metric_cells(metrics: &CallMetrics) -> [String; 3] {
    let rtt = &metrics.rtt_ms;
    [ms(rtt.p50), ms(rtt.p95), ms(rtt.max)]
}

fn station_row(id: &str, load: &LoadSnapshot) -> Vec<String> {
    let overall = &load.calls.overall;
    let [p50, p95, max] = metric_cells(overall);
    let booted = load.accepted_ms.map_or_else(
        || NONE.to_owned(),
        |ms| format!("{:.1} s", Duration::from_millis(ms).as_secs_f64()),
    );
    vec![
        sanitize(id),
        booted,
        overall.counts.sent.to_string(),
        p50,
        p95,
        max,
        overall.counts.errors.to_string(),
        overall.counts.timeouts.to_string(),
        load.disconnects.to_string(),
        load.reconnects.to_string(),
    ]
}

fn action_row(name: &str, metrics: &CallMetrics) -> Vec<String> {
    let [p50, p95, max] = metric_cells(metrics);
    vec![
        sanitize(name),
        metrics.counts.sent.to_string(),
        p50,
        p95,
        max,
        metrics.counts.errors.to_string(),
        metrics.counts.timeouts.to_string(),
    ]
}

/// The columns of `headers` left after dropping the first `level` of [`DROP_ORDER`].
fn kept(headers: &[&str], level: usize) -> Vec<usize> {
    let dropped = &DROP_ORDER[..level];
    (0..headers.len())
        .filter(|&i| headers.get(i).is_none_or(|h| !dropped.contains(h)))
        .collect()
}

/// Natural cell widths of the kept columns: the widest of the header and the cells.
fn natural_widths(headers: &[&str], rows: &[Vec<String>], keep: &[usize]) -> Vec<usize> {
    keep.iter()
        .map(|&i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .map(|c| width(c))
                .chain(headers.get(i).map(|h| width(h)))
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// How many columns of [`DROP_ORDER`] to drop, and how wide the gap between columns is, so
/// that every table fits `w` cells with its first column cut to [`MIN_FIRST`] at worst. The
/// gap shrinks to one cell only after every droppable column is gone.
fn fit(tables: &[(&[&str], &Vec<Vec<String>>)], w: usize) -> (usize, usize) {
    let last = DROP_ORDER.len();
    (0..=last)
        .map(|level| (level, GAP))
        .chain(std::iter::once((last, 1)))
        .find(|&(level, gap)| {
            tables.iter().all(|(headers, rows)| {
                let widths = natural_widths(headers, rows, &kept(headers, level));
                let first = widths.first().map_or(0, |&f| f.min(MIN_FIRST));
                let rest: usize = widths.iter().skip(1).sum();
                first + rest + gap * widths.len().saturating_sub(1) <= w
            })
        })
        .unwrap_or((last, 1))
}

/// Appends a table (header and rows) with the columns and gap `layout` from [`fit`]. The first
/// column is left-aligned and cut to what the other columns leave, the rest are
/// right-aligned. The row at `selected` is reversed over the whole table width.
fn table(
    out: &mut Vec<Line<'static>>,
    headers: &[&str],
    rows: &[Vec<String>],
    layout: (usize, usize),
    w: usize,
    selected: Option<usize>,
) {
    let (level, gap) = layout;
    let keep = kept(headers, level);
    let mut widths = natural_widths(headers, rows, &keep);
    let others: usize = widths.iter().skip(1).sum::<usize>() + gap * widths.len().saturating_sub(1);
    if let Some(first) = widths.first_mut() {
        *first = (*first).min(w.saturating_sub(others)).max(1);
    }
    let render = |cells: Vec<&str>| -> String {
        let mut line = String::new();
        for (n, (cell, &cw)) in cells.iter().zip(&widths).enumerate() {
            if n > 0 {
                line.push_str(&" ".repeat(gap));
            }
            let cell = truncate(cell, cw);
            let pad = " ".repeat(cw.saturating_sub(width(&cell)));
            if n == 0 {
                line.push_str(&cell);
                line.push_str(&pad);
            } else {
                line.push_str(&pad);
                line.push_str(&cell);
            }
        }
        truncate(&line, w.max(1))
    };
    let header: Vec<&str> = keep
        .iter()
        .filter_map(|&i| headers.get(i).copied())
        .collect();
    out.push(Line::styled(
        render(header),
        Style::new().add_modifier(Modifier::BOLD),
    ));
    for (n, row) in rows.iter().enumerate() {
        let cells: Vec<&str> = keep
            .iter()
            .filter_map(|&i| row.get(i).map(String::as_str))
            .collect();
        let text = render(cells);
        out.push(if selected == Some(n) {
            Line::styled(text, SELECTED)
        } else {
            Line::raw(text)
        });
    }
}

/// Three stations with different measurements and a merged result with two actions, for the
/// tests of the popup in every fleet UI.
#[cfg(test)]
pub(crate) fn sample(popup: &mut LoadPopup) {
    use kirby_ocpp_core::stats::RttSummary;

    let rtt = |p50, p95, max| RttSummary {
        p50: Some(p50),
        p95: Some(p95),
        max: Some(max),
    };
    let mut stations = vec![LoadSnapshot::default(); 3];
    for (n, station) in stations.iter_mut().enumerate() {
        let n_u64 = u64::try_from(n).unwrap();
        station.accepted_ms = (n < 2).then_some(800 + 150 * n_u64);
        station.calls.overall.counts.sent = 10 * (n_u64 + 1);
        station.calls.overall.counts.errors = n_u64;
        station.calls.overall.counts.timeouts = 2 * n_u64;
        station.disconnects = n_u64;
        station.reconnects = n_u64;
        if n < 2 {
            station.calls.overall.rtt_ms = rtt(if n == 0 { 1.5 } else { 2.0 }, 4.0, 9.5);
        }
    }
    let mut fleet = FleetLoad::from_snapshots(&stations);
    fleet.calls.overall.rtt_ms = rtt(2.0, 6.5, 12.5);
    for (name, sent) in [("Heartbeat", 40), ("BootNotification", 3), ("Authorize", 3)] {
        let mut metrics = CallMetrics::default();
        metrics.counts.sent = sent;
        metrics.rtt_ms = rtt(1.0, 2.0, 3.0);
        fleet.calls.by_action.insert(name.to_owned(), metrics);
    }
    popup.set_parts(stations, fleet);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(popup: &LoadPopup, ids: &[&str], selected: usize, w: usize) -> Vec<String> {
        body(popup, ids, selected, w)
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn summary_follows_the_cli_line() {
        let mut popup = LoadPopup::default();
        sample(&mut popup);
        let fleet = popup.fleet.as_ref().unwrap();
        // Two stations booted, 60 CALLs, the slowest start at 950 ms.
        assert_eq!(summary_line(fleet), "2/3 booted in 0.9 s · 60 CALLs");
        assert_eq!(
            rtt_line(fleet).as_deref(),
            Some("round trip p50 2.0 ms  p95 6.5 ms  max 12.5 ms")
        );
        assert_eq!(
            error_line(fleet),
            "CALLERRORs 3 · timeouts 6 · closed 0 · disconnects 3 · reconnects 3"
        );
        let mut empty = FleetLoad::from_snapshots(&[LoadSnapshot::default()]);
        assert_eq!(summary_line(&empty), "0/1 booted · 0 CALLs");
        assert_eq!(rtt_line(&empty), None);
        empty.calls.overall.counts.sent = 1;
        assert_eq!(summary_line(&empty), "0/1 booted · 1 CALL");
    }

    #[test]
    fn tables_align_numbers_and_sort_actions() {
        let mut popup = LoadPopup::default();
        sample(&mut popup);
        let ids = ["CP-001", "CP-002", "CP-003"];
        let lines = text(&popup, &ids, 1, 90);
        let header = lines
            .iter()
            .find(|l| l.starts_with("Station"))
            .expect("station header");
        assert_eq!(
            header.split_whitespace().collect::<Vec<_>>(),
            [
                "Station", "Booted", "CALLs", "p50", "ms", "p95", "ms", "max", "ms", "Err", "T/O",
                "Disc", "Reconn"
            ]
        );
        let row = lines.iter().find(|l| l.starts_with("CP-001")).unwrap();
        assert!(row.contains("0.8 s") && row.contains("1.5"), "{row}");
        let third = lines.iter().find(|l| l.starts_with("CP-003")).unwrap();
        assert!(third.contains(NONE), "{third}");
        assert_eq!(row.len(), header.len(), "rows are as wide as the header");
        // Actions: most CALLs first, then by name.
        let actions: Vec<&str> = lines
            .iter()
            .skip_while(|l| !l.starts_with("Action"))
            .skip(1)
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(actions, ["Heartbeat", "Authorize", "BootNotification"]);
    }

    #[test]
    fn narrow_widths_drop_columns_from_the_right() {
        let mut popup = LoadPopup::default();
        sample(&mut popup);
        let ids = ["CP-001", "CP-002", "CP-003"];
        for (w, gone, kept) in [
            (90, &[][..], &["Reconn", "Disc", "T/O", "Err", "p95 ms"][..]),
            (60, &["Reconn", "Disc"][..], &["T/O", "Err", "p95 ms"][..]),
            (69, &["Reconn"][..], &["Disc", "T/O", "Err", "p95 ms"][..]),
            // The text width of a 40-column popup: the gap shrinks to keep "Station" whole.
            (
                36,
                &["Reconn", "Disc", "T/O", "Err", "p95 ms"][..],
                &["Station", "CALLs", "p50 ms", "max ms"][..],
            ),
        ] {
            let lines = text(&popup, &ids, 0, w);
            let header = lines.iter().find(|l| l.starts_with("Station")).unwrap();
            for name in gone {
                assert!(!header.contains(name), "{w}: {name} in {header}");
            }
            for name in kept {
                assert!(header.contains(name), "{w}: {name} missing in {header}");
            }
            assert!(lines.iter().all(|l| width(l) <= w), "{w}: {lines:?}");
        }
    }

    #[test]
    fn station_ids_are_sanitized_and_cut_to_the_column() {
        let mut popup = LoadPopup::default();
        sample(&mut popup);
        let ids = [
            "CP\u{1b}[31m-1",
            "CP-002-with-a-very-long-identifier",
            "CP-003",
        ];
        let lines = text(&popup, &ids, 0, 40);
        assert!(lines.iter().all(|l| !l.contains('\u{1b}')), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains('…')), "{lines:?}");
        assert!(lines.iter().all(|l| width(l) <= 40), "{lines:?}");
    }

    #[test]
    fn keys_scroll_within_the_drawn_range_and_close() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut popup = LoadPopup::default();
        popup.view.set((5, 12));
        assert_eq!(popup.handle_key(key(KeyCode::Down)), LoadKey::Stay);
        assert_eq!(popup.scroll, 1);
        popup.handle_key(key(KeyCode::PageDown));
        assert_eq!(popup.scroll, 5);
        popup.handle_key(key(KeyCode::End));
        assert_eq!(popup.scroll, 12);
        popup.handle_key(key(KeyCode::Down));
        assert_eq!(popup.scroll, 12);
        popup.handle_key(key(KeyCode::PageUp));
        assert_eq!(popup.scroll, 8);
        popup.handle_key(key(KeyCode::Home));
        assert_eq!(popup.scroll, 0);
        popup.handle_key(key(KeyCode::Up));
        assert_eq!(popup.scroll, 0);
        assert_eq!(popup.handle_key(key(KeyCode::Esc)), LoadKey::Close);
        assert_eq!(popup.handle_key(key(KeyCode::Char('q'))), LoadKey::Close);
        let alt_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::ALT);
        assert_eq!(popup.handle_key(alt_l), LoadKey::Close);
        assert_eq!(popup.handle_key(key(KeyCode::Char('l'))), LoadKey::Stay);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(popup.handle_key(ctrl_c), LoadKey::Forward);
    }
}
