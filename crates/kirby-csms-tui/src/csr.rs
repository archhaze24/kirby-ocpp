//! What the UI saw of each station's last `SignCertificate`: how the server answered it and
//! whether a `CertificateSigned` or a refusal of the signing CA followed. The Station pane
//! reads it to tell a CSR that nothing will sign (no signing CA) from one being signed.
//!
//! The record follows the live frames and events, not the station log, so a log that rolled
//! over or was reloaded from a short history does not change it.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use kirby_csms_core::Direction as CsmsDir;
use kirby_csms_core::Frame;

/// How long an accepted CSR waits for the signing CA before it counts as not signed.
const SIGNING_GRACE_SECS: i64 = 3;
/// Longest refusal reason kept (it may quote the CSR's Common Name).
const MAX_REASON_CHARS: usize = 160;

/// The last `SignCertificate` of one station.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Track {
    /// The message id of the CALL, to find its answer.
    call_id: String,
    /// When it arrived (the clock of the UI).
    at: DateTime<Utc>,
    /// `Some(true)` once answered with `Accepted`, `Some(false)` once answered otherwise.
    accepted: Option<bool>,
    /// A `CertificateSigned` went to the station since.
    signed: bool,
    /// The signing CA refused it (sanitized and cut).
    refused: Option<String>,
    /// The CSR before it was still not signed when this one came: no grace again.
    repeat: bool,
}

impl Track {
    fn unsigned(&self, now: DateTime<Utc>) -> bool {
        if self.signed || self.refused.is_some() || self.accepted == Some(false) {
            return false;
        }
        self.repeat
            || (self.accepted == Some(true)
                && now - self.at >= Duration::seconds(SIGNING_GRACE_SECS))
    }
}

/// What the Station pane says about a station's CSR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsrNote {
    /// Accepted, and no `CertificateSigned` followed: nothing signs it on this server.
    Unsigned,
    /// The signing CA refused it, for this reason (sanitized).
    Refused(String),
}

/// The CSR record of every station that sent one, by station id.
#[derive(Debug, Clone, Default)]
pub struct CsrTracker {
    stations: HashMap<String, Track>,
}

impl CsrTracker {
    /// Follows one live frame of `station`, seen at `now`.
    pub fn frame(&mut self, station: &str, direction: CsmsDir, frame: &Frame, now: DateTime<Utc>) {
        match (direction, frame) {
            (CsmsDir::In, Frame::Call { id, action, .. }) if action == "SignCertificate" => {
                let repeat = self.stations.get(station).is_some_and(|t| t.unsigned(now));
                self.stations.insert(
                    station.to_owned(),
                    Track {
                        call_id: id.clone(),
                        at: now,
                        accepted: None,
                        signed: false,
                        refused: None,
                        repeat,
                    },
                );
            }
            (CsmsDir::Out, Frame::CallResult { id, payload }) => {
                if let Some(t) = self.answered(station, id) {
                    let status = payload.get("status").and_then(serde_json::Value::as_str);
                    t.accepted = Some(status == Some("Accepted"));
                }
            }
            (CsmsDir::Out, Frame::CallError { id, .. }) => {
                if let Some(t) = self.answered(station, id) {
                    t.accepted = Some(false);
                }
            }
            (CsmsDir::Out, Frame::Call { action, .. }) if action == "CertificateSigned" => {
                if let Some(t) = self.stations.get_mut(station) {
                    t.signed = true;
                }
            }
            _ => {}
        }
    }

    /// The signing CA refused the last CSR of `station` (`reason` is station data).
    pub fn refused(&mut self, station: &str, reason: &str) {
        if let Some(t) = self.stations.get_mut(station) {
            let clean = kirby_ocpp_tui::text::sanitize(reason);
            t.refused = Some(clean.chars().take(MAX_REASON_CHARS).collect());
        }
    }

    /// Forgets a station that left the registry.
    pub fn forget(&mut self, station: &str) {
        self.stations.remove(station);
    }

    /// What the Station pane says about the last CSR of `station` at `now`, if anything.
    pub fn note(&self, station: &str, now: DateTime<Utc>) -> Option<CsrNote> {
        let t = self.stations.get(station)?;
        if let Some(reason) = &t.refused {
            return Some(CsrNote::Refused(reason.clone()));
        }
        t.unsigned(now).then_some(CsrNote::Unsigned)
    }

    fn answered(&mut self, station: &str, id: &str) -> Option<&mut Track> {
        self.stations
            .get_mut(station)
            .filter(|t| t.call_id == id && t.accepted.is_none())
    }
}
