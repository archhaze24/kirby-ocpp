//! Security events the station raises by itself and their outbox (A04).
//!
//! * `StartupOfTheDevice` once per station start, after the first accepted boot (A04.FR.01).
//! * `ResetOrReboot` after every reboot caused by a `Reset`, after the boot that follows it
//!   was accepted.
//! * The certificate events of blocks A and M: `InvalidChargingStationCertificate`,
//!   `DiscardedRenewedClientCertificate`, `InvalidCsmsCertificate`, `FailedToAuthenticateAtCsms`,
//!   `InvalidTLSVersion` and `InvalidTLSCipherSuite`, with a `techInfo` where there is one.
//!
//! An event is stamped when it happens and waits in the outbox until the registration is
//! accepted: the boot may be answered `Pending` or `Rejected` first, or the link may drop. The
//! outbox is sent after the statuses and the transaction events of an accepted boot or
//! reconnect; an event raised while the registration is accepted is sent at once. An event
//! stays in the outbox until the CSMS answered it (A04.FR.02); a CALL cut
//! short by a closed link leaves it there for the next registration, so delivery is at least
//! once. The outbox is persisted in the state file (at most [`OUTBOX_CAP`] events, the oldest
//! is dropped), so an event raised before a process stop is sent after the next start. An
//! event whose CALL failed with a timeout or an error answer is dropped and logged.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::actor::Station2Actor;
use super::types::Origin2;
use crate::error::CallError;
use crate::ocpp::v2::messages::{SecurityEventNotification, SecurityEventNotificationRequest};
use crate::station::LogLevel;

/// Events kept for delivery; the oldest is dropped beyond this.
pub(super) const OUTBOX_CAP: usize = 100;
/// Longest `techInfo` (the schema limit).
const MAX_TECH_INFO_CHARS: usize = 255;

/// A security event waiting for delivery, as the state file keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSecurityEvent {
    /// The event type, such as `StartupOfTheDevice`.
    pub kind: String,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tech_info: Option<String>,
    /// Runtime id of the outbox entry; not persisted.
    #[serde(skip)]
    id: u64,
    /// A CALL carrying the event is waiting for its answer; not persisted.
    #[serde(skip)]
    in_flight: bool,
}

/// `text` cut to the `techInfo` limit, printable.
fn tech_info_text(text: &str) -> String {
    super::link::sanitize(text)
        .chars()
        .take(MAX_TECH_INFO_CHARS)
        .collect()
}

impl Station2Actor {
    /// Records that the event `kind` happened now; it is sent once the registration is accepted.
    pub(super) fn raise_security_event(&mut self, kind: &'static str) {
        self.raise_security_event_with(kind, None);
    }

    /// [`Self::raise_security_event`] with a `techInfo` (cut to 255 characters).
    pub(super) fn raise_security_event_with(&mut self, kind: &str, tech_info: Option<&str>) {
        self.record_security_event(kind, tech_info);
        // A registered link sends it at once.
        if self.registration_accepted() && self.link.conn.is_some() {
            self.flush_security_events();
        }
    }

    /// Records the event `kind` without sending it: for the boot sequence, which flushes the
    /// outbox after the statuses and the queued transaction events.
    pub(super) fn queue_security_event(&mut self, kind: &'static str) {
        self.record_security_event(kind, None);
    }

    fn record_security_event(&mut self, kind: &str, tech_info: Option<&str>) {
        let timestamp = self.clock.now_utc();
        self.push_security_event(PendingSecurityEvent {
            kind: kind.to_owned(),
            timestamp,
            tech_info: tech_info.map(tech_info_text),
            id: 0,
            in_flight: false,
        });
    }

    fn push_security_event(&mut self, mut event: PendingSecurityEvent) {
        self.link.security_event_ids += 1;
        event.id = self.link.security_event_ids;
        let outbox = &mut self.link.security_outbox;
        if outbox.len() >= OUTBOX_CAP {
            outbox.remove(0);
        }
        outbox.push(event);
        self.mark_dirty();
    }

    /// The events restored from the state file go first, before anything raised in this run.
    pub(super) fn restore_security_events(&mut self, events: Vec<PendingSecurityEvent>) {
        let raised = std::mem::take(&mut self.link.security_outbox);
        let skip = events.len().saturating_sub(OUTBOX_CAP);
        for event in events.into_iter().skip(skip).chain(raised) {
            self.push_security_event(event);
        }
    }

    /// The outbox as the state file keeps it.
    pub(super) fn persist_security_events(&self) -> Vec<PendingSecurityEvent> {
        self.link.security_outbox.clone()
    }

    /// Events not answered yet.
    pub(super) fn pending_security_event_count(&self) -> u32 {
        u32::try_from(self.link.security_outbox.len()).unwrap_or(u32::MAX)
    }

    /// Sends every waiting event that is not in flight. Called when the registration was
    /// accepted.
    pub(super) fn flush_security_events(&mut self) {
        let due: Vec<PendingSecurityEvent> = self
            .link
            .security_outbox
            .iter_mut()
            .filter(|event| !event.in_flight)
            .map(|event| {
                event.in_flight = true;
                event.clone()
            })
            .collect();
        for event in due {
            let id = event.id;
            let request = SecurityEventNotificationRequest {
                kind: event.kind.clone(),
                timestamp: event.timestamp,
                tech_info: event.tech_info.clone(),
                custom_data: None,
            };
            self.call::<SecurityEventNotification>(
                Origin2::Station,
                &request,
                move |actor, result| match result {
                    Ok(_) => actor.remove_security_event(id),
                    Err(
                        CallError::Closed { .. }
                        | CallError::NotConnected
                        | CallError::NotRegistered { .. },
                    ) => {
                        if let Some(event) =
                            actor.link.security_outbox.iter_mut().find(|e| e.id == id)
                        {
                            event.in_flight = false;
                        }
                    }
                    Err(error) => {
                        actor.log(
                            LogLevel::Warn,
                            format!(
                                "SecurityEventNotification {} not delivered: {error}",
                                event.kind
                            ),
                        );
                        actor.remove_security_event(id);
                    }
                },
            );
        }
    }

    fn remove_security_event(&mut self, id: u64) {
        let before = self.link.security_outbox.len();
        self.link.security_outbox.retain(|event| event.id != id);
        if self.link.security_outbox.len() != before {
            self.mark_dirty();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tech_info_is_cut_and_printable() {
        let long = "é".repeat(300);
        assert_eq!(tech_info_text(&long).chars().count(), 255);
        assert_eq!(tech_info_text("a\u{1b}b"), "a b");
    }

    #[test]
    fn the_runtime_fields_stay_out_of_the_file() {
        let event = PendingSecurityEvent {
            kind: "StartupOfTheDevice".to_owned(),
            timestamp: DateTime::UNIX_EPOCH,
            tech_info: None,
            id: 7,
            in_flight: true,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "StartupOfTheDevice", "timestamp": "1970-01-01T00:00:00Z"})
        );
        let back: PendingSecurityEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back.id, 0);
        assert!(!back.in_flight);
    }
}
