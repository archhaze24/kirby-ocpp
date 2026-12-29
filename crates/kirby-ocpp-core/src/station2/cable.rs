//! A Type 2 socket holds the station end of the cable independently of the EV.

use super::actor::Station2Actor;
use super::device_model::PLUG_LOCK;
use super::evse::Connector;
use super::snapshot::SocketCable;
use super::types::IdTokenRef;
use crate::error::StationError;
use crate::ocpp::v2::messages::{EventTrigger, TriggerReason};
use crate::ocpp::v2::types::{ChargingState, Evse};

impl Connector {
    pub(super) fn occupied(&self) -> bool {
        self.ev_connected || !matches!(self.socket_cable, None | Some(SocketCable::Empty))
    }
}

impl Station2Actor {
    fn socket(&self, evse: u32) -> Option<&Connector> {
        self.evse(evse)?
            .connectors
            .first()
            .filter(|c| c.socket_cable.is_some())
    }

    fn set_socket(&mut self, evse: u32, state: SocketCable) {
        let Some(c) = self.evse_mut(evse).and_then(|e| e.connectors.first_mut()) else {
            return;
        };
        let was_failed = c.socket_cable == Some(SocketCable::LockFailed);
        c.socket_cable = Some(state);
        if state != SocketCable::Locked {
            c.retained_by = None;
        }
        let failed = state == SocketCable::LockFailed;
        if failed != was_failed
            && let Ok(id) = i32::try_from(evse)
        {
            self.notify_problem(
                PLUG_LOCK,
                Some(Evse {
                    id,
                    connector_id: Some(1),
                    custom_data: None,
                }),
                EventTrigger::Delta,
                failed,
                None,
            );
        }
        self.sync_evse_snapshot();
    }

    pub(super) fn lock_problem(&self, evse: u32) -> bool {
        self.socket(evse)
            .is_some_and(|c| c.socket_cable == Some(SocketCable::LockFailed))
    }

    /// G05: the plug must lock before the station offers energy.
    pub(super) fn lock_cable(&mut self, evse: u32) -> bool {
        match self.socket(evse).and_then(|c| c.socket_cable) {
            Some(SocketCable::Loose | SocketCable::LockFailed) => {
                self.set_socket(evse, SocketCable::LockFailed);
                false
            }
            Some(SocketCable::Unlocked) => {
                self.set_socket(evse, SocketCable::Locked);
                true
            }
            Some(SocketCable::Empty) => false,
            _ => true,
        }
    }

    pub(super) fn cable_secured(&self, evse: u32) -> bool {
        self.socket(evse)
            .is_none_or(|c| c.socket_cable == Some(SocketCable::Locked))
    }

    pub(super) fn remote_unlock_cable(&mut self, evse: u32) {
        if self.socket(evse).is_none() {
            return;
        }
        // C15 permits limited charging even after the CSMS rejects a token.
        if self
            .active_tx(evse)
            .is_some_and(|tx| tx.charging_state == ChargingState::Charging)
        {
            self.set_charging_state_internal(
                evse,
                ChargingState::SuspendedEvse,
                TriggerReason::ChargingStateChanged,
            );
        }
        if self.drop_pending_authorization(evse) {
            self.timers
                .cancel(&super::actor::TimerKey2::EvConnectTimeout(evse));
            self.reservation_release_claim(evse);
        }
        self.unlock_cable(evse);
    }

    pub(super) fn unlock_cable(&mut self, evse: u32) {
        if self
            .socket(evse)
            .is_some_and(|c| c.socket_cable == Some(SocketCable::Locked))
        {
            self.set_socket(evse, SocketCable::Unlocked);
        }
    }

    /// E09.FR.03 and E10.FR.01: keep the original token even if the transaction ends.
    pub(super) fn retain_cable(&mut self, evse: u32) {
        let Some(token) = self.authorized_token(evse).cloned() else {
            return;
        };
        if let Some(c) = self.evse_mut(evse).and_then(|e| e.connectors.first_mut())
            && c.socket_cable == Some(SocketCable::Locked)
        {
            c.retained_by = Some(token);
        }
    }

    pub(super) fn retained_cable(&self, evse: u32) -> Option<&IdTokenRef> {
        self.socket(evse)?.retained_by.as_ref()
    }

    pub(super) fn present_unlock_token(&mut self, evse: Option<u32>, token: &IdTokenRef) -> bool {
        let Some(id) = self.evses.iter().map(|e| e.id).find(|&id| {
            evse.is_none_or(|target| target == id)
                && self.retained_cable(id) == Some(token)
                && self.authorized_token(id).is_none()
        }) else {
            return false;
        };
        self.unlock_cable(id);
        true
    }

    pub(super) fn plug_loose(&mut self, evse: u32) -> Result<(), StationError> {
        self.require_socket(evse)?;
        if self.socket(evse).is_some_and(Connector::occupied) {
            return Err(cable_error(
                evse,
                "remove the cable before inserting a loose plug",
            ));
        }
        self.plug(evse, true)?;
        self.set_socket(evse, SocketCable::Loose);
        self.on_ev_connected(evse);
        Ok(())
    }

    pub(super) fn unplug_station(&mut self, evse: u32) -> Result<(), StationError> {
        let socket = self.require_socket(evse)?;
        match socket.socket_cable {
            Some(SocketCable::Locked) => return Err(cable_error(evse, "the cable is locked")),
            Some(SocketCable::Empty) => return Err(cable_error(evse, "the socket is empty")),
            _ => {}
        }
        let connected = socket.ev_connected;
        if connected {
            self.plug(evse, false)?;
            self.on_ev_disconnected(evse);
        }
        self.set_socket(evse, SocketCable::Empty);
        self.after_model_change();
        Ok(())
    }

    fn require_socket(&self, evse: u32) -> Result<&Connector, StationError> {
        if self.evse(evse).is_none() {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        }
        self.socket(evse)
            .ok_or_else(|| cable_error(evse, "a socket requires --detachable-cable"))
    }
}

fn cable_error(evse: u32, reason: &str) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: format!("EVSE {evse}: {reason}"),
    }
}
