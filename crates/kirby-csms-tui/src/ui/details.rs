//! The details pane: a summary line, the connection line every protocol shares, the counters
//! of the protocol, further lines, and the connector and transaction tables. Whatever is cut
//! says so with `▲` / `▼ N more`, and the selected transaction stays in view.

use std::fmt::Write as _;

use kirby_csms_core::{
    Connector2State, StationInfo, StationState, StationState2, TransactionStatus,
};
use kirby_ocpp_core::ocpp::v2::types::WireEnum;
use kirby_ocpp_tui::app::Detail;
use kirby_ocpp_tui::text::{sanitize, truncate};
use kirby_ocpp_tui::ui::dim;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Row, Table, Wrap};

use super::layout::{self, Content, window_start};
use super::panes::{SELECTED, age, block, clock, empty_state, markers, status_color};
use crate::app::{App, Focus};
use crate::txview;

/// Width from which the connector and transaction tables sit side by side.
const SIDE_BY_SIDE: u16 = 140;

/// The text of a pane's content, built once per draw.
struct Lines {
    head: Vec<String>,
    extras: Vec<String>,
}

impl Lines {
    fn of(app: &App) -> Self {
        let info = app.info.as_ref();
        let state = app.state.as_ref();
        let mut head = Vec::new();
        if let Some(s) = state {
            head.push(summary(s));
        }
        head.extend(first_line(app, info, state));
        if let Some(s) = state {
            head.push(counters(info, s));
        }
        let extras = state.map_or_else(Vec::new, |s| extras(app, info, s));
        Self { head, extras }
    }
}

/// Snapshot the details and all connector rows, including those outside the pane.
pub(crate) fn overview(app: &App) -> Option<Detail> {
    let station = sanitize(app.selected.as_deref()?);
    let state = app.state.as_ref()?;
    let Lines { head, extras } = Lines::of(app);
    let mut lines: Vec<_> = head
        .into_iter()
        .chain(extras)
        .map(|s| sanitize(&s))
        .collect();
    if let Some(v2) = &state.v2 {
        lines.push("EVSE/conn  Status  Updated".into());
        for (evse, id, c) in evse_connectors(v2) {
            lines.push(format!(
                "{evse}/{id}  {}  {} ago",
                c.status.as_str(),
                age(app.now, c.received_at)
            ));
        }
    } else {
        lines.push("Connector  Status  Error  Updated  Info".into());
        for (id, c) in &state.connectors {
            lines.push(format!(
                "{id}  {}  {}  {} ago  {}",
                c.status,
                c.error_code,
                age(app.now, c.received_at),
                c.info.as_deref().map(sanitize).unwrap_or_default()
            ));
        }
    }
    Some(Detail {
        title: format!("Overview  {station}"),
        copy: format!("{station}\n{}", lines.join("\n")),
        lines,
        scroll: 0,
    })
}

fn content(lines: &Lines, app: &App) -> Content {
    let connectors = app.state.as_ref().map_or(0, |s| match &s.v2 {
        Some(v2) => v2.evses.values().map(|ev| ev.connectors.len()).sum(),
        None => s.connectors.len(),
    });
    Content {
        head: lines.head.len(),
        extras: lines.extras.len(),
        connectors,
        transactions: app.transaction_count(),
    }
}

/// Rows of the transaction table that hold data in `area` (the details pane), so a key can
/// tell whether the selected row is on screen.
pub fn transaction_rows(app: &App, area: Rect) -> usize {
    let inner = Rect {
        x: 0,
        y: 0,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };
    let lines = Lines::of(app);
    let content = content(&lines, app);
    let split = layout::split(inner.height, content, inner.width >= SIDE_BY_SIDE);
    layout::rows_shown(split.transactions, content.transactions)
}

