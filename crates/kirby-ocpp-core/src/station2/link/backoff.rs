//! Reconnect timing for OCPP 2.x, Part 4 sections 5.4 and 8.1 through 8.3.

use std::time::Duration;

use crate::config::ReconnectConfig;
use crate::link_driver::{ReconnectPlan, plan_reconnect_with};
use crate::station2::device_model::DeviceModel;

/// One series of failed WebSocket upgrades. Registration has a separate retry budget.
#[derive(Default)]
pub(super) struct Backoff {
    previous: Option<Duration>,
    doublings: u32,
}

impl Backoff {
    pub(super) fn plan(
        &mut self,
        policy: &ReconnectConfig,
        attempts: u32,
        dm: &DeviceModel,
    ) -> ReconnectPlan {
        plan_reconnect_with(policy, attempts, |attempt| {
            if attempt == 1 {
                *self = Self::default();
            }
            let limit = Duration::from_millis(policy.max_delay_ms);
            let delay = self.next_delay(dm, limit, || {
                u128::from_be_bytes(*uuid::Uuid::new_v4().as_bytes())
            });
            // Library callers can skip the CLI's zero-delay validation.
            if delay.is_zero() && policy.max_attempts == 0 {
                Duration::from_millis(1)
            } else {
                delay
            }
        })
    }

