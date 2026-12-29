//! Bounded delivery of component Problem changes, including changes while offline.

use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};

use super::actor::Station2Actor;
use super::types::Origin2;
use crate::error::CallError;
use crate::ocpp::action::Action;
use crate::ocpp::v2::messages::{
    EventData, EventNotificationKind, EventTrigger, NotifyEvent, NotifyEventRequest,
};
use crate::ocpp::v2::types::{Component, Evse, Variable};

const MIN_PROBLEM_OUTBOX_LIMIT: usize = 32;
pub(super) static NEXT_EVENT_ID: AtomicU64 = AtomicU64::new(1);

// Each request in this outbox is built locally with one Problem event.
fn event(request: &NotifyEventRequest) -> &EventData {
    &request.event_data[0]
}

impl Station2Actor {
    pub(super) fn notify_problem(
        &mut self,
        component: &str,
        evse: Option<Evse>,
        trigger: EventTrigger,
        problem: bool,
        reason: Option<&str>,
    ) {
        let request = self.problem_request(component, evse, trigger, problem, reason);
        self.enqueue_problem(request);
        self.flush_problems();
    }

    fn problem_request(
        &self,
        component: &str,
        evse: Option<Evse>,
        trigger: EventTrigger,
        problem: bool,
        reason: Option<&str>,
    ) -> NotifyEventRequest {
        let event_id = NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed);
        let now = self.clock.now_utc();
        NotifyEventRequest {
            generated_at: now,
            seq_no: 0,
            tbc: None,
            event_data: vec![EventData {
                event_id,
                timestamp: now,
                trigger,
                actual_value: problem.to_string(),
                event_notification_type: EventNotificationKind::HardWiredNotification,
                component: Component {
                    name: component.to_owned(),
                    evse,
                    instance: None,
                    custom_data: None,
                },
                variable: Variable {
                    name: "Problem".to_owned(),
                    instance: None,
                    custom_data: None,
                },
                cause: None,
                tech_code: reason.map(str::to_owned),
                tech_info: None,
                cleared: None,
                transaction_id: None,
                variable_monitoring_id: None,
                severity: None,
                custom_data: None,
            }],
            custom_data: None,
        }
    }

    /// Only a simulated power interruption gives both timestamps. A process restart
    /// or a remote reset does not imply a fault in the electrical supply.
    pub(super) fn queue_power_interruption(&mut self, interrupted: DateTime<Utc>) {
        let restored = self.clock.now_utc();
        for evse in self.active_tx_evses() {
            let Some(tx) = self.active_tx(evse) else {
                continue;
            };
            if self
                .reset
                .as_ref()
                .is_some_and(|plan| plan.resumes_transaction(evse, &tx.id, true))
            {
                continue;
            }
            let id = tx.id.0.clone();
            for (problem, timestamp) in [(true, interrupted), (false, restored)] {
                let mut request = self.problem_request(
                    "ElectricalFeed",
                    None,
                    EventTrigger::Delta,
                    problem,
                    None,
                );
                let data = &mut request.event_data[0];
                data.timestamp = timestamp;
                data.transaction_id = Some(id.clone());
                data.severity = Some(3);
                self.enqueue_problem(request);
            }
        }
    }

    pub(super) fn power_events_pending(&self) -> bool {
        self.problems
            .iter()
            .any(|request| event(request).transaction_id.is_some())
    }

    fn enqueue_problem(&mut self, request: NotifyEventRequest) {
        // One lock per EVSE and the station's tariff controller. Reserve two
        // extra entries per resumed transaction until both events have gone out.
        let limit = MIN_PROBLEM_OUTBOX_LIMIT.max(self.evses.len() + 1);
        let outbox = &mut self.problems;
        // A failed call can return after a newer change. Restore its original
        // position before deciding which changes have been superseded.
        let id = event(&request).event_id;
        let at = outbox.partition_point(|queued| event(queued).event_id < id);
        outbox.insert(at, request);
        if outbox.len() > limit
            && outbox
                .iter()
                .filter(|r| event(r).transaction_id.is_none())
                .count()
                > limit
        {
            let oldest_superseded = outbox.iter().enumerate().position(|(i, queued)| {
                event(queued).transaction_id.is_none()
                    && outbox
                        .range(i + 1..)
                        .any(|later| event(later).component == event(queued).component)
            });
            outbox.remove(oldest_superseded.unwrap_or(0));
        }
    }

    pub(super) fn flush_problems(&mut self) {
        if self.link.conn.is_none() || self.may_send(NotifyEvent::NAME, Origin2::Station).is_err() {
            return;
        }
        for request in std::mem::take(&mut self.problems) {
            let retry = request.clone();
            self.call::<NotifyEvent>(Origin2::Station, &request, move |actor, result| {
                if matches!(
                    result,
                    Err(CallError::Closed { .. }
                        | CallError::NotConnected
                        | CallError::NotRegistered { .. })
                ) {
                    actor.enqueue_problem(retry);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::Utc;
    use tokio::sync::{broadcast, mpsc};

    use super::*;
    use crate::clock::ManualClock;
    use crate::config::{MAX_EVSES_V201, StationConfig};
    use crate::ocpp::Protocol;
    use crate::station2::device_model::{PLUG_LOCK, TARIFF};

    fn offline(evses: u32) -> Station2Actor {
        let mut config = StationConfig::new("ws://127.0.0.1:1")
            .with_connectors(evses)
            .without_persistence();
        config.hardware.detachable_cable = true;
        config.protocol = Protocol::V21;
        let (_, commands) = mpsc::channel(4);
        let (events, _) = broadcast::channel(4);
        Station2Actor::new(
            config,
            Arc::new(ManualClock::new(Utc::now())),
            commands,
            events,
            None,
        )
        .0
    }

    fn fail_lock(station: &mut Station2Actor, evse: u32) {
        station.plug_loose(evse).unwrap();
        assert!(!station.lock_cable(evse));
    }

    #[tokio::test]
    async fn resumed_transactions_keep_both_power_events_when_lock_events_overflow() {
        let mut station = offline(MAX_EVSES_V201);
        for id in 1..=MAX_EVSES_V201 {
            for problem in [true, false] {
                let mut request = station.problem_request(
                    "ElectricalFeed",
                    None,
                    EventTrigger::Delta,
                    problem,
                    None,
                );
                request.event_data[0].transaction_id = Some(id.to_string());
                station.enqueue_problem(request);
            }
        }
        let retry = station.problems.pop_front().unwrap();
        for id in 1..=MAX_EVSES_V201 {
            fail_lock(&mut station, id);
            station.unplug_station(id).unwrap();
        }
        station.set_tariff_problem(Some("MissingTariff"));
        station.enqueue_problem(retry);
        assert!(station.power_events_pending());
        assert_eq!(station.problems.len(), 3 * station.evses.len() + 1);
        let mut events = station.problems.iter().map(event);
        for id in 1..=MAX_EVSES_V201 {
            for value in ["true", "false"] {
                let data = events.next().unwrap();
                assert_eq!(
                    data.transaction_id.as_deref(),
                    Some(id.to_string().as_str())
                );
                assert_eq!(data.actual_value, value);
            }
        }
        for id in 1..=MAX_EVSES_V201 {
            let data = events.next().unwrap();
            assert_eq!(
                data.component.evse.as_ref().unwrap().id,
                i32::try_from(id).unwrap()
            );
            assert_eq!(data.actual_value, "false");
        }
        assert_eq!(events.next().unwrap().component.name, TARIFF);
        assert!(events.next().is_none());
    }

    #[tokio::test]
    async fn repeated_failures_keep_unresolved_problems_on_other_components() {
        let mut station = offline(2);
        fail_lock(&mut station, 1);
        station.set_tariff_problem(Some("MissingTariff"));
        for _ in 0..MIN_PROBLEM_OUTBOX_LIMIT {
            fail_lock(&mut station, 2);
            station.unplug_station(2).unwrap();
        }

        assert_eq!(station.problems.len(), MIN_PROBLEM_OUTBOX_LIMIT);
        let mut events = station.problems.iter().map(event);
        let lock = events.next().unwrap();
        assert_eq!(lock.component.name, PLUG_LOCK);
        assert_eq!(lock.component.evse.as_ref().unwrap().id, 1);
        assert_eq!(lock.actual_value, "true");
        let tariff = events.next().unwrap();
        assert_eq!(tariff.component.name, TARIFF);
        assert_eq!(tariff.actual_value, "true");
        for (event, expected) in events.zip(["true", "false"].into_iter().cycle()) {
            assert_eq!(event.component.evse.as_ref().unwrap().id, 2);
            assert_eq!(event.actual_value, expected);
        }
    }

    #[tokio::test]
    async fn late_retry_keeps_the_newer_clear_and_a_report_for_every_evse() {
        let mut station = offline(MAX_EVSES_V201);
        fail_lock(&mut station, 1);
        let retry = station.problems.pop_front().unwrap();
        station.unplug_station(1).unwrap();
        for id in 2..=MAX_EVSES_V201 {
            fail_lock(&mut station, id);
        }
        station.set_tariff_problem(Some("MissingTariff"));
        station.enqueue_problem(retry);

        assert_eq!(station.problems.len(), station.evses.len() + 1);
        let mut events = station.problems.iter().map(event);
        for id in 1..=MAX_EVSES_V201 {
            let event = events.next().unwrap();
            assert_eq!(
                event.component.evse.as_ref().unwrap().id,
                i32::try_from(id).unwrap()
            );
            assert_eq!(event.actual_value, if id == 1 { "false" } else { "true" });
        }
        assert_eq!(events.next().unwrap().component.name, TARIFF);
    }

    #[tokio::test]
    async fn retries_rejoin_the_original_order_when_there_is_room() {
        let mut station = offline(1);
        fail_lock(&mut station, 1);
        let retry = station.problems.pop_front().unwrap();
        station.unplug_station(1).unwrap();
        station.enqueue_problem(retry);
        assert_eq!(station.problems.len(), 2);
        assert_eq!(station.problems[0].event_data[0].actual_value, "true");
        assert_eq!(station.problems[1].event_data[0].actual_value, "false");
    }
}