pub fn details(f: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(id) = app.selected.as_deref() else {
        let lines = if app.stations.is_empty() {
            empty_state(app)
        } else {
            vec![Line::styled("no station selected", dim())]
        };
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(block("Station".to_owned(), None, false)),
            area,
        );
        return;
    };
    let inner_w = usize::from(area.width.saturating_sub(2));
    let lines = Lines::of(app);
    let state = app.state.as_ref();
    let content = content(&lines, app);
    let wide = area.width.saturating_sub(2) >= SIDE_BY_SIDE;
    let split = layout::split(area.height.saturating_sub(2), content, wide);
    let cut =
        (content.head - usize::from(split.head)) + (content.extras - usize::from(split.extras));
    let outer = block(
        truncate(&format!("Station {}", sanitize(id)), inner_w.max(1)),
        // Cut text lines say so on the border; a cut table has its own marker row.
        (cut > 0).then(|| more_lines(cut)),
        app.focus == Focus::Details,
    );
    let inner = outer.inner(area);
    f.render_widget(outer, area);
    let [head, extras, tables] = Layout::vertical([
        Constraint::Length(split.head),
        Constraint::Length(split.extras),
        Constraint::Min(0),
    ])
    .areas(inner);
    let text = |lines: &[String], rows: u16| -> Vec<Line<'static>> {
        lines
            .iter()
            .take(usize::from(rows))
            .map(|l| Line::raw(truncate(&sanitize(l), inner_w)))
            .collect()
    };
    f.render_widget(Paragraph::new(text(&lines.head, split.head)), head);
    f.render_widget(Paragraph::new(text(&lines.extras, split.extras)), extras);
    let Some(state) = state else {
        return;
    };
    let (conn_area, tx_area) = if wide {
        let [c, t] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)])
            .areas(tables);
        (c, t)
    } else {
        let [c, t] = Layout::vertical([
            Constraint::Length(split.connectors),
            Constraint::Length(split.transactions),
        ])
        .areas(tables);
        (c, t)
    };
    let conn_area = Rect {
        height: conn_area.height.min(split.connectors),
        ..conn_area
    };
    let tx_area = Rect {
        height: tx_area.height.min(split.transactions),
        ..tx_area
    };
    if let Some(v2) = &state.v2 {
        connectors_v2(f, app, v2, content.connectors, conn_area);
        transactions_v2(f, app, v2, tx_area);
    } else {
        connectors(f, app, state, conn_area);
        transactions(f, app, state, tx_area);
    }
}

// ---- text ------------------------------------------------------------------------------

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `1 EVSE · 1 tx · 7.2 kW · 2 security events`: what the station holds at a glance.
fn summary(s: &StationState) -> String {
    let mut parts = Vec::new();
    if let Some(v2) = &s.v2 {
        parts.push(plural(v2.evses.len(), "EVSE"));
    } else {
        let n = s.connectors.keys().filter(|id| **id >= 1).count();
        parts.push(plural(n, "connector"));
    }
    parts.push(format!("{} tx", s.active_transaction_count()));
    if let Some(watts) = active_power(s) {
        parts.push(format!("{:.1} kW", watts / 1000.0));
    }
    if let Some(v2) = &s.v2 {
        let running = v2
            .transactions
            .iter()
            .filter(|t| t.status == TransactionStatus::Active)
            .map(|t| t.cost.as_ref());
        if let Some(cost) = txview::running_cost(running) {
            parts.push(format!("cost {cost}"));
        }
    }
    if s.security_events_total > 0 {
        let n = usize::try_from(s.security_events_total).unwrap_or(usize::MAX);
        parts.push(plural(n, "security event"));
    }
    parts.join(" \u{b7} ")
}

/// The power of the running transactions together, when any of them reported one.
fn active_power(s: &StationState) -> Option<f64> {
    let legacy = s
        .transactions
        .iter()
        .filter(|t| t.status == TransactionStatus::Active)
        .filter_map(|t| t.power_w);
    let v2 =
        s.v2.iter()
            .flat_map(|v2| &v2.transactions)
            .filter(|t| t.status == TransactionStatus::Active)
            .filter_map(|t| t.power_w);
    let readings: Vec<f64> = legacy.chain(v2).collect();
    (!readings.is_empty()).then(|| readings.iter().sum())
}

