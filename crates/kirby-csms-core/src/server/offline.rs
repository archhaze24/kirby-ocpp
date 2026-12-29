//! A temporary outage for a single station. The registry lock orders the close, the
//! handshakes and the optional first CALL on the next connection.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout, timeout_at};

use super::{
    CallRequest, CallSlots, CallTarget, ConnectedSession, CsmsError, CsmsHandle, Frame, Inner,
    MAX_CALL_TIMEOUT, QueuedCall, SessionCmd, State,
};

/// Keeps one station offline until dropped or consumed by a reconnect operation.
///
/// Dropping the hold allows new connections immediately. Dropping a reconnect future
/// cancels a first CALL that has yet to be sent. Forgetting the station invalidates the hold.
#[derive(Debug)]
#[must_use = "dropping the hold allows the station to reconnect"]
pub struct OfflineHold {
    handle: CsmsHandle,
    station: String,
    generation: u64,
}

pub(super) struct Outage {
    /// The closed session identifies this outage even if the station is forgotten and returns.
    generation: u64,
    closed: Option<oneshot::Sender<()>>,
    resume: Option<Resume>,
    probe: Option<Probe>,
}

/// Delays observed at the listener for one forced reconnection.
#[derive(Debug)]
pub struct ReconnectTiming {
    /// The new connection, on the same station ID and subprotocol.
    pub session: ConnectedSession,
    /// From sending the close to the first matching WebSocket upgrade request.
    pub first: Duration,
    /// From the deliberate HTTP 503 to the successful attempt, when requested.
    pub retry: Option<Duration>,
}

struct Probe {
    refuse_first: bool,
    start: Option<Instant>,
    refused: Option<Instant>,
    accepted: Option<Instant>,
    done: oneshot::Sender<ReconnectTiming>,
}

impl Probe {
    fn attempt(&mut self, now: Instant) -> Result<(), &'static str> {
        if self.start.is_none() || self.accepted.is_some() {
            return Err("temporary outage");
        }
        if self.refuse_first && self.refused.is_none() {
            self.refused = Some(now);
            return Err("temporary outage");
        }
        self.accepted = Some(now);
        Ok(())
    }

    fn finish(self, session: ConnectedSession) {
        if let (Some(start), Some(accepted)) = (self.start, self.accepted) {
            let _ = self.done.send(ReconnectTiming {
                session,
                first: self
                    .refused
                    .unwrap_or(accepted)
                    .saturating_duration_since(start),
                retry: self
                    .refused
                    .map(|time| accepted.saturating_duration_since(time)),
            });
        }
    }
}

struct Resume {
    connected: oneshot::Sender<ConnectedSession>,
    first: Option<CallRequest>,
}

impl CsmsHandle {
    /// Closes a connected station and refuses its reconnect attempts with HTTP 503.
    /// Returns once the server has closed the old session, preserving the station's state
    /// and history. The timeout bounds the close. Cancellation lifts the refusal.
    pub async fn hold_offline(
        &self,
        station: &str,
        wait: Duration,
    ) -> Result<OfflineHold, CsmsError> {
        let (closed, receiver) = oneshot::channel();
        let hold = self.begin_outage(station, None, Some(closed), None)?;
        let wait = wait.min(MAX_CALL_TIMEOUT);
        timeout(wait, receiver)
            .await
            .map_err(|_| hold.timed_out("disconnect", wait))?
            .map_err(|_| CsmsError::NotConnected {
                station: station.to_owned(),
            })?;
        Ok(hold)
    }

    /// Close this connection and time the station's return. With `refuse_first`,
    /// answer the first matching upgrade with HTTP 503 and time the next attempt
    /// as well. Cancellation or timeout lifts the refusal.
    ///
    /// # Errors
    /// The connection changed, the station was forgotten or it did not return
    /// within `wait` (capped at 24 hours).
    pub async fn measure_reconnect(
        &self,
        session: &ConnectedSession,
        refuse_first: bool,
        wait: Duration,
    ) -> Result<ReconnectTiming, CsmsError> {
        let (done, receiver) = oneshot::channel();
        let probe = Probe {
            refuse_first,
            start: None,
            refused: None,
            accepted: None,
            done,
        };
        let hold = self.begin_outage(session.station(), Some(session), None, Some(probe))?;
        let wait = wait.min(MAX_CALL_TIMEOUT);
        timeout(wait, receiver)
            .await
            .map_err(|_| hold.timed_out("reconnect", wait))?
            .map_err(|_| CsmsError::NotConnected {
                station: session.station().to_owned(),
            })
    }

