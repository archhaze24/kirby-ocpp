//! One in-memory Basic Auth change on a disposable loopback listener (A01).
//! The session commits the new key before the station can reconnect. No
//! connection may use both credentials, even when the station is forgotten.

use std::sync::{Arc, Weak};
use std::time::Duration;

use kirby_ocpp_core::ocpp::{Frame, Protocol};
use serde_json::{Value, json};

use super::{CallTarget, ConnectedSession, CsmsHandle, Inner, SecurityProfile};
use crate::auth::constant_time_eq;
use crate::config::SecurityPolicy;

/// Result of an accepted Basic Auth password update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordChange {
    Accepted,
    RebootRequired,
}

/// Only the caller holds the proposed key until the acceptance commits.
/// Cancelling the request before the reply releases the reservation.
#[derive(Default)]
pub(super) struct Rotation {
    pending: Weak<SecurityPolicy>,
    active: Option<Arc<SecurityPolicy>>,
}

impl Rotation {
    pub(super) fn active_for(&self, id: &str) -> Option<&Arc<SecurityPolicy>> {
        self.active
            .as_ref()
            .filter(|policy| policy.keys.contains_key(id))
    }

    fn reserve(&mut self, policy: &Arc<SecurityPolicy>) -> Result<(), &'static str> {
        if self.active.is_some() || self.pending.upgrade().is_some() {
            return Err("use a fresh listener for each password change");
        }
        self.pending = Arc::downgrade(policy);
        Ok(())
    }
}

fn accepted(payload: &Value) -> Option<PasswordChange> {
    let [result] = payload.get("setVariableResult")?.as_array()?.as_slice() else {
        return None;
    };
    let component = result.get("component")?;
    let variable = result.get("variable")?;
    if component.get("name")? != "SecurityCtrlr"
        || component.get("instance").is_some()
        || component.get("evse").is_some()
        || variable.get("name")? != "BasicAuthPassword"
        || variable.get("instance").is_some()
        || result
            .get("attributeType")
            .is_some_and(|kind| kind != "Actual")
    {
        return None;
    }
    match result.get("attributeStatus")?.as_str()? {
        "Accepted" => Some(PasswordChange::Accepted),
        "RebootRequired" => Some(PasswordChange::RebootRequired),
        _ => None,
    }
}

impl Inner {
    pub(super) fn commit_password(
        &self,
        id: &str,
        session: u64,
        protocol: Protocol,
        policy: &Weak<SecurityPolicy>,
        frame: &Frame,
    ) {
        let Frame::CallResult { payload, .. } = frame else {
            return;
        };
        if accepted(payload).is_none()
            || self
                .schemas
                .schemas_for(protocol)
                .is_none_or(|schemas| schemas.validate_response("SetVariables", payload).is_err())
        {
            return;
        }
        let mut state = self.lock();
        if state
            .stations
            .get(id)
            .and_then(|rec| rec.session.as_ref())
            .is_some_and(|link| link.id == session && !link.closing)
            && state.rotation.pending.ptr_eq(policy)
            && let Some(policy) = policy.upgrade()
            && policy.keys.contains_key(id)
        {
            state.rotation.active = Some(policy);
        }
    }
}