/// The line every protocol starts with: the connection, the protocol, the boot and the last
/// heartbeat.
fn first_line(
    app: &App,
    info: Option<&StationInfo>,
    state: Option<&StationState>,
) -> Option<String> {
    let now = app.now;
    let mut parts = Vec::new();
    if let Some(i) = info {
        parts.push(if i.connected {
            let since = i
                .connected_at
                .map_or_else(String::new, |t| format!(" for {}", age(now, t)));
            format!("connected{since}")
        } else {
            let since = i
                .disconnected_at
                .map_or_else(String::new, |t| format!(" {} ago", age(now, t)));
            format!("disconnected{since}")
        });
        parts.push(match i.subprotocol.as_deref() {
            Some(p) => format!("OCPP {}", p.strip_prefix("ocpp").unwrap_or(p)),
            None => "no subprotocol".to_owned(),
        });
    }
    if let Some(s) = state {
        parts.push(match &s.boot {
            Some(b) => truncate(&format!("booted {} {}", b.vendor, b.model), 32),
            None => "not booted".to_owned(),
        });
        parts.push(match s.last_heartbeat_at {
            Some(t) => format!("heartbeat {} ago", age(now, t)),
            None => "no heartbeat".to_owned(),
        });
    }
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// The counters of the station's protocol.
fn counters(info: Option<&StationInfo>, s: &StationState) -> String {
    match &s.v2 {
        Some(v2) => {
            let c = &v2.counters;
            format!(
                "events {}  duplicates {}  rejected {}  meters {}  reports {}",
                c.transaction_events,
                c.duplicate_events,
                c.rejected_events,
                c.meter_values,
                c.notify_reports
            )
        }
        None => format!(
            "calls received {}  failed {}  unknown stops {}",
            info.map_or(0, |i| i.received_calls),
            s.failed_calls,
            s.unknown_stops
        ),
    }
}

/// The lines under the counters, most useful first: the boot details, firmware and diagnostics,
/// the progress of a report, the security information.
fn extras(app: &App, info: Option<&StationInfo>, s: &StationState) -> Vec<String> {
    let now = app.now;
    let mut out = Vec::new();
    let mut identity = Vec::new();
    if let Some(reason) = s.v2.as_ref().and_then(|v2| v2.boot_reason) {
        identity.push(format!("boot reason {}", reason.as_str()));
    }
    if let Some(b) = &s.boot {
        if let Some(fw) = &b.firmware_version {
            identity.push(format!("fw {fw}"));
        }
        if let Some(sn) = b
            .charge_point_serial_number
            .as_ref()
            .or(b.charge_box_serial_number.as_ref())
        {
            identity.push(format!("sn {sn}"));
        }
        if let Some(r) = b.registration {
            let mut answered = format!("answered {r}");
            if let Some(iv) = b.interval {
                let _ = write!(answered, " every {iv}s");
            }
            identity.push(answered);
        }
    }
    if let Some(addr) = info.and_then(|i| i.remote_addr) {
        identity.push(format!("remote {addr}"));
    }
    if !identity.is_empty() {
        out.push(identity.join("  "));
    }
    let mut statuses = Vec::new();
    if let Some(fw) = &s.firmware_status {
        statuses.push(format!("firmware {} ({} ago)", fw.status, age(now, fw.at)));
    }
    if let Some(d) = &s.diagnostics_status {
        statuses.push(format!("diagnostics {} ({} ago)", d.status, age(now, d.at)));
    }
    if !statuses.is_empty() {
        out.push(statuses.join("  "));
    }
    if let Some(r) = s.v2.as_ref().and_then(|v2| v2.last_report.as_ref()) {
        out.push(report_progress(r, now));
    }
    out.extend(security_lines(app, s));
    out.extend(s.v2.as_ref().and_then(|v2| v21_line(app, &v2.v21)));
    if let Some(v2) = &s.v2 {
        out.extend(needs_lines(v2));
    }
    out
}

/// Options for signing a CSR without a local signing CA. Fits the pane at 80x24.
const CSR_HINT: &str = "CSR not signed. Set --signing-ca-cert and --signing-ca-key or press X.";

/// The line about the selected station's last CSR, when it was not signed.
fn csr_line(app: &App) -> Option<String> {
    let station = app.selected.as_deref()?;
    match app.csr.note(station, app.now)? {
        crate::csr::CsrNote::Unsigned if app.signing_ca => {
            Some("Signing CA configured. No CertificateSigned seen for this CSR yet.".to_owned())
        }
        crate::csr::CsrNote::Unsigned => Some(CSR_HINT.to_owned()),
        crate::csr::CsrNote::Refused(reason) => Some(format!("CSR not signed: {reason}")),
    }
}

/// The border marker of `cut` text lines that do not fit: ` ▼ 1 more line `, ` ▼ 3 more
/// lines `.
fn more_lines(cut: usize) -> String {
    let noun = if cut == 1 { "line" } else { "lines" };
    format!(" \u{25bc} {cut} more {noun} ")
}

/// The progress of the last report in words: `report #6 complete: 1 part (5s ago)` or
/// `report #6: 3 parts so far, more to come (1s ago)` (`seqNo` counts the parts from 0).
fn report_progress(r: &kirby_csms_core::ReportInfo, now: chrono::DateTime<chrono::Utc>) -> String {
    if r.incomplete || r.truncated {
        let flags = match (r.incomplete, r.truncated) {
            (true, true) => "missing parts, truncated",
            (true, false) => "missing parts",
            _ => "truncated",
        };
        let more = if r.tbc { ", more to come" } else { "" };
        return format!("report #{}: {flags}{more}", r.request_id);
    }
    let parts = i64::from(r.seq_no).saturating_add(1).max(1);
    let noun = if parts == 1 { "part" } else { "parts" };
    let when = age(now, r.at);
    if r.tbc {
        format!(
            "report #{}: {parts} {noun} so far, more to come ({when} ago)",
            r.request_id
        )
    } else {
        format!(
            "report #{} complete: {parts} {noun} ({when} ago)",
            r.request_id
        )
    }
}

/// EVSEs whose charging needs the pane lists; the rest are counted.
const NEEDS_SHOWN: usize = 3;

/// The last charging needs per EVSE, one line each: nothing when no EV reported any.
fn needs_lines(v2: &StationState2) -> Vec<String> {
    let mut out: Vec<String> = v2
        .ev_charging_needs
        .iter()
        .take(NEEDS_SHOWN)
        .map(|(evse, n)| {
            let mut line = format!("EV needs EVSE {evse} {}", n.requested_energy_transfer);
            if let Some(mode) = &n.control_mode {
                let _ = write!(line, " {mode}");
            }
            if let Some(t) = n.departure_time {
                let _ = write!(line, ", departs {}", clock(t));
            }
            let _ = write!(line, " ({})", n.status.as_deref().unwrap_or("unanswered"));
            if let Some(p) = &n.parameters {
                let _ = write!(line, "  {p}");
            }
            line
        })
        .collect();
    let more = v2.ev_charging_needs.len().saturating_sub(NEEDS_SHOWN);
    if more > 0 {
        out.push(format!("  EV needs of {more} more EVSEs"));
    }
    out
}

/// What an OCPP 2.1 station reported about payment, DER, event streams and battery swaps, on
/// one line: nothing when it reported nothing.
fn v21_line(app: &App, s: &kirby_csms_core::State21) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(last) = s.settlements.last() {
        parts.push(format!(
            "settlements {}, last {} {:.2} ({} ago)",
            s.settlements.len(),
            last.status,
            last.amount,
            age(app.now, last.at)
        ));
    }
    if let Some(last) = s.vat_numbers.last() {
        parts.push(format!(
            "VAT {} {}",
            last.vat_number,
            last.status.as_deref().unwrap_or("unanswered")
        ));
    }
    if let Some(alarm) = &s.der_alarm {
        let fault = alarm.grid_event_fault.as_deref().unwrap_or("-");
        parts.push(format!("DER alarm {} {fault}", alarm.control_type));
    }
    if !s.der_running.is_empty() {
        parts.push(format!("DER running {}", s.der_running.len()));
    }
    if !s.event_streams.is_empty() {
        parts.push(format!("event streams {} open", s.event_streams.len()));
    }
    if let Some(last) = s.battery_swaps.last() {
        let batteries: Vec<String> = last
            .batteries
            .iter()
            .take(3)
            .map(|b| format!("{} {:.0}%", truncate(&b.serial, 16), b.soc))
            .collect();
        let mut text = format!(
            "battery swaps {}, last {} #{} ({} ago)",
            s.battery_swaps.len(),
            last.event_type,
            last.request_id,
            age(app.now, last.at)
        );
        if !batteries.is_empty() {
            let _ = write!(text, " {}", batteries.join(", "));
        }
        parts.push(text);
    }
    (!parts.is_empty()).then(|| parts.join("  "))
}

