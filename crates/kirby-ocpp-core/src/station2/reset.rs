//! `Reset` of the station or one EVSE.
//!
//! The `ResetDelay` timer runs after the `ResetResponse` is queued. Each EVSE can have
//! its own pending reset. Resetting one EVSE keeps the station online and leaves the other
//! EVSEs running. A station reset moves through these [`ResetPhase`]s:
//!
//! 1. `Immediate` ends every transaction with trigger `ResetCommand` and reason
//!    `ImmediateReset` (B12.FR.04). `OnIdle` waits for the last transaction to end
//!    (B12.FR.03). `ImmediateAndResume` suspends energy transfer (B13.FR.04/20).
//!    When persistence is enabled, the suspension write finishes before delivery and reboot.
//! 2. The transaction events get until the call timeout to reach the CSMS; after that they stay
//!    queued and are sent after the reboot (B12.FR.05). Without a registered link there is
//!    nothing to wait for.
//! 3. `Rebooting`: the link is closed and opened again, and the next `BootNotification`
//!    carries `RemoteReset`, or `ScheduledReset` when the reset was answered `Scheduled`
//!    (TC_B_21_CS, TC_B_22_CS). `ImmediateAndResume` keeps its plan until the boot is
//!    accepted and the transactions resume. The station reports `ResetOrReboot` after an
//!    accepted boot (A04.FR.01).

use std::collections::BTreeMap;
use std::time::Duration;

use super::actor::{Station2Actor, TimerKey2};
use super::types::TxId2;
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{BootReason, ResetKind, ResetStatus, TriggerReason};
use crate::ocpp::v2::types::{ChargingState, StopReason};
use crate::platform::time;
use crate::station::LogLevel;
use crate::store::ResetResumeIntent;

/// How often a reset checks whether its events have left the queue.
const DELIVERY_POLL: Duration = Duration::from_millis(50);

/// A reset that is waiting for its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetPlan {
    pub kind: ResetKind,
    pub phase: ResetPhase,
    /// The reason the next `BootNotification` carries.
    pub reason: BootReason,
    /// The transaction identity and charging state to restore for each affected EVSE.
    pub(super) charging_before_reset: BTreeMap<u32, ResetResumeIntent>,
}

impl ResetPlan {
    pub(super) fn resumes_transaction(&self, evse: u32, id: &TxId2, prepared: bool) -> bool {
        self.kind == ResetKind::ImmediateAndResume
            && ((!prepared && self.phase == ResetPhase::PreparingTransactions)
                || self
                    .charging_before_reset
                    .get(&evse)
                    .is_some_and(|intent| &intent.transaction_id == id))
    }
}

/// Where a reset stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetPhase {
    /// `OnIdle`: transactions end normally first.
    WaitingForIdle,
    /// Prepare the transactions and wait for their events to reach the CSMS.
    PreparingTransactions,
    /// The link is closed and the station boots again.
    Rebooting,
}

impl Station2Actor {
    /// Starts a reset and returns the status for the `ResetResponse`. Only registers the plan
    /// and arms the timer; the work happens when the timer fires, after the response.
    pub(super) fn start_reset(&mut self, kind: ResetKind, evse: Option<u32>) -> ResetStatus {
        if kind == ResetKind::ImmediateAndResume
            && (self.protocol() != Protocol::V21 || self.tx_resumption_timeout() == 0)
        {
            return ResetStatus::Rejected;
        }
        if let Some(id) = evse {
            return self.start_evse_reset(id, kind);
        }
        if let Some(plan) = &self.reset {
            let mid_reboot = plan.phase == ResetPhase::Rebooting
                && (plan.kind == ResetKind::ImmediateAndResume
                    || (self.state.registration.is_none() && self.link.wanted));
            if mid_reboot {
                return ResetStatus::Accepted;
            }
            // A finished or superseded plan is replaced below; one in progress is joined.
            if plan.phase == ResetPhase::PreparingTransactions {
                return ResetStatus::Accepted;
            }
        }
        let busy = self.any_active_tx();
        let kind = if kind == ResetKind::ImmediateAndResume && !busy {
            ResetKind::Immediate
        } else {
            kind
        };
        let phase = match kind {
            ResetKind::OnIdle => ResetPhase::WaitingForIdle,
            ResetKind::Immediate | ResetKind::ImmediateAndResume => {
                ResetPhase::PreparingTransactions
            }
        };
        // A reset answered `Scheduled` runs later on its own: its boot is a `ScheduledReset`.
        let scheduled = kind == ResetKind::OnIdle && busy;
        self.reset = Some(ResetPlan {
            kind,
            phase,
            reason: if scheduled {
                BootReason::ScheduledReset
            } else {
                BootReason::RemoteReset
            },
            charging_before_reset: BTreeMap::new(),
        });
        self.auth.reset_deadline = None;
        self.auth.reset_prepared = false;
        self.timers.set(TimerKey2::ResetDelay, Duration::ZERO);
        if scheduled {
            ResetStatus::Scheduled
        } else {
            ResetStatus::Accepted
        }
    }

