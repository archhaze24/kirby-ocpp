//! Detail lines of the certificates, security outbox, DER controls, event streams and payments
//! of an OCPP 2.x station. Each line appears only when it has content, so a station that uses
//! none of them shows nothing more. Every string from the station or the CSMS is sanitized.

use std::fmt::Write as _;

use kirby_ocpp_core::station2::Snapshot2;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::panes::{kv, when};
use crate::text::{sanitize, truncate};
use crate::ui::dim;

/// Characters of a PSP reference or a URL the panes show.
const SHORT_TEXT: usize = 24;

/// `label` in the key column, `value` in yellow (something needs attention).
fn warn(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<17}"), dim()),
        Span::styled(value, Style::new().fg(Color::Yellow)),
    ])
}

/// Station-wide lines: certificates, the security event outbox, DER controls and the alarm in
/// force, event streams, and the payments waiting to be settled.
pub(super) fn station_lines(s: &Snapshot2) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    if !s.certificates.is_empty() || s.pending_certificate_requests > 0 {
        let mut text = format!("{} installed", s.certificates.len());
        if s.pending_certificate_requests > 0 {
            let _ = write!(
                text,
                ", {} request{} pending",
                s.pending_certificate_requests,
                plural(s.pending_certificate_requests == 1)
            );
        }
        v.push(kv("certificates", text));
    }
    if s.pending_security_events > 0 {
        v.push(kv(
            "security outbox",
            format!("{} waiting for the CSMS", s.pending_security_events),
        ));
    }
    if !s.der_controls.is_empty() {
        let mut active: Vec<String> = Vec::new();
        for c in s.der_controls.iter().filter(|c| c.active) {
            let name = sanitize(&c.control_type);
            if !active.contains(&name) {
                active.push(name);
            }
        }
        let active = if active.is_empty() {
            "none active".to_owned()
        } else {
            format!("active {}", active.join(", "))
        };
        v.push(kv(
            "DER controls",
            format!("{} stored, {active}", s.der_controls.len()),
        ));
    }
    if let Some(alarm) = &s.der_alarm {
        v.push(warn(
            "DER alarm",
            format!(
                "{} {} since {}",
                sanitize(&alarm.control_type),
                sanitize(&alarm.grid_event_fault),
                when(alarm.since)
            ),
        ));
    }
    if !s.event_streams.is_empty() {
        let open = s.event_streams.iter().filter(|e| e.state == "open").count();
        let buffered: usize = s.event_streams.iter().map(|e| e.buffered).sum();
        v.push(kv(
            "event streams",
            format!(
                "{} monitor{}, {open} open, {buffered} values buffered",
                s.event_streams.len(),
                plural(s.event_streams.len() == 1)
            ),
        ));
    }
    let pay = &s.payment;
    if !pay.sessions.is_empty() || pay.pending_settlements > 0 {
        v.push(kv(
            "card payments",
            format!(
                "{} open, {} settlement{} waiting",
                pay.sessions.len(),
                pay.pending_settlements,
                plural(pay.pending_settlements == 1)
            ),
        ));
    }
    if let Some(url) = &pay.last_receipt_url {
        v.push(kv("receipt", sanitize(url)));
    }
    v
}

/// The card payment and the web payment of `evse`.
pub(super) fn evse_lines(s: &Snapshot2, evse: u32) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    for p in s.payment.sessions.iter().filter(|p| p.evse == evse) {
        v.push(kv(
            "card payment",
            format!(
                "{}, {:.2} reserved",
                truncate(&sanitize(&p.psp_ref), SHORT_TEXT),
                p.authorized_amount
            ),
        ));
    }
    for w in s.payment.web_payments.iter().filter(|w| w.evse == evse) {
        if let Some(until) = w.held_until {
            v.push(warn(
                "web payment",
                format!("local starts held until {}", when(until)),
            ));
        }
        if let Some(url) = &w.url {
            let until = w
                .url_valid_until
                .map_or_else(String::new, |t| format!(" (until {})", when(t)));
            v.push(kv("QR code URL", format!("{}{until}", sanitize(url))));
        }
    }
    v
}

fn plural(one: bool) -> &'static str {
    if one { "" } else { "s" }
}
