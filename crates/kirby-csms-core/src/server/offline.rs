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
                closed: Some(closed),
                resume: None,
            }));
            session.id
        };
        let hold = OfflineHold {
            handle: self.clone(),
            station: station.to_owned(),
            generation,
        };
        let wait = wait.min(MAX_CALL_TIMEOUT);
        timeout(wait, receiver)
            .await
            .map_err(|_| hold.timed_out("disconnect", wait))?
            .map_err(|_| unavailable())?;
        Ok(hold)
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

impl State {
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
        if outage.resume.is_none() {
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
        let resume = self.resume?;
        let token = ConnectedSession {
            station: id.to_owned(),
            protocol,
            generation,
            server: Arc::downgrade(inner),
        };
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