/// What the station reported under the Security Whitepaper: nothing when it reported nothing.
fn security_lines(app: &App, s: &StationState) -> Vec<String> {
    let mut parts = Vec::new();
    if s.security_events_total > 0 {
        parts.push(format!("security events {}", s.security_events_total));
    }
    if let Some(l) = &s.log_status {
        let id = l.request_id.map_or_else(String::new, |i| format!(" #{i}"));
        parts.push(format!("log {}{id} ({} ago)", l.status, age(app.now, l.at)));
    }
    if let Some(f) = &s.signed_firmware_status {
        let id = f.request_id.map_or_else(String::new, |i| format!(" #{i}"));
        parts.push(format!(
            "signed firmware {}{id} ({} ago)",
            f.status,
            age(app.now, f.at)
        ));
    }
    if let Some(r) = &s.certificate_request {
        parts.push(format!(
            "CSR received ({} ago)",
            age(app.now, r.received_at)
        ));
    }
    for (kind, c) in &s.installed_certificates {
        let count = if c.total > c.certificates.len() {
            format!("{} of {}", c.certificates.len(), c.total)
        } else {
            c.total.to_string()
        };
        parts.push(format!(
            "installed {kind}: {count} ({}, {} ago)",
            c.status,
            age(app.now, c.at)
        ));
    }
    let mut out = Vec::new();
    if !parts.is_empty() {
        out.push(parts.join("  "));
    }
    if s.certificate_request.is_some() {
        out.extend(csr_line(app));
    }
    // The last three events, newest first (`e` lists them all).
    for e in s.security_events.iter().rev().take(3) {
        let info = e
            .tech_info
            .as_deref()
            .map_or_else(String::new, |t| format!(" {t}"));
        out.push(format!(
            "  {} {}{info}",
            e.received_at.format("%H:%M:%S"),
            e.event_type
        ));
    }
    out
}