    /// B11.FR.08 to FR.10, B12.FR.07 to FR.09. An immediate reset can supersede an
    /// `OnIdle` request for the same EVSE. A station reboot already underway takes priority.
    fn start_evse_reset(&mut self, evse: u32, kind: ResetKind) -> ResetStatus {
        if !self.config.hardware.evse_reset
            || self.evse(evse).is_none()
            || self
                .reset
                .as_ref()
                .is_some_and(|plan| plan.phase != ResetPhase::WaitingForIdle)
        {
            return ResetStatus::Rejected;
        }
        if self
            .evse_resets
            .get(&evse)
            .is_some_and(|pending| *pending != ResetKind::OnIdle && *pending != kind)
        {
            return ResetStatus::Rejected;
        }
        let busy = self.active_tx(evse).is_some();
        // The queue must keep both ResetCommand and TxResumed, even on repeated requests.
        if kind == ResetKind::ImmediateAndResume && busy && self.queue_full() {
            return ResetStatus::Rejected;
        }
        self.evse_resets.insert(evse, kind);
        if kind == ResetKind::OnIdle && busy {
            return ResetStatus::Scheduled;
        }
        self.timers.set(TimerKey2::ResetDelay, Duration::ZERO);
        ResetStatus::Accepted
    }

    /// The simulated EVSE restart takes one actor turn. Keep the physical connection,
    /// reservations and availability flags. A token waiting for an EV expires on reset.
    fn reset_ready_evses(&mut self) {
        for (evse, kind) in std::mem::take(&mut self.evse_resets) {
            if self.active_tx(evse).is_some() {
                match kind {
                    ResetKind::OnIdle => {
                        self.evse_resets.insert(evse, kind);
                        continue;
                    }
                    ResetKind::Immediate => self.end_for_reset(evse),
                    // B13.FR.10 to FR.14. Persist both events with the resumed state.
                    ResetKind::ImmediateAndResume => self.checkpoint_reset(|actor| {
                        if let Some(intent) = actor.suspend_for_reset(evse) {
                            actor.resume_after_reset(evse, intent);
                        }
                    }),
                }
            }
            self.reset_evse_authorization(evse);
            self.log(LogLevel::Info, format!("EVSE {evse} reset finished"));
        }
    }

    fn reset_evse_authorization(&mut self, evse: u32) {
        self.cancel_remote_authorization(evse);
        if self.drop_pending_authorization(evse) {
            self.timers.cancel(&TimerKey2::EvConnectTimeout(evse));
            self.reservation_release_claim(evse);
        }
    }

    /// Only authorizations attached to running transactions can survive a restart.
    pub(super) fn reset_station_authorizations(&mut self) {
        self.cancel_master_pass();
        for evse in 1..=self.config.connector_count {
            self.reset_evse_authorization(evse);
        }
    }

    /// A token queued before reboot must not run as an offline presentation afterward.
    pub(super) fn reject_commands_from_previous_boot(&mut self) {
        for deferred in self.deferrals.take_stale(self.link.generation) {
            let _ = deferred.reply.send(Err(StationError::NotConnected));
        }
    }