    fn begin_outage(
        &self,
        station: &str,
        expected: Option<&ConnectedSession>,
        closed: Option<oneshot::Sender<()>>,
        probe: Option<Probe>,
    ) -> Result<OfflineHold, CsmsError> {
        let unavailable = || CsmsError::NotConnected {
            station: station.to_owned(),
        };
        let generation = {
            let mut state = self.inner.lock();
            let rec = state
                .stations
                .get_mut(station)
                .ok_or_else(|| CsmsError::UnknownStation {
                    station: station.to_owned(),
                })?;
            if rec.migration.is_some()
                || expected.is_some_and(|token| self.session_token(rec).as_ref() != Some(token))
            {
                return Err(unavailable());
            }
            let session = rec
                .session
                .as_mut()
                .filter(|s| !s.closing)
                .ok_or_else(unavailable)?;
            session
                .tx
                .send(SessionCmd::Close {
                    code: 1001,
                    reason: "temporary outage",
                })
                .map_err(|_| unavailable())?;
            session.closing = true;
            rec.outage = Some(Box::new(Outage {
                generation: session.id,
                closed,
                resume: None,
                probe,
            }));
            session.id
        };
        Ok(OfflineHold {
            handle: self.clone(),
            station: station.to_owned(),
            generation,
        })
    }
}

impl OfflineHold {
    /// The station for which this hold was created.
    pub fn station(&self) -> &str {
        &self.station
    }

    /// Accepts the station again on its previous subprotocol and waits for its new session.
    pub async fn reconnect(self, wait: Duration) -> Result<ConnectedSession, CsmsError> {
        let wait = wait.min(MAX_CALL_TIMEOUT);
        self.resume(None, Instant::now() + wait, wait).await
    }

    /// Accepts the station again on its previous subprotocol and sends the first CALL before
    /// answering any queued station messages. Reconnect and reply share one deadline,
    /// capped at 24 hours. If the deadline expires while waiting for the connection,
    /// this returns [`CsmsError::ConnectionTimeout`]. If it expires while waiting for the
    /// reply, this returns [`CsmsError::Timeout`], as with [`CsmsHandle::call_timeout`].
    pub async fn reconnect_call(
        self,
        action: &str,
        payload: Value,
        wait: Duration,
    ) -> Result<Frame, CsmsError> {
        self.handle
            .call_inner(
                self.station(),
                action,
                payload,
                wait,
                CallTarget::Reconnect(&self),
            )
            .await
    }

    pub(super) async fn resume(
        &self,
        first: Option<CallRequest>,
        deadline: Instant,
        wait: Duration,
    ) -> Result<ConnectedSession, CsmsError> {
        let unavailable = || CsmsError::NotConnected {
            station: self.station.clone(),
        };
        let (connected, receiver) = oneshot::channel();
        {
            let mut state = self.handle.inner.lock();
            let outage = state
                .stations
                .get_mut(&self.station)
                .and_then(|rec| rec.outage.as_deref_mut())
                .filter(|outage| outage.generation == self.generation)
                .ok_or_else(unavailable)?;
            outage.resume = Some(Resume { connected, first });
        }
        timeout_at(deadline, receiver)
            .await
            .map_err(|_| self.timed_out("reconnect", wait))?
            .map_err(|_| unavailable())
    }

    fn timed_out(&self, operation: &'static str, wait: Duration) -> CsmsError {
        CsmsError::ConnectionTimeout {
            station: self.station.clone(),
            operation,
            timeout: wait,
        }
    }
}

