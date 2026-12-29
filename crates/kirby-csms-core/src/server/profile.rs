//! Follow a profile change between two paths of the same loopback TLS listener.

use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::{Instant, timeout};

use super::{ConnectedSession, CsmsHandle, Protocol, SecurityProfile, State};

mod stream;
pub(super) use stream::UpgradeStream;

/// Expected sequence of authenticated profile 2 WebSocket attempts after a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileRoute {
    /// Accept the first attempt at the alternate endpoint.
    Migrate,
    /// Drop two attempts at the alternate endpoint, then accept the original endpoint.
    Fallback,
    /// Refuse each endpoint once and time the return to the alternate endpoint.
    Cycle { minimum: Duration },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    Primary,
    Alternate,
    Other,
}

impl Endpoint {
    /// Keep the route only. No path, query or authorization data enters the registry.
    pub(super) fn of(path: &str) -> Self {
        match path.rsplit_once('/').map(|(prefix, _)| prefix) {
            Some("/ocpp") => Self::Primary,
            Some("/ocpp-alternate") => Self::Alternate,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Accept,
    Refuse,
    Silent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Silent,
    Invalid,
    /// Record the HTTP reply only if this watch is still active after the write.
    Cycle(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Start,
    DroppedOnce,
    DroppedTwice,
    RefusingFirst,
    RefusedFirst(Instant),
    RefusingSecond,
    Waiting(Instant),
    Admitted,
}

impl Stage {
    fn attempt(
        &mut self,
        mode: ProfileRoute,
        endpoint: Endpoint,
        now: Instant,
    ) -> Result<Decision, &'static str> {
        use Decision::{Accept, Refuse, Silent};
        use Endpoint::{Alternate, Primary};
        use ProfileRoute::{Cycle, Fallback, Migrate};
        let (next, answer) = match (*self, mode, endpoint) {
            (Self::Start, Migrate, Alternate) | (Self::DroppedTwice, Fallback, Primary) => {
                (Self::Admitted, Accept)
            }
            (Self::Start, Fallback, Alternate) => (Self::DroppedOnce, Silent),
            (Self::DroppedOnce, Fallback, Alternate) => (Self::DroppedTwice, Silent),
            (Self::Start, Cycle { .. }, Alternate) => (Self::RefusingFirst, Refuse),
            (Self::RefusedFirst(at), Cycle { .. }, Primary) if now >= at => {
                (Self::RefusingSecond, Refuse)
            }
            (Self::Waiting(at), Cycle { minimum }, Alternate) => {
                if now.saturating_duration_since(at) < minimum {
                    return Err(
                        "station returned before RetryBackOffWaitMinimum after both profiles failed",
                    );
                }
                (Self::Admitted, Accept)
            }
            _ => {
                return Err("the station tried the wrong network profile or made an extra attempt");
            }
        };
        *self = next;
        Ok(answer)
    }

    fn refusal_sent(&mut self, at: Instant) {
        *self = match *self {
            Self::RefusingFirst => Self::RefusedFirst(at),
            Self::RefusingSecond => Self::Waiting(at),
            other => other,
        };
    }
}

type Completion = Result<(u64, u64), &'static str>;

pub(super) struct Tracker {
    stamp: u64,
    route: ProfileRoute,
    protocol: Protocol,
    first_at: Option<u64>,
    stage: Stage,
    done: oneshot::Sender<Completion>,
}

impl Tracker {
    pub(super) fn registered(self, stamp: Option<u64>, generation: u64) {
        let result = match self.first_at {
            Some(seq) if stamp == Some(self.stamp) && self.stage == Stage::Admitted => {
                Ok((generation, seq))
            }
            _ => Err("an unrelated upgrade replaced the station during the profile check"),
        };
        let _ = self.done.send(result);
    }
}

/// A single profile transition. Dropping it restores normal admission immediately.
#[must_use = "dropping the watch cancels the profile check"]
#[derive(Debug)]
pub struct ProfileWatch {
    handle: CsmsHandle,
    station: String,
    stamp: u64,
    result: oneshot::Receiver<Completion>,
}

impl Drop for ProfileWatch {
    fn drop(&mut self) {
        let mut state = self.handle.inner.lock();
        if let Some(rec) = state.stations.get_mut(&self.station)
            && rec
                .migration
                .as_ref()
                .is_some_and(|watch| watch.stamp == self.stamp)
        {
            rec.migration = None;
        }
    }
}

impl ProfileWatch {
    /// The second test endpoint, including its path prefix but no station ID.
    #[must_use]
    pub fn alternate_url(&self) -> String {
        format!("{}/ocpp-alternate", self.handle.url())
    }

    /// Wait for the accepted connection. The first attempt must follow the reply
    /// to Reset in the CSMS frame history.
    ///
    /// # Errors
    /// The station connected out of order, used the wrong endpoint, failed to
    /// return by the deadline or has already changed connections again.
    pub async fn wait(
        mut self,
        reset_reply_seq: u64,
        wait: Duration,
    ) -> Result<ConnectedSession, &'static str> {
        let (generation, first_at) = timeout(wait.min(super::MAX_CALL_TIMEOUT), &mut self.result)
            .await
            .map_err(|_| "timed out waiting for the network profile change")?
            .map_err(|_| "station forgotten during the profile change")??;
        if first_at < reset_reply_seq {
            return Err("the station reconnected before it answered Reset");
        }
        self.handle
            .connected_session(&self.station)
            .filter(|s| s.generation == generation)
            .ok_or("the profile connection closed or was replaced")
    }
}

impl CsmsHandle {
    /// Observe one network profile change on a disposable profile 2 listener.
    /// The original URL must end in `/ocpp` before the station ID.
    ///
    /// # Errors
    /// Requires a direct loopback connection with an accepted OCPP 2.x boot.
    /// Refuses a concurrent profile test or an offline hold for the same ID.
    pub fn watch_profile_switch(
        &self,
        session: &ConnectedSession,
        route: ProfileRoute,
    ) -> Result<ProfileWatch, &'static str> {
        if self.security_profile() != SecurityProfile::BasicAuthTls
            || self.show_secrets()
            || !self.is_direct_loopback(session)
        {
            return Err("use a direct loopback listener on profile 2 with secret logging off");
        }
        if matches!(route, ProfileRoute::Cycle { minimum } if minimum.is_zero()) {
            return Err("the retry minimum must be positive");
        }
        let protocol = session
            .protocol_kind()
            .filter(|p| *p != Protocol::V16)
            .ok_or("profile changes require OCPP 2.x")?;
        let mut state = self.inner.lock();
        state.next_profile_watch = state.next_profile_watch.wrapping_add(1);
        let stamp = state.next_profile_watch;
        let rec = state
            .stations
            .get_mut(session.station())
            .ok_or("station disconnected")?;
        if !rec.session.as_ref().is_some_and(|link| {
            link.id == session.generation
                && link.accepted_boot
                && !link.closing
                && link.endpoint == Endpoint::Primary
        }) {
            return Err("start with an accepted boot at /ocpp on the original connection");
        }
        if rec.outage.is_some() || rec.migration.is_some() {
            return Err("another connection check is active for this station");
        }
        let (done, result) = oneshot::channel();
        rec.migration = Some(Box::new(Tracker {
            stamp,
            route,
            protocol,
            first_at: None,
            stage: Stage::Start,
            done,
        }));
        Ok(ProfileWatch {
            handle: self.clone(),
            station: session.station.clone(),
            stamp,
            result,
        })
    }
}