    /// The reset delay elapsed.
    pub(super) fn on_reset_timer(&mut self) {
        self.reset_ready_evses();
        let Some(plan) = &self.reset else {
            return;
        };
        match plan.phase {
            ResetPhase::WaitingForIdle => {
                if self.any_active_tx() {
                    // `reset_on_transaction_ended` wakes the plan up again.
                    return;
                }
                self.set_reset_phase(ResetPhase::PreparingTransactions);
                self.wait_for_delivery();
            }
            ResetPhase::PreparingTransactions => {
                match plan.kind {
                    ResetKind::Immediate if !self.auth.reset_prepared => {
                        self.end_all_transactions();
                    }
                    ResetKind::ImmediateAndResume if !self.auth.reset_prepared => {
                        self.checkpoint_reset(Self::suspend_all_transactions);
                    }
                    ResetKind::OnIdle if self.any_active_tx() => {
                        // A transaction started after the plan became ready: wait for it too.
                        self.set_reset_phase(ResetPhase::WaitingForIdle);
                        // The next delivery wait starts from its own deadline.
                        self.auth.reset_deadline = None;
                        return;
                    }
                    _ => {}
                }
                self.wait_for_delivery();
            }
            // The link completes the reboot.
            ResetPhase::Rebooting => {}
        }
    }

    /// A transaction ended on `evse`; an `OnIdle` reset may proceed now. Never reboots
    /// itself: the transaction engine calls this while it is still ending transactions.
    pub(super) fn reset_on_transaction_ended(&mut self, evse: u32) {
        let waiting = self
            .reset
            .as_ref()
            .is_some_and(|plan| plan.phase == ResetPhase::WaitingForIdle);
        if self.evse_resets.contains_key(&evse) || (waiting && !self.any_active_tx()) {
            self.timers.set(TimerKey2::ResetDelay, Duration::ZERO);
        }
    }

    fn set_reset_phase(&mut self, phase: ResetPhase) {
        if let Some(plan) = &mut self.reset {
            plan.phase = phase;
        }
    }

    fn any_active_tx(&self) -> bool {
        self.evses.iter().any(|e| self.active_tx(e.id).is_some())
    }

    /// Ends every running transaction for an `Immediate` reset (B12.FR.04).
    fn end_all_transactions(&mut self) {
        self.auth.reset_prepared = true;
        for evse in self.active_tx_evses() {
            self.end_for_reset(evse);
        }
    }

    fn end_for_reset(&mut self, evse: u32) {
        if let Err(error) = self.end_transaction(
            evse,
            StopReason::ImmediateReset,
            TriggerReason::ResetCommand,
        ) {
            self.log(
                LogLevel::Warn,
                format!("reset: the transaction on EVSE {evse} could not be ended: {error}"),
            );
        }
    }

    /// B13: suspends energy and reports the reset without ending the transactions.
    fn suspend_all_transactions(&mut self) {
        self.auth.reset_prepared = true;
        let mut previous = BTreeMap::new();
        for evse in self.active_tx_evses() {
            if let Some(intent) = self.suspend_for_reset(evse) {
                // B13.FR.20: only a station reboot releases detachable cables.
                self.unlock_cable(evse);
                previous.insert(evse, intent);
            }
        }
        if let Some(plan) = &mut self.reset {
            plan.charging_before_reset = previous;
        }
    }

    fn suspend_for_reset(&mut self, evse: u32) -> Option<ResetResumeIntent> {
        let tx = self.active_tx(evse)?;
        let state = tx.charging_state;
        let intent = ResetResumeIntent {
            transaction_id: tx.id.clone(),
            charging_state_before_reset: self
                .reset
                .as_ref()
                .and_then(|plan| plan.charging_before_reset.get(&evse))
                .filter(|intent| intent.transaction_id == tx.id)
                .map_or(state, |intent| intent.charging_state_before_reset),
        };
        let suspended = if state == ChargingState::Charging {
            ChargingState::SuspendedEvse
        } else {
            state
        };
        self.tx_reset_update(evse, suspended, TriggerReason::ResetCommand);
        Some(intent)
    }

    fn resume_after_reset(&mut self, evse: u32, intent: ResetResumeIntent) {
        let id = intent.transaction_id;
        if self
            .active_tx(evse)
            .is_some_and(|tx| tx.id == id && tx.time_limit_reached(self.clock.now_utc()))
        {
            self.check_tx_limits(evse);
        }
        // B13.FR.22: secure the socket before evaluating the power path. The
        // driver may have ended the authorization during the reboot.
        if self
            .active_tx(evse)
            .is_some_and(|tx| tx.id == id && tx.authorized)
        {
            self.lock_cable(evse);
        }
        if let Some(tx) = self.active_tx(evse).filter(|tx| tx.id == id) {
            let state = self.resumed_charging_state(tx, intent.charging_state_before_reset);
            self.tx_reset_update(evse, state, TriggerReason::TxResumed);
        }
    }