    fn next_delay(
        &mut self,
        dm: &DeviceModel,
        limit: Duration,
        random: impl FnOnce() -> u128,
    ) -> Duration {
        let base = match self.previous {
            None => dm.retry_minimum(),
            Some(last) if self.doublings >= dm.retry_repeats() => return last,
            Some(last) => {
                self.doublings += 1;
                last.saturating_mul(2)
            }
        };
        let range = dm.retry_random_range().as_millis();
        let jitter = if range == 0 {
            0
        } else {
            random() % (range + 1)
        };
        let extra = Duration::from_millis(u64::try_from(jitter).unwrap_or_default());
        let delay = base.saturating_add(extra).min(limit);
        self.previous = Some(delay);
        delay
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;
    use tokio::sync::{broadcast, mpsc};
    use tokio::time::timeout;

    use super::super::{
        ConnectError, Connection, ConnectionEvent, Protocol, RegistrationStatus, ReplyHandle,
        Station2Actor, StationConfig, TimerKey2,
    };
    use super::{Backoff, DeviceModel, ReconnectConfig, ReconnectPlan};
    use crate::station2::DeviceModelPersist;
    use crate::ws::IncomingCall;

    #[test]
    fn backoff_doubles_the_previous_wait_with_jitter_then_keeps_it() {
        let mut dm = DeviceModel::default();
        let mut backoff = Backoff::default();
        let limit = Duration::from_secs(30);
        let mut values = DeviceModelPersist::default();
        for (variable, value) in [
            ("RetryBackOffRandomRange", "2"),
            ("RetryBackOffRepeatTimes", "1"),
        ] {
            values
                .values
                .insert(format!("OCPPCommCtrlr.{variable}"), value.to_owned());
        }
        dm.restore(&values);
        assert_eq!(
            backoff.next_delay(&dm, limit, || 2_000),
            Duration::from_secs(3)
        );
        // A fresh sample wraps into the inclusive range 0..=2000 ms.
        let last = backoff.next_delay(&dm, limit, || 2_501);
        assert_eq!(last, Duration::from_millis(6_500));
        assert_eq!(backoff.next_delay(&dm, limit, || panic!()), last);
    }

    #[test]
    fn backoff_guards_unvalidated_unlimited_zero_delays() {
        for max_attempts in [0, 3] {
            let policy = ReconnectConfig {
                initial_delay_ms: 0,
                max_delay_ms: 0,
                max_attempts,
                ..ReconnectConfig::default()
            };
            let dm = DeviceModel::new(&StationConfig::default().with_reconnect(policy.clone()));
            let plan = Backoff::default().plan(&policy, 0, &dm);
            let ReconnectPlan::Retry { delay, .. } = plan else {
                panic!("expected a retry");
            };
            assert_eq!(delay.is_zero(), max_attempts != 0);
        }
    }

    #[test]
    fn backoff_keeps_launch_delays_and_bounds_even_extreme_values() {
        for (initial_delay_ms, max_delay_ms) in [
            (30, 100),
            (100, 30),
            (1_000, 30_000),
            (1_000, 32_000),
            (u64::MAX - 1, u64::MAX),
            (1, u64::MAX),
        ] {
            let policy = ReconnectConfig {
                initial_delay_ms,
                max_delay_ms,
                ..ReconnectConfig::default()
            };
            let dm = DeviceModel::new(&StationConfig::default().with_reconnect(policy.clone()));
            let mut backoff = Backoff::default();
            for attempt in 1..=70 {
                let ReconnectPlan::Retry { delay, .. } = backoff.plan(&policy, attempt - 1, &dm)
                else {
                    panic!("unlimited policy stopped");
                };
                assert_eq!(delay, policy.delay_for_attempt(attempt));
            }
        }
    }

    fn registered_station(protocol: Protocol) -> Station2Actor {
        let mut config = StationConfig::default().without_persistence();
        config.protocol = protocol;
        config.reconnect.initial_delay_ms = 80;
        config.reconnect.max_delay_ms = 10_000;
        let mut actor = Station2Actor::new(
            config,
            Arc::new(crate::clock::SystemClock),
            mpsc::channel(1).1,
            broadcast::channel(32).0,
            None,
        )
        .0;
        actor.link.wanted = true;
        actor.state.registration = Some(RegistrationStatus::Accepted);
        actor.link.conn = Some(Connection::test_reply_channel_with(actor.link.schemas.clone()).0);
        actor
    }

    fn set_retries(actor: &mut Station2Actor, minimum: &str, repeats: &str) {
        let items = [
            ("NetworkProfileConnectionAttempts", "3"),
            ("RetryBackOffWaitMinimum", minimum),
            ("RetryBackOffRandomRange", "0"),
            ("RetryBackOffRepeatTimes", repeats),
        ]
        .map(|(name, value)| {
            json!({
                "component": {"name": "OCPPCommCtrlr"},
                "variable": {"name": name},
                "attributeValue": value,
            })
        });
        let (sink, mut replies) = mpsc::unbounded_channel();
        actor.dispatch_incoming(IncomingCall {
            id: "timing".to_owned(),
            action: "SetVariables".to_owned(),
            payload: json!({"setVariableData": items}),
            reply: ReplyHandle::new("timing", sink),
        });
        let answer = replies.try_recv().unwrap().to_value();
        let results = answer[2]["setVariableResult"].as_array().unwrap();
        assert_eq!(results.len(), items.len());
        for result in results {
            assert_eq!(result["attributeStatus"], "Accepted", "{result}");
        }
        assert!(!actor.timers.is_armed(&TimerKey2::Reconnect));
    }

    fn lose_link(actor: &mut Station2Actor) {
        actor.on_connection_event(ConnectionEvent::Closed {
            code: None,
            reason: String::new(),
            by_us: false,
        });
    }

    async fn expect_delay(actor: &mut Station2Actor, millis: u64) {
        let before = Duration::from_millis(millis - 1);
        assert!(timeout(before, actor.timers.next()).await.is_err());
        assert_eq!(
            timeout(Duration::from_millis(5), actor.timers.next()).await,
            Ok(TimerKey2::Reconnect)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_variables_drive_the_timer_after_connection_loss_and_refusal() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut actor = registered_station(protocol);
            set_retries(&mut actor, "1", "2");
            lose_link(&mut actor);
            expect_delay(&mut actor, 1_000).await;
            let (connection, _calls) =
                Connection::test_reply_channel_with(actor.link.schemas.clone());
            actor.on_connect_result(actor.link.generation, Ok((connection, mpsc::channel(8).1)));
            lose_link(&mut actor);
            expect_delay(&mut actor, 1_000).await;
            for delay in [2_000, 4_000, 4_000] {
                actor.on_connect_result(actor.link.generation, Err(ConnectError::Timeout));
                expect_delay(&mut actor, delay).await;
            }

            // A successful upgrade resets the delay even before the next boot is accepted.
            actor.state.registration = Some(RegistrationStatus::Pending);
            let (connection, _calls) =
                Connection::test_reply_channel_with(actor.link.schemas.clone());
            actor.on_connect_result(actor.link.generation, Ok((connection, mpsc::channel(8).1)));
            lose_link(&mut actor);
            expect_delay(&mut actor, 1_000).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_variables_keep_cli_precision_and_limits() {
        let mut actor = registered_station(Protocol::V201);
        lose_link(&mut actor);
        expect_delay(&mut actor, 80).await;
        actor.on_connect_result(actor.link.generation, Err(ConnectError::Timeout));
        expect_delay(&mut actor, 160).await;

        let mut actor = registered_station(Protocol::V201);
        actor.config.reconnect.max_attempts = 2;
        set_retries(&mut actor, "6", "2");
        lose_link(&mut actor);
        expect_delay(&mut actor, 6_000).await;
        actor.on_connect_result(actor.link.generation, Err(ConnectError::Timeout));
        expect_delay(&mut actor, 10_000).await;
        actor.on_connect_result(actor.link.generation, Err(ConnectError::Timeout));
        assert!(actor.state.reconnect_stopped.is_some());
        assert!(!actor.timers.is_armed(&TimerKey2::Reconnect));
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_variables_allow_no_doublings_and_respect_disabled_reconnect() {
        let mut actor = registered_station(Protocol::V21);
        set_retries(&mut actor, "3", "0");
        lose_link(&mut actor);
        expect_delay(&mut actor, 3_000).await;
        actor.on_connect_result(actor.link.generation, Err(ConnectError::Timeout));
        expect_delay(&mut actor, 3_000).await;

        let mut actor = registered_station(Protocol::V21);
        actor.config.reconnect.enabled = false;
        set_retries(&mut actor, "3", "1");
        lose_link(&mut actor);
        assert!(actor.state.reconnect_stopped.is_some());
        assert!(!actor.timers.is_armed(&TimerKey2::Reconnect));
    }
}