impl Drop for OfflineHold {
    fn drop(&mut self) {
        let mut state = self.handle.inner.lock();
        if let Some(rec) = state.stations.get_mut(&self.station)
            && rec
                .outage
                .as_ref()
                .is_some_and(|o| o.generation == self.generation)
        {
            rec.outage = None;
        }
    }
}

/// Identifies the window in which a WebSocket handshake began. Only a scripted
/// reconnect changes the window for ordinary connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    Open(u64),
    Reconnect(u64),
}

/// Between accepting an upgrade and registering its session, abort a timing
/// measurement if the HTTP response cannot be delivered. A normal registration
/// consumes the outage. A newer measurement uses a different generation.
pub(super) struct PendingUpgrade<'a> {
    inner: &'a Inner,
    station: String,
    generation: u64,
}

impl<'a> PendingUpgrade<'a> {
    pub(super) fn new(inner: &'a Inner, station: &str, admission: Admission) -> Option<Self> {
        let Admission::Reconnect(generation) = admission else {
            return None;
        };
        Some(Self {
            inner,
            station: station.to_owned(),
            generation,
        })
    }
}

impl Drop for PendingUpgrade<'_> {
    fn drop(&mut self) {
        let mut state = self.inner.lock();
        if let Some(rec) = state.stations.get_mut(&self.station)
            && rec.outage.as_deref().is_some_and(|outage| {
                outage.generation == self.generation && outage.probe.is_some()
            })
        {
            rec.outage = None;
        }
    }
}

impl State {
    pub(super) fn closing(&mut self, id: &str, session: u64) {
        if let Some(probe) = self
            .stations
            .get_mut(id)
            .and_then(|rec| rec.outage.as_deref_mut())
            .filter(|outage| outage.generation == session)
            .and_then(|outage| outage.probe.as_mut())
        {
            probe.start = Some(Instant::now());
        }
    }

    /// Count only authenticated requests for the expected station and protocol.
    /// Registration rechecks admission without counting the same attempt twice.
    pub(super) fn admit_upgrade(
        &mut self,
        id: &str,
        protocol: Option<&str>,
        limit: usize,
    ) -> Result<Admission, &'static str> {
        let admission = self.admission(id, protocol, limit)?;
        if let Some(probe) = self
            .stations
            .get_mut(id)
            .and_then(|rec| rec.outage.as_deref_mut())
            .and_then(|outage| outage.probe.as_mut())
        {
            probe.attempt(Instant::now())?;
        }
        Ok(admission)
    }

    /// A handshake that predates the outage cannot take the place of the requested reconnect.
    pub(super) fn admission(
        &self,
        id: &str,
        protocol: Option<&str>,
        limit: usize,
    ) -> Result<Admission, &'static str> {
        let Some(rec) = self.stations.get(id) else {
            return if self.stations.len() >= limit {
                Err("too many stations")
            } else {
                Ok(Admission::Open(0))
            };
        };
        let Some(outage) = &rec.outage else {
            return Ok(Admission::Open(rec.last_reconnect));
        };
        if outage.resume.is_none() && outage.probe.is_none() {
            return Err("temporary outage");
        }
        if protocol != rec.info.subprotocol.as_deref() {
            return Err("reconnect with the previous subprotocol");
        }
        Ok(Admission::Reconnect(outage.generation))
    }
}

impl Outage {
    pub(super) fn disconnected(&mut self) {
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(());
        }
    }

    pub(super) fn connected(
        self,
        inner: &Arc<Inner>,
        id: &str,
        protocol: Option<String>,
        generation: u64,
        slots: &Arc<CallSlots>,
    ) -> Option<QueuedCall> {
        let token = ConnectedSession {
            station: id.to_owned(),
            protocol,
            generation,
            server: Arc::downgrade(inner),
        };
        if let Some(probe) = self.probe {
            probe.finish(token);
            return None;
        }
        let resume = self.resume?;
        resume.connected.send(token).ok()?;
        let request = resume.first?;
        let Some(slot) = slots.reserve() else {
            let _ = request.reply.send(Err(CsmsError::QueueFull {
                station: id.to_owned(),
            }));
            return None;
        };
        Some(QueuedCall {
            request,
            _slot: slot,
        })
    }
}