// ---- tables ----------------------------------------------------------------------------

/// Draws `rows` (the window of a table of `total` rows that starts at `start`) under `header`,
/// with a `▲` / `▼ N more` row at the bottom when rows are cut.
fn table<'a, const N: usize>(
    f: &mut Frame<'_>,
    area: Rect,
    header: [&'a str; N],
    widths: [Constraint; N],
    rows: Vec<Row<'a>>,
    (start, total): (usize, usize),
) {
    if area.height == 0 {
        return;
    }
    let below = total.saturating_sub(start + rows.len());
    let cut = markers(start, below);
    let (grid, marker) = match &cut {
        Some(_) if area.height >= 2 => {
            let grid = Rect {
                height: area.height - 1,
                ..area
            };
            let marker = Rect {
                y: area.y + area.height - 1,
                height: 1,
                ..area
            };
            (grid, Some(marker))
        }
        _ => (area, None),
    };
    f.render_widget(
        Table::new(rows, widths).header(Row::new(header).style(dim())),
        grid,
    );
    if let (Some(text), Some(marker)) = (cut, marker) {
        f.render_widget(
            Paragraph::new(Line::styled(text.trim().to_owned(), dim())),
            marker,
        );
    }
}

fn connectors(f: &mut Frame<'_>, app: &App, state: &StationState, area: Rect) {
    let total = state.connectors.len();
    let shown = layout::rows_shown(area.height, total);
    // The Error column fits the longest code shown (20 cells at most, `ConnectorLockFailure`);
    // Info takes the rest.
    let error_w = state
        .connectors
        .values()
        .take(shown)
        .map(|c| c.error_code.to_string().len())
        .max()
        .unwrap_or(0)
        .clamp("Error".len(), 20);
    let rows = state
        .connectors
        .iter()
        .take(shown)
        .map(|(id, c)| {
            let status = c.status.to_string();
            let color = status_color(&status);
            let error = c.error_code.to_string();
            Row::new(vec![
                id.to_string(),
                status,
                error,
                c.info.as_deref().map(sanitize).unwrap_or_default(),
                age(app.now, c.received_at),
            ])
            .style(Style::new().fg(color))
        })
        .collect();
    table(
        f,
        area,
        ["#", "Status", "Error", "Info", "Upd"],
        [
            Constraint::Length(4),
            Constraint::Length(13),
            Constraint::Length(u16::try_from(error_w).unwrap_or(20)),
            Constraint::Min(4),
            Constraint::Length(5),
        ],
        rows,
        (0, total),
    );
}