    /// B13: resumes the transactions once the CSMS accepts the reboot's boot.
    pub(super) fn finish_reset_resume(&mut self) {
        if !self.reset.as_ref().is_some_and(|plan| {
            plan.phase == ResetPhase::Rebooting && plan.kind == ResetKind::ImmediateAndResume
        }) {
            return;
        }
        let Some(plan) = self.reset.take() else {
            return;
        };
        self.checkpoint_reset(|actor| {
            for (evse, intent) in plan.charging_before_reset {
                actor.resume_after_reset(evse, intent);
            }
        });
        // Sent by the boot sequence after the queued transaction events.
        self.queue_security_event("ResetOrReboot");
        self.log(LogLevel::Info, "reset finished".to_owned());
    }

    /// Reboots once the queued events were delivered, the delivery deadline passed, or
    /// nothing can be delivered at all.
    fn wait_for_delivery(&mut self) {
        if self.persistence.reset_checkpoint_pending() {
            // The write completion resumes the reset and starts the delivery deadline.
            return;
        }
        let timeout = self.message_timeout();
        let deadline = *self
            .auth
            .reset_deadline
            .get_or_insert_with(|| time::now() + timeout);
        let can_deliver = self.link.conn.is_some() && self.registration_accepted();
        if can_deliver && self.queue_has_messages_for(None) {
            if time::now() < deadline {
                self.timers.set(TimerKey2::ResetDelay, DELIVERY_POLL);
                return;
            }
            self.log(
                LogLevel::Warn,
                "reset: events are still queued after the call timeout; they follow the reboot"
                    .to_owned(),
            );
        }
        self.reboot();
    }