impl State {
    /// Called after authentication, including when the listener rejects the version.
    pub(super) fn profile_attempt(
        &mut self,
        id: &str,
        protocol: Option<&str>,
        endpoint: Endpoint,
        at: Instant,
    ) -> Result<Option<u64>, Refusal> {
        let Some(rec) = self.stations.get_mut(id) else {
            return Ok(None);
        };
        let Some(mut obs) = rec.migration.take() else {
            return Ok(None);
        };
        obs.first_at.get_or_insert(self.frame_seq);
        let outcome = if protocol == Some(obs.protocol.token()) {
            obs.stage.attempt(obs.route, endpoint, at)
        } else {
            Err("the network profile changed the OCPP version")
        };
        match outcome {
            Ok(answer) => {
                let stamp = obs.stamp;
                rec.migration = Some(obs);
                match answer {
                    Decision::Accept => Ok(Some(stamp)),
                    Decision::Refuse => Err(Refusal::Cycle(stamp)),
                    Decision::Silent => Err(Refusal::Silent),
                }
            }
            Err(reason) => {
                let _ = obs.done.send(Err(reason));
                Err(Refusal::Invalid)
            }
        }
    }

    pub(super) fn finish_profile_refusal(
        &mut self,
        id: &str,
        stamp: u64,
        sent_at: Option<Instant>,
    ) {
        let Some(rec) = self.stations.get_mut(id) else {
            return;
        };
        let Some(mut obs) = rec.migration.take_if(|obs| obs.stamp == stamp) else {
            return;
        };
        if let Some(at) = sent_at {
            obs.stage.refusal_sent(at);
            rec.migration = Some(obs);
        } else {
            let _ = obs.done.send(Err("could not send the HTTP 503 refusal"));
        }
    }
}

#[cfg(test)]
mod tests;
