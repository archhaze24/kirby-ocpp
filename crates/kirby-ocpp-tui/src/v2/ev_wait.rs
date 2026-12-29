//! EV connection countdowns come from the authorization held by each EVSE.

use std::time::Instant;

use chrono::Utc;
use kirby_ocpp_core::station2::Snapshot2;

use super::app::App2;
use crate::app::NoticeLevel;
use crate::text::{sanitize, truncate};

/// Characters of the idToken shown in a wait.
const TOKEN_CHARS: usize = 24;

/// An authorization at an EVSE that waits for the EV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvWait {
    pub evse: u32,
    /// What it is, e.g. `remote start #7 for RTAG21`.
    pub what: String,
    /// When the station drops the authorization, if the timeout is known.
    pub until: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct EvWaits {
    pub waits: Vec<EvWait>,
}

impl EvWaits {
    pub fn from_snapshot(snapshot: &Snapshot2, now: Instant) -> Self {
        let utc = Utc::now();
        let waits = snapshot
            .evses
            .iter()
            .filter_map(|evse| {
                let auth = evse.pending_authorization.as_ref()?;
                if snapshot.powered_off || evse.connectors.iter().any(|c| c.ev_connected || c.fault)
                {
                    return None;
                }
                let token = truncate(&sanitize(&auth.id_token), TOKEN_CHARS);
                let what = match auth.remote_start_id {
                    Some(id) => format!("remote start #{id} for {token}"),
                    None => format!("token {token}"),
                };
                let until = auth.expires_at.and_then(|deadline| {
                    now.checked_add((deadline - utc).to_std().unwrap_or_default())
                });
                Some(EvWait {
                    evse: evse.id,
                    what,
                    until,
                })
            })
            .collect();
        Self { waits }
    }

    pub fn at(&self, evse: u32) -> Option<&EvWait> {
        self.waits.iter().find(|w| w.evse == evse)
    }
}

/// Seconds left of `wait` at `now`, if its timeout is known.
pub fn seconds_left(wait: &EvWait, now: Instant) -> Option<u64> {
    wait.until.map(|until| {
        let remaining = until.saturating_duration_since(now);
        remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
    })
}

/// The text of a wait in the EVSE details and the status line.
pub fn wait_text(wait: &EvWait, now: Instant) -> String {
    match seconds_left(wait, now) {
        Some(s) => format!("waiting for the EV: {} ({s} s left)", wait.what),
        None => format!("waiting for the EV: {}", wait.what),
    }
}

/// A later snapshot may remove a wait with no matching call or log message.
pub fn refresh(app: &mut App2) {
    let next = EvWaits::from_snapshot(&app.snapshot, app.now);
    if let Some(wait) = next
        .waits
        .iter()
        .find(|w| app.ev_waits.at(w.evse).is_none_or(|old| old.what != w.what))
    {
        let hint = if wait.evse == app.evse {
            "Press 2 then p to plug in.".to_owned()
        } else {
            format!("Press 2, select EVSE {} with [ ], then press p.", wait.evse)
        };
        app.notify(
            NoticeLevel::Info,
            format!(
                "{} accepted on EVSE {}, waiting for the EV. {hint}",
                wait.what, wait.evse
            ),
        );
    }
    app.ev_waits = next;
}
