//! Browse the latest NotifyReport while its parts arrive.

use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use kirby_csms_core::{ReportInfo, ReportRow};
use kirby_ocpp_core::ocpp::frame::is_secret_variable;
use kirby_ocpp_tui::app::Detail;
use kirby_ocpp_tui::text::{TextInput, sanitize};

use crate::app::{App, Mode};

const FILTER_BYTES: usize = 256;

#[derive(Debug)]
pub struct ReportView {
    pub(crate) station: String,
    pub(crate) report: ReportInfo,
    pub(crate) filter: TextInput,
    pub(crate) editing: bool,
    pub(crate) selected: usize,
    pub(crate) detail: Option<Detail>,
    matches: Vec<usize>,
}

pub(crate) fn latest(app: &App) -> Option<&ReportInfo> {
    app.state.as_ref()?.v2.as_ref()?.last_report.as_ref()
}

/// Keep the filter when another part arrives. A station change closes the view.
pub(crate) fn sync(app: &mut App) {
    let Mode::Report(view) = &mut app.mode else {
        return;
    };
    let report = app
        .state
        .as_ref()
        .and_then(|s| s.v2.as_ref())
        .and_then(|s| s.last_report.as_ref());
    let Some(report) = report.filter(|_| app.selected.as_deref() == Some(&view.station)) else {
        app.mode = Mode::Normal;
        return;
    };
    let changed = !Arc::ptr_eq(&view.report.rows, &report.rows);
    if report.request_id != view.report.request_id
        || (changed
            && (!view.report.tbc
                || report.seq_no <= view.report.seq_no
                || !report.rows.starts_with(view.report.rows.as_slice())))
    {
        view.selected = 0;
        view.detail = None;
    }
    view.report.clone_from(report);
    if changed {
        view.refresh();
    }
}

impl ReportView {
    pub(crate) fn new(station: &str, report: &ReportInfo) -> Self {
        let mut view = Self {
            station: station.to_owned(),
            report: report.clone(),
            filter: TextInput::default(),
            editing: false,
            selected: 0,
            detail: None,
            matches: Vec::new(),
        };
        view.refresh();
        view
    }

    fn refresh(&mut self) {
        let query = self.filter.text().trim().to_lowercase();
        self.matches.clear();
        for (i, row) in self.report.rows.iter().enumerate() {
            if is_secret_variable(&row.component, &row.variable) {
                continue;
            }
            if query.is_empty() || matches_filter(row, &query) {
                self.matches.push(i);
            }
        }
        self.selected = self.selected.min(self.len().saturating_sub(1));
        if self.detail.is_some() {
            let title = self.detail_title();
            if let Some(detail) = &mut self.detail {
                detail.title = title;
            }
        }
    }

    fn detail_title(&self) -> String {
        format!(
            "Report #{}  Attribute {}/{}",
            self.report.request_id,
            self.selected + 1,
            self.len()
        )
    }

    pub(crate) fn len(&self) -> usize {
        self.matches.len()
    }

    pub(crate) fn row(&self, index: usize) -> Option<&ReportRow> {
        self.report.rows.get(*self.matches.get(index)?)
    }

    pub(crate) fn paste(&mut self, text: &str) {
        if self.editing {
            for c in text.chars().take(FILTER_BYTES) {
                if self.filter.text().len() + c.len_utf8() > FILTER_BYTES {
                    break;
                }
                self.filter.insert_char(c);
            }
            self.selected = 0;
            self.refresh();
        }
    }

    /// False closes the list. The filter uses the same keys as the station filter.
    pub(crate) fn key(&mut self, key: KeyEvent) -> bool {
        if self.editing {
            let mods = key.modifiers;
            let previous = self.filter.clone();
            match key.code {
                KeyCode::Enter => self.editing = false,
                KeyCode::Esc => {
                    self.editing = false;
                    self.filter = TextInput::default();
                }
                KeyCode::Char('u') if mods.contains(KeyModifiers::CONTROL) => {
                    self.filter = TextInput::default();
                }
                KeyCode::Char(_) if mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
                KeyCode::Char(c) if self.filter.text().len() + c.len_utf8() <= FILTER_BYTES => {
                    self.filter.insert_char(c);
                }
                KeyCode::Backspace => self.filter.backspace(),
                KeyCode::Delete => self.filter.delete(),
                KeyCode::Left => self.filter.left(),
                KeyCode::Right => self.filter.right(),
                KeyCode::Home => self.filter.home(),
                KeyCode::End => self.filter.end(),
                _ => {}
            }
            if self.filter.text() != previous.text() {
                self.selected = 0;
                self.refresh();
            }
            return true;
        }
        let last = self.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'v') => return false,
            KeyCode::Char('/') => self.editing = true,
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(last),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(10),
            KeyCode::PageDown => self.selected = (self.selected + 10).min(last),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = last,
            KeyCode::Enter => {
                if let Some(row) = self.row(self.selected) {
                    let lines = lines(row);
                    self.detail = Some(Detail {
                        title: self.detail_title(),
                        copy: lines.join("\n"),
                        lines,
                        scroll: 0,
                    });
                }
            }
            _ => {}
        }
        true
    }
}

pub(crate) fn name(base: &str, instance: Option<&str>) -> String {
    match instance {
        Some(i) => sanitize(&format!("{base}[{i}]")),
        None => sanitize(base),
    }
}

pub(crate) fn value(row: &ReportRow) -> String {
    if row
        .mutability
        .as_deref()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("WriteOnly"))
    {
        return "(write only)".into();
    }
    match row.value.as_deref() {
        None => "(no value)".into(),
        Some("") => "(empty)".into(),
        Some(text) => sanitize(text),
    }
}

fn matches_filter(row: &ReportRow, query: &str) -> bool {
    let matches = |s: &str| s.to_lowercase().contains(query);
    matches(&name(&row.component, row.component_instance.as_deref()))
        || matches(&name(&row.variable, row.variable_instance.as_deref()))
        || matches(&value(row))
        || [
            Some(&row.attribute),
            row.mutability.as_ref(),
            row.data_type.as_ref(),
            row.unit.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| matches(&sanitize(s)))
        || row.evse.is_some_and(|id| matches(&format!("EVSE {id}")))
        || row
            .connector
            .is_some_and(|id| matches(&format!("Connector {id}")))
}

fn lines(row: &ReportRow) -> Vec<String> {
    let mut lines = vec![
        format!(
            "Component  {}",
            name(&row.component, row.component_instance.as_deref())
        ),
        format!(
            "Variable   {}",
            name(&row.variable, row.variable_instance.as_deref())
        ),
        format!("Attribute  {}", sanitize(&row.attribute)),
    ];
    if let Some(id) = row.evse {
        lines.push(format!("EVSE       {id}"));
    }
    if let Some(id) = row.connector {
        lines.push(format!("Connector  {id}"));
    }
    for (label, text) in [
        ("Access", &row.mutability),
        ("Type", &row.data_type),
        ("Unit", &row.unit),
    ] {
        if let Some(text) = text {
            lines.push(format!("{label:<11}{}", sanitize(text)));
        }
    }
    lines.push(format!("Value      {}", value(row)));
    lines
}