fn evse_connectors(v2: &StationState2) -> impl Iterator<Item = (u32, u32, &Connector2State)> {
    v2.evses
        .iter()
        .flat_map(|(&evse, ev)| ev.connectors.iter().map(move |(&id, c)| (evse, id, c)))
}

fn connectors_v2(f: &mut Frame<'_>, app: &App, v2: &StationState2, total: usize, area: Rect) {
    let shown = layout::rows_shown(area.height, total);
    let rows = evse_connectors(v2)
        .take(shown)
        .map(|(evse, id, c)| {
            let status = c.status.as_str();
            Row::new(vec![
                truncate(&format!("{evse}/{id}"), 10),
                truncate(status, 12),
                age(app.now, c.received_at),
            ])
            .style(Style::new().fg(status_color(status)))
        })
        .collect();
    table(
        f,
        area,
        ["EVSE/conn", "Status", "Upd"],
        [
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Length(5),
        ],
        rows,
        (0, total),
    );
}

/// Row style of transaction `index` (newest first): the selection, else by state.
fn tx_style(app: &App, index: usize, selected: usize, active: bool) -> Style {
    if app.focus == Focus::Details && index == selected {
        SELECTED
    } else if active {
        Style::new().fg(Color::Cyan)
    } else {
        dim()
    }
}

fn transactions(f: &mut Frame<'_>, app: &App, state: &StationState, area: Rect) {
    let total = state.transactions.len();
    let shown = layout::rows_shown(area.height, total);
    let selected = app.transaction_selection.min(total.saturating_sub(1));
    let start = window_start(selected, total, shown);
    // Newest first: that is what one looks for.
    let rows = state
        .transactions
        .iter()
        .rev()
        .enumerate()
        .skip(start)
        .take(shown)
        .map(|(index, t)| {
            let active = t.status == TransactionStatus::Active;
            let meters = match t.meter_stop {
                Some(stop) => format!("{}→{stop}", t.meter_start),
                None => t.meter_start.to_string(),
            };
            let wh = txview::wh_cell(&txview::energy_of_1x(t));
            let w = txview::w_cell(t.power_w, !active);
            let state = if active {
                "active"
            } else if t.inferred_stop.is_some() {
                "inferred"
            } else {
                "stopped"
            };
            let when = match t.stopped_at {
                Some(stop) => format!("{}-{}", clock(t.started_at), clock(stop)),
                None => format!("{} ({})", clock(t.started_at), age(app.now, t.started_at)),
            };
            Row::new(vec![
                t.id.to_string(),
                t.connector.to_string(),
                sanitize(&t.id_tag),
                meters,
                wh,
                w,
                state.to_owned(),
                when,
            ])
            .style(tx_style(app, index, selected, active))
        })
        .collect();
    table(
        f,
        area,
        ["Tx", "C", "idTag", "Meter", "Wh", "W", "State", "Time"],
        [
            Constraint::Length(6),
            Constraint::Length(3),
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(8),
            Constraint::Min(8),
        ],
        rows,
        (start, total),
    );
}