    /// The simulated reboot: persisted state stays, the link and everything volatile restarts.
    fn reboot(&mut self) {
        // A station reboot resets every EVSE, including those waiting for idle.
        self.evse_resets.clear();
        self.set_reset_phase(ResetPhase::Rebooting);
        self.auth.reset_deadline = None;
        // Even an OnIdle reset must reject an unanswered Authorize as the link closes.
        self.auth.reset_prepared = true;
        self.reset_station_authorizations();
        self.sc_reboot();
        self.log(LogLevel::Info, "rebooting".to_owned());
        if self
            .reset
            .as_ref()
            .is_none_or(|plan| plan.kind != ResetKind::ImmediateAndResume)
        {
            self.flush_now();
        }
        self.reconnect_for_reset();
        self.reject_commands_from_previous_boot();
        self.auth.reset_prepared = false;
        // With the old link gone, what this queues goes out after the new boot.
        self.battery_swap_after_reboot();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::{broadcast, mpsc, oneshot};
    use tokio::time::Instant;

    use super::*;
    use crate::clock::ManualClock;
    use crate::config::StationConfig;
    use crate::ocpp::Protocol;
    use crate::ocpp::v2::types::IdTokenType;
    use crate::station2::snapshot::SocketCable;
    use crate::station2::types::IdTokenRef;

    fn actor(protocol: Protocol, detachable_cable: bool) -> Station2Actor {
        let mut config = StationConfig::new("ws://127.0.0.1:1")
            .with_connectors(2)
            .without_persistence();
        config.protocol = protocol;
        config.hardware.detachable_cable = detachable_cable;
        let (_commands, receiver) = mpsc::channel(4);
        let (events, _) = broadcast::channel(64);
        Station2Actor::new(
            config,
            Arc::new(ManualClock::new(chrono::Utc::now())),
            receiver,
            events,
            None,
        )
        .0
    }

    fn charge(a: &mut Station2Actor, evse: u32) {
        let (reply, _answer) = oneshot::channel();
        a.cmd_plug_in(evse, reply);
        a.on_authorized(
            evse,
            IdTokenRef::new(format!("TAG-{evse}"), IdTokenType::Local),
            None,
            TriggerReason::Authorized,
        )
        .expect("authorized");
        assert_eq!(
            a.active_tx(evse).unwrap().charging_state,
            ChargingState::Charging
        );
    }

    #[tokio::test]
    async fn station_reset_discards_a_token_waiting_for_a_call_slot() {
        let mut a = actor(Protocol::V21, false);
        let (connection, mut queued) = crate::ws::Connection::test_queue_channel();
        a.link.conn = Some(connection);
        let (reply, mut answer) = oneshot::channel();
        a.dispatch(
            crate::Command2::PresentToken {
                evse: Some(1),
                id_token: "PENDING".to_owned(),
                token_type: IdTokenType::Central,
            },
            reply,
            Some(crate::CommandTicket::new()),
        );
        assert!(matches!(queued(), Some(crate::ws::TestQueued::Slot(_))));
        assert_eq!(
            a.start_reset(ResetKind::OnIdle, None),
            ResetStatus::Accepted
        );
        a.on_reset_timer();
        a.redispatch_stale();
        assert!(a.authorized_token(1).is_none());
        assert!(matches!(
            answer.try_recv(),
            Ok(Err(StationError::NotConnected))
        ));
    }

    #[tokio::test]
    async fn an_on_idle_plan_that_falls_back_forgets_the_delivery_deadline() {
        let mut a = actor(Protocol::V201, false);
        charge(&mut a, 1);
        a.reset = Some(ResetPlan {
            kind: ResetKind::OnIdle,
            phase: ResetPhase::PreparingTransactions,
            reason: BootReason::RemoteReset,
            charging_before_reset: BTreeMap::new(),
        });
        // The deadline of an earlier delivery wait has passed long ago.
        a.auth.reset_deadline = Some(Instant::now());
        a.on_reset_timer();
        assert_eq!(
            a.reset.as_ref().map(|plan| plan.phase),
            Some(ResetPhase::WaitingForIdle)
        );
        assert!(a.auth.reset_deadline.is_none(), "a stale deadline is kept");
    }

    #[tokio::test]
    async fn repeated_evse_resets_cannot_overfill_the_transaction_queue() {
        let mut a = actor(Protocol::V21, false);
        a.config.hardware.evse_reset = true;
        a.set_queue_cap(3);
        charge(&mut a, 1);
        for _ in 0..10 {
            if a.start_evse_reset(1, ResetKind::ImmediateAndResume) == ResetStatus::Accepted {
                a.on_reset_timer();
            }
        }
        assert!(a.queue_full());
        assert!(a.queued_events().len() <= 6);
        assert_eq!(
            a.start_evse_reset(1, ResetKind::ImmediateAndResume),
            ResetStatus::Rejected
        );
    }

    #[tokio::test]
    async fn station_reset_checks_ev_readiness_again_before_resuming() {
        let mut a = actor(Protocol::V21, false);
        charge(&mut a, 1);
        let intent = a.suspend_for_reset(1).unwrap();
        a.set_ev_ready(1, false).unwrap();
        a.resume_after_reset(1, intent);
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::SuspendedEv
        );
        a.set_ev_ready(1, true).unwrap();
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::Charging
        );
    }

    #[tokio::test]
    async fn station_reset_unlocks_the_cables_and_resumes_energy_only_after_relocking() {
        let mut a = actor(Protocol::V21, true);
        for evse in [1, 2] {
            charge(&mut a, evse);
            assert_eq!(
                a.evse(evse).unwrap().connectors[0].socket_cable,
                Some(SocketCable::Locked)
            );
        }
        a.reset = Some(ResetPlan {
            kind: ResetKind::ImmediateAndResume,
            phase: ResetPhase::PreparingTransactions,
            reason: BootReason::RemoteReset,
            charging_before_reset: BTreeMap::new(),
        });
        a.suspend_all_transactions();
        for evse in [1, 2] {
            assert_eq!(
                a.evse(evse).unwrap().connectors[0].socket_cable,
                Some(SocketCable::Unlocked)
            );
        }
        // The second plug moved while the station was rebooting.
        a.evse_mut(2).unwrap().connectors[0].socket_cable = Some(SocketCable::Loose);
        a.set_reset_phase(ResetPhase::Rebooting);
        a.finish_reset_resume();
        assert_eq!(
            a.evse(1).unwrap().connectors[0].socket_cable,
            Some(SocketCable::Locked)
        );
        assert_eq!(
            a.active_tx(1).unwrap().charging_state,
            ChargingState::Charging
        );
        assert!(a.lock_problem(2));
        assert_eq!(
            a.active_tx(2).unwrap().charging_state,
            ChargingState::SuspendedEvse
        );
    }
}
