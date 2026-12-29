//! B_57: measure the time between WebSocket connection attempts.

use std::time::Duration;

use serde_json::json;
use tokio::time::Instant;

use super::{Evidence, Runner};

impl Runner<'_> {
    pub(super) async fn check_backoff(
        &mut self,
        station: &str,
        minimum: Duration,
        end: Instant,
    ) -> Result<(), String> {
        let session = self
            .handle
            .connected_session(station)
            .filter(|s| s.protocol_kind() == Some(self.protocol))
            .ok_or("check_backoff needs a connection using the script's OCPP version")?;
        let initial = self
            .handle
            .measure_reconnect(
                &session,
                false,
                end.saturating_duration_since(Instant::now()),
            )
            .await
            .map_err(|error| error.to_string())?;
        self.evidence
            .check_initial("first reconnect", initial.first, minimum)?;
        let second = self
            .handle
            .measure_reconnect(
                &initial.session,
                true,
                end.saturating_duration_since(Instant::now()),
            )
            .await
            .map_err(|error| error.to_string())?;
        self.evidence.check_initial(
            "first attempt after the second disconnect",
            second.first,
            minimum,
        )?;
        let retry = second.retry.ok_or("no retry after the refusal")?;
        self.evidence
            .check_retry(initial.first, second.first, retry)
    }
}

impl Evidence {
    fn check_initial(
        &mut self,
        phase: &str,
        observed: Duration,
        minimum: Duration,
    ) -> Result<(), String> {
        // The station uses a whole-second timer. Allow less than one extra
        // second for the network and scheduling on both initial attempts.
        let upper = minimum.saturating_add(Duration::from_secs(1));
        if observed < upper {
            return self.check_delay(phase, observed, minimum);
        }
        let actual = observed.as_millis();
        let limit = upper.as_millis();
        self.expected = Some(json!({"minimum_ms": minimum.as_millis(), "below_ms": limit}));
        self.actual = Some(format!("{actual} ms"));
        Err(format!(
            "{phase} after {actual} ms, expected less than {limit} ms"
        ))
    }

    fn check_retry(
        &mut self,
        first: Duration,
        second: Duration,
        retry: Duration,
    ) -> Result<(), String> {
        // Do not double the fractional overhead of either handshake.
        let baseline = Duration::from_secs(first.max(second).as_secs());
        self.check_delay("retry after HTTP 503", retry, baseline.saturating_mul(2))
    }

    fn check_delay(
        &mut self,
        phase: &str,
        observed: Duration,
        minimum: Duration,
    ) -> Result<(), String> {
        if observed >= minimum {
            return Ok(());
        }
        let expected = minimum.as_millis();
        let actual = observed.as_millis();
        self.expected = Some(json!({"minimum_ms": expected}));
        self.actual = Some(format!("{actual} ms"));
        Err(format!(
            "{phase} after {actual} ms, expected at least {expected} ms"
        ))
    }
}

#[cfg(test)]
mod tests;