fn transactions_v2(f: &mut Frame<'_>, app: &App, v2: &StationState2, area: Rect) {
    // The wire names of the charging state fit from this width; below it they would clip
    // (two of them to the same text), so the short forms are used.
    let short_states = area.width < 90;
    let total = v2.transactions.len();
    let shown = layout::rows_shown(area.height, total);
    let selected = app.transaction_selection.min(total.saturating_sub(1));
    let start = window_start(selected, total, shown);
    let rows = v2
        .transactions
        .iter()
        .rev()
        .enumerate()
        .skip(start)
        .take(shown)
        .map(|(index, tx)| {
            let loc = format!(
                "{}/{}",
                tx.evse.map_or_else(|| "-".to_owned(), |v| v.to_string()),
                tx.connector
                    .map_or_else(|| "-".to_owned(), |v| v.to_string())
            );
            let active = tx.status == TransactionStatus::Active;
            Row::new(vec![
                truncate(&sanitize(&tx.id), 8),
                loc,
                truncate(&sanitize(tx.id_token.as_deref().unwrap_or("-")), 10),
                tx.charging_state
                    .map_or("-", |s| charging_state_text(s.as_str(), short_states))
                    .to_owned(),
                txview::wh_cell(&txview::energy_of_2x(tx)),
                txview::w_cell(tx.power_w, !active),
                txview::state_cell_2x(tx, 24),
                clock(tx.started_at),
            ])
            .style(tx_style(app, index, selected, active))
        })
        .collect();
    table(
        f,
        area,
        [
            "Tx", "EVSE/C", "idToken", "Charging", "Wh", "W", "State", "Time",
        ],
        [
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Length(10),
            Constraint::Length(if short_states { 8 } else { 13 }),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(24),
            Constraint::Min(8),
        ],
        rows,
        (start, total),
    );
}

/// A charging state as the transaction table shows it: the wire name, or in a narrow table a
/// short form (`EVConn`, `SuspEV`, `SuspEVSE`) that fits the 8-column state cell.
fn charging_state_text(wire: &str, short: bool) -> &str {
    if !short {
        return wire;
    }
    match wire {
        "EVConnected" => "EVConn",
        "SuspendedEV" => "SuspEV",
        "SuspendedEVSE" => "SuspEVSE",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_agree_with_their_nouns() {
        assert_eq!(more_lines(1), " \u{25bc} 1 more line ");
        assert_eq!(more_lines(3), " \u{25bc} 3 more lines ");
        let report = |seq_no, tbc| kirby_csms_core::ReportInfo {
            request_id: 6,
            seq_no,
            tbc,
            at: chrono::DateTime::UNIX_EPOCH,
            rows: std::sync::Arc::default(),
            truncated: false,
            incomplete: false,
        };
        let now = chrono::DateTime::UNIX_EPOCH + chrono::Duration::seconds(5);
        assert_eq!(
            report_progress(&report(0, false), now),
            "report #6 complete: 1 part (5s ago)"
        );
        assert_eq!(
            report_progress(&report(1, true), now),
            "report #6: 2 parts so far, more to come (5s ago)"
        );
    }
}
