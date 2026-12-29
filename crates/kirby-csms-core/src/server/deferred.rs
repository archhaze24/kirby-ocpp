//! Hold a session's accepted signing requests for a delayed reply.

use chrono::Utc;
use serde_json::Value;

use super::{ConnectedSession, CsmsHandle, SignOptions, SignRequest, State};
use crate::signing::MAX_CSR_LEN;

/// A delayed batch is small even with inbound schema validation off.
pub const MAX_DEFERRED_REQUESTS: usize = 8;

#[derive(Default)]
pub(super) struct Queue {
    requests: Vec<SignRequest>,
    overflow: bool,
}

impl Queue {
    fn push(&mut self, request: &SignRequest) {
        if self.requests.len() >= MAX_DEFERRED_REQUESTS
            || request.csr.len() > MAX_CSR_LEN
            || request
                .certificate_type
                .as_ref()
                .is_some_and(|kind| kind.len() > 64)
        {
            self.overflow = true;
        } else {
            self.requests.push(request.clone());
        }
    }
}

impl State {
    pub(super) fn defer_accepted(
        &mut self,
        id: &str,
        generation: u64,
        request: &SignRequest,
    ) -> bool {
        let queue = self
            .stations
            .get_mut(id)
            .and_then(|rec| rec.session.as_mut())
            .filter(|link| link.id == generation)
            .and_then(|link| link.deferred.as_mut());
        if let Some(queue) = queue {
            queue.push(request);
            return true;
        }
        false
    }
}

/// Keeps one connection's accepted CSRs pending instead of signing them immediately.
/// Drop it to discard the requests and resume automatic signing. A new connection
/// never inherits the queue.
#[derive(Debug)]
#[must_use = "dropping the hold resumes signing and discards the queued requests"]
pub struct DeferredSigning {
    session: Option<ConnectedSession>,
}

impl CsmsHandle {
    /// Start collecting signing requests on one active station connection.
    /// The CSMS still answers each SignCertificate normally.
    ///
    /// # Errors
    /// No signing CA, an inactive or unrecognized session, or an existing hold.
    pub fn defer_signing(&self, station: &str) -> Result<DeferredSigning, &'static str> {
        if !self.signs_certificates() {
            return Err("deferred signing needs a signing CA");
        }
        let mut state = self.inner.lock();
        let rec = state.stations.get_mut(station).ok_or("unknown station")?;
        let session = self.session_token(rec).ok_or("station is disconnected")?;
        if session.protocol_kind().is_none() {
            return Err("deferred signing needs a negotiated OCPP version");
        }
        let link = rec
            .session
            .as_mut()
            .filter(|link| !link.closing)
            .ok_or("station is disconnecting")?;
        if link.deferred.is_some() {
            return Err("signing is already deferred for this station");
        }
        link.deferred = Some(Box::default());
        Ok(DeferredSigning {
            session: Some(session),
        })
    }
}

impl DeferredSigning {
    fn take(&mut self) -> Option<(ConnectedSession, Box<Queue>)> {
        let session = self.session.take()?;
        let inner = session.server.upgrade()?;
        let mut state = inner.lock();
        let link = state
            .stations
            .get_mut(session.station())?
            .session
            .as_mut()?;
        if link.id != session.generation {
            return None;
        }
        let queue = link.deferred.take()?;
        (!link.closing).then_some((session, queue))
    }

    /// Resume automatic signing and prepare one CertificateSigned payload per accepted
    /// request in receipt order. The returned session identifies the original connection.
    /// Nothing is sent to the station.
    ///
    /// # Errors
    /// A disconnected session, a batch other than the requested size (1 to
    /// [`MAX_DEFERRED_REQUESTS`]), an oversized request or a refused signature.
    pub fn issue(mut self, count: usize) -> Result<(ConnectedSession, Vec<Value>), String> {
        let (session, queue) = self.take().ok_or("the deferred signing session ended")?;
        if !(1..=MAX_DEFERRED_REQUESTS).contains(&count) || queue.overflow {
            return Err("invalid or oversized signing batch".to_owned());
        }
        if count != queue.requests.len() {
            return Err(format!(
                "expected {count} accepted signing requests, received {}",
                queue.requests.len()
            ));
        }
        let inner = session.server.upgrade().ok_or("the CSMS shut down")?;
        let ca = inner
            .config
            .signing_ca
            .as_ref()
            .ok_or("missing signing CA")?;
        let protocol = session.protocol_kind().ok_or("missing OCPP version")?;
        let mut payloads = Vec::with_capacity(count);
        for request in queue.requests {
            let chain = ca.chain_for(
                session.station(),
                protocol,
                &request,
                SignOptions::default(),
                Utc::now(),
            )?;
            payloads.push(request.certificate_signed(protocol, chain));
        }
        Ok((session, payloads))
    }
}

impl Drop for DeferredSigning {
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_requests_and_batches_invalidate_the_whole_queue() {
        let mut request = SignRequest {
            csr: "test".into(),
            certificate_type: None,
            request_id: Some(1),
        };
        let mut queue = Queue::default();
        for _ in 0..MAX_DEFERRED_REQUESTS {
            queue.push(&request);
        }
        assert!(!queue.overflow);
        queue.push(&request);
        assert!(queue.overflow);
        assert_eq!(queue.requests.len(), MAX_DEFERRED_REQUESTS);
        for field in [true, false] {
            let mut queue = Queue::default();
            request.csr = if field {
                "x".repeat(MAX_CSR_LEN + 1)
            } else {
                "test".into()
            };
            request.certificate_type = (!field).then(|| "x".repeat(65));
            queue.push(&request);
            assert!(queue.overflow);
            assert_eq!(queue.requests.len(), 0);
        }
    }
}