impl CsmsHandle {
    /// Set a disposable station's Basic Auth password and use only the replacement
    /// on this listener for that ID once the station accepts it. The listener must
    /// be on loopback with profile 1 or 2, no relay and secret logging off.
    /// The listener keeps the replacement in memory until shutdown. Use a fresh
    /// listener for the next update. A timeout can leave the station using the new key.
    ///
    /// # Errors
    /// The preconditions failed, the connection changed, or the station did not
    /// return a valid acceptance for this update.
    pub async fn rotate_basic_password(
        &self,
        session: &ConnectedSession,
        password: &str,
        timeout: Duration,
    ) -> Result<PasswordChange, &'static str> {
        let policy = self.prepare_password(session, password)?;
        let payload = json!({"setVariableData": [{
            "component":{"name":"SecurityCtrlr"},
            "variable":{"name":"BasicAuthPassword"},
            "attributeValue":password
        }]});
        let response = self
            .call_inner(
                session.station(),
                "SetVariables",
                payload,
                timeout,
                CallTarget::Password(session, &policy),
            )
            .await
            .map_err(|_| "password update failed before a valid reply arrived")?;
        let Frame::CallResult { payload, .. } = response else {
            return Err("the station returned a CALLERROR for the password update");
        };
        let status =
            accepted(&payload).ok_or("the station did not accept the BasicAuthPassword update")?;
        if !self
            .inner
            .lock()
            .rotation
            .active_for(session.station())
            .is_some_and(|key| Arc::ptr_eq(key, &policy))
        {
            return Err(
                "invalid password update response or the connection changed before acceptance",
            );
        }
        Ok(status)
    }

    fn prepare_password(
        &self,
        session: &ConnectedSession,
        password: &str,
    ) -> Result<Arc<SecurityPolicy>, &'static str> {
        let profile = self.security_profile();
        if !matches!(
            profile,
            SecurityProfile::BasicAuth | SecurityProfile::BasicAuthTls
        ) || !self.is_direct_loopback(session)
            || self.show_secrets()
        {
            return Err(
                "password updates require a loopback listener on profile 1 or 2, no proxy and secret logging off",
            );
        }
        if !matches!(
            session.protocol_kind(),
            Some(Protocol::V201 | Protocol::V21)
        ) || !Weak::ptr_eq(&session.server, &Arc::downgrade(&self.inner))
        {
            return Err("password updates require an OCPP 2.x session on this server");
        }
        let old = self
            .inner
            .config
            .security
            .key_for(session.station())
            .ok_or("no station key configured")?;
        if !kirby_ocpp_core::ocpp::v2::is_basic_auth_password(password)
            || password.len() > 40
            || constant_time_eq(old.as_bytes(), password.as_bytes())
        {
            return Err("use a different OCPP Basic Auth password of 16 to 40 characters");
        }
        let mut state = self.inner.lock();
        if !state
            .stations
            .get(session.station())
            .and_then(|rec| rec.session.as_ref())
            .is_some_and(|link| {
                link.id == session.generation && link.accepted_boot && !link.closing
            })
        {
            return Err("wait for a boot on the current loopback connection");
        }
        let policy = Arc::new(SecurityPolicy {
            profile,
            keys: [(session.station().to_owned(), password.to_owned())].into(),
            default_key: None,
        });
        state.rotation.reserve(&policy)?;
        Ok(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{Admission, CallSlots, Peer, RegisterError, tests::register};
    use crate::{CsmsConfig, CsmsServer, SubprotocolPolicy};
    use tokio::time::timeout;

    fn password() -> String {
        uuid::Uuid::new_v4().simple().to_string()
    }

    async fn server(protocol: Protocol) -> CsmsHandle {
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.subprotocol = SubprotocolPolicy::Require(protocol.token().to_owned());
        config.security.profile = SecurityProfile::BasicAuth;
        config.security.default_key = Some(password());
        let csms = timeout(Duration::from_secs(5), CsmsServer::start(config))
            .await
            .unwrap()
            .unwrap();
        register(&csms.inner, protocol.token());
        csms
    }

    #[tokio::test]
    async fn rotation_requires_a_booted_loopback_peer_and_one_pending_request() {
        let csms = server(Protocol::V201).await;
        let session = csms.connected_session("CP").unwrap();
        let replacement = password();
        assert!(csms.prepare_password(&session, &replacement).is_err());
        {
            let mut state = csms.inner.lock();
            let rec = state.stations.get_mut("CP").unwrap();
            rec.session.as_mut().unwrap().accepted_boot = true;
            rec.info.remote_addr = Some("192.0.2.1:1000".parse().unwrap());
        }
        assert!(csms.prepare_password(&session, &replacement).is_err());
        csms.inner
            .lock()
            .stations
            .get_mut("CP")
            .unwrap()
            .info
            .remote_addr = Some("[::1]:1000".parse().unwrap());
        let policy = csms.prepare_password(&session, &replacement).unwrap();
        assert!(!format!("{policy:?}").contains(&replacement));
        assert!(csms.prepare_password(&session, &replacement).is_err());
        drop(policy);
        assert!(csms.prepare_password(&session, &replacement).is_ok());
    }

    #[tokio::test]
    async fn rotation_commits_only_an_exact_acceptance_on_the_original_session() {
        for (protocol, status) in [
            (Protocol::V201, "Accepted"),
            (Protocol::V21, "RebootRequired"),
        ] {
            let csms = server(protocol).await;
            let session = csms.connected_session("CP").unwrap();
            csms.inner
                .lock()
                .stations
                .get_mut("CP")
                .unwrap()
                .session
                .as_mut()
                .unwrap()
                .accepted_boot = true;
            let policy = csms.prepare_password(&session, &password()).unwrap();
            let success = json!({"setVariableResult":[{
                "component":{"name":"SecurityCtrlr"}, "variable":{"name":"BasicAuthPassword"},
                "attributeStatus":status
            }]});
            let commit = |id, reply: Value| {
                csms.inner.commit_password(
                    "CP",
                    id,
                    protocol,
                    &Arc::downgrade(&policy),
                    &Frame::call_result("change", reply),
                );
                csms.inner.lock().rotation.active_for("CP").is_some()
            };
            for (path, value) in [
                (
                    "/setVariableResult/0/component/name",
                    json!("NetworkConfiguration"),
                ),
                (
                    "/setVariableResult/0/variable/name",
                    json!("SecurityProfile"),
                ),
                ("/setVariableResult/0/attributeStatus", json!("Rejected")),
            ] {
                let mut other = success.clone();
                *other.pointer_mut(path).unwrap() = value;
                assert!(!commit(session.generation, other));
            }
            let mut malformed = success.clone();
            malformed["setVariableResult"][0]["attributeStatusInfo"] = json!(false);
            assert!(!commit(session.generation, malformed));
            assert!(!commit(session.generation + 1, success.clone()));
            assert!(commit(session.generation, success));
            assert!(csms.inner.lock().rotation.active_for("other").is_none());
            assert!(csms.prepare_password(&session, &password()).is_err());
            // A handshake that began before acceptance must not replace the connection.
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let late = csms.inner.register(
                "CP",
                Peer::new("127.0.0.1:2".parse().unwrap(), None),
                Some(protocol.token().to_owned()),
                Admission::Open(0),
                tx,
                Arc::new(CallSlots::default()),
            );
            assert!(matches!(late, Err(RegisterError::Unavailable(_))));
            assert_eq!(csms.connected_session("CP").unwrap().id(), session.id());
        }
    }
}
