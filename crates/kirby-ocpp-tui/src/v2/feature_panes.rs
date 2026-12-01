//! Detail lines of the certificates, security outbox, DER controls, event streams, payments,
//! network profiles, battery swap, V2X and ISO 15118 charging needs of an OCPP 2.x station.
//! Each line appears only when it has content, so a station that uses none of them shows
//! nothing more. Every string from the station or the CSMS is sanitized.

use std::fmt::Write as _;

use kirby_ocpp_core::station2::{BatterySwapView, BatteryView, NetworkView, Snapshot2};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::panes::{kv, when};
use crate::text::{sanitize, truncate};
use crate::ui::dim;

/// Characters of a PSP reference or a battery serial number the panes show.
const SHORT_TEXT: usize = 24;
/// Characters of a CSMS URL of a network profile.
const URL_TEXT: usize = 44;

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
                "{} monitor{}, {open} open, {buffered} value{} buffered",
                s.event_streams.len(),
                plural(s.event_streams.len() == 1),
                plural(buffered == 1)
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
    v.extend(network_lines(&s.network));
    v.extend(swap_lines(&s.battery_swap));
    v
}

/// The network profiles: the active slot, the priority and one line per configured slot
/// (never a password). Nothing while the command line is the only slot.
fn network_lines(n: &NetworkView) -> Vec<Line<'static>> {
    let only_command_line = n.profiles.iter().all(|p| p.command_line) && n.priority.len() <= 1;
    if n.profiles.is_empty() || only_command_line {
        return Vec::new();
    }
    let priority = if n.priority.is_empty() {
        "none".to_owned()
    } else {
        n.priority
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut v = vec![kv(
        "network",
        format!("slot {} active, priority {priority}", n.active_slot),
    )];
    for p in &n.profiles {
        let source = if p.command_line {
            " (command line)"
        } else {
            ""
        };
        v.push(kv(
            &format!("  slot {}", p.slot),
            format!(
                "{}, profile {}{source}",
                truncate(&sanitize(&crate::text::redact_url(&p.url)), URL_TEXT),
                p.security_profile
            ),
        ));
    }
    v
}

/// `BAT-0001 95%, SoH 100%`, with `charged` once the battery can be swapped.
fn battery_text(b: &BatteryView) -> String {
    let charged = if b.eligible { ", charged" } else { "" };
    format!(
        "{} {}%, SoH {}%{charged}",
        truncate(&sanitize(&b.serial), SHORT_TEXT),
        b.soc,
        b.soh
    )
}

fn slots_text(slots: &[u32]) -> String {
    let list: Vec<String> = slots.iter().take(8).map(u32::to_string).collect();
    if list.is_empty() {
        "none".to_owned()
    } else {
        list.join(", ")
    }
}

/// The battery swap mode, the batteries in the slots and the swap in progress.
fn swap_lines(b: &BatterySwapView) -> Vec<Line<'static>> {
    if !b.enabled && b.batteries.is_empty() && b.swap.is_none() {
        return Vec::new();
    }
    let charged = b.batteries.iter().filter(|x| x.eligible).count();
    let mut head = format!(
        "{}, {} batter{}, {charged} charged",
        if b.enabled { "on" } else { "off" },
        b.batteries.len(),
        if b.batteries.len() == 1 { "y" } else { "ies" }
    );
    if b.pending_messages > 0 {
        let _ = write!(head, ", {} to send", b.pending_messages);
    }
    let mut v = vec![kv("battery swap", head)];
    for battery in &b.batteries {
        v.push(kv(
            &format!("  EVSE {}", battery.evse),
            battery_text(battery),
        ));
    }
    if let Some(swap) = &b.swap {
        let mut text = format!("#{} ", swap.request_id);
        if swap.phase == "offered" {
            let _ = write!(text, "offered in EVSE {}", slots_text(&swap.offered));
        } else {
            text.push_str("waiting for batteries");
            if !swap.inserted.is_empty() {
                let _ = write!(text, " (in: EVSE {})", slots_text(&swap.inserted));
            }
        }
        if let Some(until) = swap.until {
            let _ = write!(text, " until {}", when(until));
        }
        v.push(warn("swap in progress", text));
    }
    v
}

/// `-3.0 kW (discharging)` while the EV gives energy back, else `7.4 kW`.
fn power_text(w: f64) -> String {
    let kw = w / 1000.0;
    if w < 0.0 {
        format!("{kw:.1} kW (discharging)")
    } else {
        format!("{kw:.1} kW")
    }
}

/// The OCPP 2.1 V2X state, the ISO 15118 needs and the battery of `evse`.
fn ev_lines(s: &Snapshot2, evse: u32) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    let Some(e) = s.evse(evse) else {
        return v;
    };
    if e.power_w.abs() >= 0.5 {
        v.push(kv("power", power_text(e.power_w)));
    }
    if let Some(mode) = &e.operation_mode {
        v.push(kv("operation mode", sanitize(mode)));
    }
    if e.export_wh > 0 {
        v.push(kv("export", format!("{} Wh", e.export_wh)));
    }
    if let Some(status) = &e.ev_needs_status {
        v.push(kv("EV needs", sanitize(status)));
    }
    if let Some(b) = s.battery_swap.batteries.iter().find(|b| b.evse == evse) {
        v.push(kv("battery", battery_text(b)));
    }
    v
}

/// The V2X state, the charging needs, the battery, the card payment and the web payment of
/// `evse`.
pub(super) fn evse_lines(s: &Snapshot2, evse: u32) -> Vec<Line<'static>> {
    let mut v = ev_lines(s, evse);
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
