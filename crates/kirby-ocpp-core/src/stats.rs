//! Station and fleet measurements for outbound OCPP CALLs.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;

use crate::platform::time::{self, Instant};

const BUCKETS: usize = 109;
#[cfg(not(target_arch = "wasm32"))]
const MAX_ACTIONS: usize = 64;
#[cfg(not(target_arch = "wasm32"))]
const OTHER: &str = "other";

/// A fixed-size round-trip histogram with four buckets per power of two.
#[derive(Clone, Debug)]
pub struct RttHistogram {
    buckets: [u32; BUCKETS],
    min: Duration,
    max: Duration,
}

impl Default for RttHistogram {
    fn default() -> Self {
        Self {
            buckets: [0; BUCKETS],
            min: Duration::MAX,
            max: Duration::ZERO,
        }
    }
}

impl RttHistogram {
    /// Records a completed round trip.
    #[allow(
        clippy::cast_precision_loss,
        reason = "the last bucket absorbs large values"
    )]
    pub fn record(&mut self, rtt: Duration) {
        let micros = u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX);
        let fraction = f64::from(rtt.subsec_nanos() % 1_000) / 1_000.0;
        let bucket = bucket_index(micros as f64 + fraction);
        self.buckets[bucket] = self.buckets[bucket].saturating_add(1);
        self.min = self.min.min(rtt);
        self.max = self.max.max(rtt);
    }

    /// Adds another histogram, saturating bucket counts.
    pub fn merge(&mut self, other: &Self) {
        for (count, additional) in self.buckets.iter_mut().zip(&other.buckets) {
            *count = count.saturating_add(*additional);
        }
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    /// Returns the nearest-rank bucket upper bound in milliseconds, within the sample range.
    pub fn percentile(&self, p: u8) -> Option<f64> {
        let count = self.buckets.iter().map(|&count| u64::from(count)).sum();
        if count == 0 {
            return None;
        }
        let rank = nearest_rank(count, p);
        let mut cumulative = 0;
        for (bucket, &count) in self.buckets.iter().enumerate() {
            cumulative += u64::from(count);
            if cumulative >= rank {
                let upper = if bucket == BUCKETS - 1 {
                    f64::INFINITY
                } else {
                    2_f64.powf(f64::from(u32::try_from(bucket + 1).unwrap_or_default()) / 4.0)
                        / 1_000.0
                };
                return Some(upper.clamp(duration_ms(self.min), duration_ms(self.max)));
            }
        }
        None
    }

    fn summary(&self) -> RttSummary {
        let round = |ms: f64| (ms * 10.0).round() / 10.0;
        let p50 = self.percentile(50);
        RttSummary {
            p50: p50.map(round),
            p95: self.percentile(95).map(round),
            max: p50.map(|_| round(duration_ms(self.max))),
        }
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "milliseconds are reported as floats"
)]
fn duration_ms(duration: Duration) -> f64 {
    duration.as_nanos() as f64 / 1_000_000.0
}

fn bucket_index(micros: f64) -> usize {
    if micros < 1.0 {
        return 0;
    }
    // The exponent gives the octave exactly, even just below a power of two.
    let one = 1.0_f64.to_bits();
    let bits = micros.to_bits();
    let octave = (bits >> 52) - (one >> 52);
    let mantissa = f64::from_bits(one | (bits & ((1 << 52) - 1)));
    let thresholds = [
        1.189_207_115_002_721,
        std::f64::consts::SQRT_2,
        1.681_792_830_507_429,
    ];
    let quarter = thresholds.partition_point(|&threshold| mantissa >= threshold);
    (usize::try_from(octave).unwrap_or_default() * 4 + quarter).min(BUCKETS - 1)
}

fn nearest_rank(count: u64, p: u8) -> u64 {
    let p = u64::from(p.clamp(1, 100));
    (count / 100) * p + ((count % 100) * p).div_ceil(100)
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug)]
pub(crate) enum CallOutcome {
    Result(Duration),
    Error(Duration),
    Timeout,
    Closed,
}

/// Outbound CALL counts.
#[derive(Clone, Debug, Default, Serialize)]
pub struct CallCounts {
    pub sent: u64,
    pub results: u64,
    pub errors: u64,
    pub timeouts: u64,
    pub closed: u64,
}

impl CallCounts {
    fn merge(&mut self, other: &Self) {
        self.sent = self.sent.saturating_add(other.sent);
        self.results = self.results.saturating_add(other.results);
        self.errors = self.errors.saturating_add(other.errors);
        self.timeouts = self.timeouts.saturating_add(other.timeouts);
        self.closed = self.closed.saturating_add(other.closed);
    }
}

/// Rounded RTT percentiles and maximum, in milliseconds.
#[derive(Clone, Debug, Default, Serialize)]
pub struct RttSummary {
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

/// Counts and timings for a set of CALLs.
#[derive(Clone, Debug, Default, Serialize)]
pub struct CallMetrics {
    #[serde(flatten)]
    pub counts: CallCounts,
    pub rtt_ms: RttSummary,
    #[serde(skip)]
    histogram: RttHistogram,
}

impl CallMetrics {
    #[cfg(not(target_arch = "wasm32"))]
    fn resolved(&mut self, outcome: CallOutcome) {
        let count = match outcome {
            CallOutcome::Result(rtt) => {
                self.histogram.record(rtt);
                &mut self.counts.results
            }
            CallOutcome::Error(rtt) => {
                self.histogram.record(rtt);
                &mut self.counts.errors
            }
            CallOutcome::Timeout => &mut self.counts.timeouts,
            CallOutcome::Closed => &mut self.counts.closed,
        };
        *count = count.saturating_add(1);
    }

    fn merge(&mut self, other: &Self) {
        self.counts.merge(&other.counts);
        self.histogram.merge(&other.histogram);
    }

    fn summarize(&mut self) {
        self.rtt_ms = self.histogram.summary();
    }
}

/// Overall and per-action CALL metrics.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Calls {
    #[serde(flatten)]
    pub overall: CallMetrics,
    pub by_action: BTreeMap<String, CallMetrics>,
}

impl Calls {
    fn summarize(&mut self) {
        self.overall.summarize();
        for metrics in self.by_action.values_mut() {
            metrics.summarize();
        }
    }
}

/// Measurements from station spawn through the time of the snapshot.
#[derive(Clone, Debug, Default, Serialize)]
pub struct LoadSnapshot {
    pub connected_ms: Option<u64>,
    pub accepted_ms: Option<u64>,
    pub calls: Calls,
    pub disconnects: u64,
    pub reconnects: u64,
}

/// Accumulates measurements across a station's connections.
#[derive(Debug)]
pub struct LoadStats {
    started: Instant,
    state: Mutex<LoadSnapshot>,
}

impl LoadStats {
    pub(crate) fn new() -> Self {
        Self {
            started: time::now(),
            state: Mutex::default(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        let elapsed = time::now().saturating_duration_since(self.started);
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn connected(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.connected_ms.is_some() {
            state.reconnects = state.reconnects.saturating_add(1);
        } else {
            state.connected_ms = Some(self.elapsed_ms());
        }
    }

    pub(crate) fn accepted(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.accepted_ms.get_or_insert_with(|| self.elapsed_ms());
    }

    pub(crate) fn disconnected(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.disconnects = state.disconnects.saturating_add(1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn sent(&self, action: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let calls = &mut state.calls;
        calls.overall.counts.sent = calls.overall.counts.sent.saturating_add(1);
        let actions = &mut calls.by_action;
        let named = actions.len() - usize::from(actions.contains_key(OTHER));
        let key = if named < MAX_ACTIONS || actions.contains_key(action) {
            action
        } else {
            OTHER
        };
        let metrics = if let Some(metrics) = actions.get_mut(key) {
            metrics
        } else {
            actions.entry(key.to_owned()).or_default()
        };
        metrics.counts.sent = metrics.counts.sent.saturating_add(1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn resolved(&self, action: &str, outcome: CallOutcome) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let calls = &mut state.calls;
        calls.overall.resolved(outcome);
        let actions = &mut calls.by_action;
        let key = if actions.contains_key(action) {
            action
        } else {
            OTHER
        };
        if let Some(metrics) = actions.get_mut(key) {
            metrics.resolved(outcome);
        }
    }

    pub(crate) fn snapshot(&self) -> LoadSnapshot {
        let mut snapshot = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        snapshot.calls.summarize();
        snapshot
    }
}

/// Connection and registration ramp-up in milliseconds.
#[derive(Clone, Debug, Serialize)]
pub struct RampUp {
    pub connected_max: Option<u64>,
    pub accepted_p50: Option<u64>,
    pub accepted_p95: Option<u64>,
    pub accepted_max: Option<u64>,
}

/// Load measurements aggregated across all stations in a fleet.
#[derive(Clone, Debug, Serialize)]
pub struct FleetLoad {
    pub stations: usize,
    pub connected: usize,
    pub accepted: usize,
    pub ramp_up_ms: RampUp,
    pub calls: Calls,
    pub disconnects: u64,
    pub reconnects: u64,
}

impl FleetLoad {
    /// Combines the raw histograms and counts of all stations.
    pub fn from_snapshots(snapshots: &[LoadSnapshot]) -> Self {
        let mut connected = 0;
        let mut connected_max = None;
        let mut accepted = Vec::with_capacity(snapshots.len());
        let mut calls = Calls::default();
        let mut disconnects = 0_u64;
        let mut reconnects = 0_u64;
        for station in snapshots {
            if station.connected_ms.is_some() {
                connected += 1;
                connected_max = connected_max.max(station.connected_ms);
            }
            accepted.extend(station.accepted_ms);
            calls.overall.merge(&station.calls.overall);
            for (action, metrics) in &station.calls.by_action {
                if let Some(total) = calls.by_action.get_mut(action) {
                    total.merge(metrics);
                } else {
                    calls.by_action.insert(action.clone(), metrics.clone());
                }
            }
            disconnects = disconnects.saturating_add(station.disconnects);
            reconnects = reconnects.saturating_add(station.reconnects);
        }
        accepted.sort_unstable();
        let percentile = |p| {
            let rank = nearest_rank(accepted.len() as u64, p);
            let index = usize::try_from(rank.checked_sub(1)?).ok()?;
            accepted.get(index).copied()
        };
        calls.summarize();
        Self {
            stations: snapshots.len(),
            connected,
            accepted: accepted.len(),
            ramp_up_ms: RampUp {
                connected_max,
                accepted_p50: percentile(50),
                accepted_p95: percentile(95),
                accepted_max: accepted.last().copied(),
            },
            calls,
            disconnects,
            reconnects,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn log_bucket_boundaries() {
        for (micros, index) in [
            (0.0, 0),
            (0.999, 0),
            (1.189, 0),
            (1.190, 1),
            (1.414, 1),
            (1.415, 2),
            (1.681, 2),
            (1.682, 3),
            (1.999, 3),
            (2.0, 4),
            (134_217_727.999, 107),
            (134_217_728.0, 108),
            (1_000_000_000.0, 108),
        ] {
            assert_eq!(bucket_index(micros), index, "{micros} us");
        }
    }

    #[test]
    fn histogram_nearest_rank_and_clipping() {
        let mut histogram = RttHistogram::default();
        assert_eq!(histogram.percentile(50), None);
        for micros in [1024, 1025, 8192] {
            histogram.record(Duration::from_micros(micros));
        }
        assert_eq!(histogram.percentile(50), Some(2_f64.powf(10.25) / 1000.0));
        assert_eq!(histogram.percentile(95), Some(8.192));
        histogram.record(Duration::from_secs(600));
        assert_eq!(histogram.percentile(95), Some(600_000.0));
    }

    #[test]
    fn histogram_percentile_preserves_fractional_microseconds() {
        let mut histogram = RttHistogram::default();
        histogram.record(Duration::from_nanos(1500));
        assert_eq!(histogram.percentile(100), Some(0.0015));
        assert_eq!(histogram.percentile(1), Some(0.0015));
    }

    #[test]
    fn counters_and_histogram_buckets_saturate_when_recorded_or_merged() {
        let mut first = RttHistogram::default();
        first.buckets[0] = u32::MAX;
        let mut second = RttHistogram::default();
        first.record(Duration::from_micros(1));
        second.record(Duration::from_micros(1));
        second.record(Duration::from_millis(9));
        first.merge(&second);
        assert_eq!(first.buckets[0], u32::MAX);
        assert_eq!(first.buckets[bucket_index(9000.0)], 1);
        assert_eq!(first.max, Duration::from_millis(9));

        let mut counts = CallCounts {
            sent: u64::MAX,
            results: u64::MAX,
            errors: u64::MAX,
            timeouts: u64::MAX,
            closed: u64::MAX,
        };
        counts.merge(&counts.clone());
        assert_eq!(counts.sent, u64::MAX);
        assert_eq!(counts.results, u64::MAX);
        assert_eq!(counts.errors, u64::MAX);
        assert_eq!(counts.timeouts, u64::MAX);
        assert_eq!(counts.closed, u64::MAX);
    }

    #[test]
    fn action_cap_routes_new_names_to_other() {
        let stats = LoadStats::new();
        for index in 0..66 {
            let action = format!("Action{index}");
            stats.sent(&action);
            stats.resolved(&action, CallOutcome::Error(Duration::from_millis(1)));
        }
        stats.sent("Action0");
        stats.resolved("Action0", CallOutcome::Timeout);
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.calls.overall.counts.sent, 67);
        assert_eq!(snapshot.calls.by_action.len(), 65);
        assert_eq!(snapshot.calls.by_action["Action0"].counts.sent, 2);
        assert_eq!(snapshot.calls.by_action["Action0"].counts.timeouts, 1);
        assert_eq!(snapshot.calls.by_action["other"].counts.sent, 2);
        assert_eq!(snapshot.calls.by_action["other"].counts.errors, 2);
        assert_eq!(snapshot.calls.by_action["other"].rtt_ms.max, Some(1.0));
    }

    #[test]
    fn fleet_aggregation_merges_samples_and_ranks_only_accepted_stations() {
        let mut stations = vec![LoadSnapshot::default()];
        for (index, ms) in [12, 2, 40, 4].into_iter().enumerate() {
            let stats = LoadStats::new();
            let rtt = Duration::from_millis(ms);
            for _ in 0..=index {
                stats.sent("Heartbeat");
                stats.resolved("Heartbeat", CallOutcome::Result(rtt));
            }
            stations.push(LoadSnapshot {
                connected_ms: Some(ms - 1),
                accepted_ms: Some(ms),
                disconnects: 1,
                reconnects: 2,
                ..stats.snapshot()
            });
        }
        let fleet = FleetLoad::from_snapshots(&stations);
        assert_eq!((fleet.stations, fleet.connected, fleet.accepted), (5, 4, 4));
        assert_eq!((fleet.disconnects, fleet.reconnects), (4, 8));
        assert_eq!(fleet.ramp_up_ms.connected_max, Some(39));
        assert_eq!(fleet.ramp_up_ms.accepted_p50, Some(4));
        assert_eq!(fleet.ramp_up_ms.accepted_p95, Some(40));
        assert_eq!(fleet.ramp_up_ms.accepted_max, Some(40));
        assert_eq!(fleet.calls.overall.counts.results, 10);
        assert_eq!(fleet.calls.overall.rtt_ms.p50, Some(4.1));
        assert_eq!(fleet.calls.overall.rtt_ms.p95, Some(40.0));
        assert_eq!(fleet.calls.by_action["Heartbeat"].counts.sent, 10);
        assert_eq!(fleet.calls.by_action["Heartbeat"].rtt_ms.max, Some(40.0));
    }

    fn assert_keys(value: &Value, expected: &[&str]) {
        let mut keys: Vec<_> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, expected);
    }

    #[test]
    fn json_load_contract_has_exact_keys_and_nulls() {
        let stats = LoadStats::new();
        stats.sent("Heartbeat");
        let snapshot = stats.snapshot();
        let station = serde_json::to_value(&snapshot).unwrap();
        let fleet = serde_json::to_value(FleetLoad::from_snapshots(&[snapshot])).unwrap();
        assert_keys(
            &station,
            &[
                "accepted_ms",
                "calls",
                "connected_ms",
                "disconnects",
                "reconnects",
            ],
        );
        assert_eq!(station["connected_ms"], Value::Null);
        assert_eq!(station["accepted_ms"], Value::Null);
        assert_keys(
            &fleet,
            &[
                "accepted",
                "calls",
                "connected",
                "disconnects",
                "ramp_up_ms",
                "reconnects",
                "stations",
            ],
        );
        assert_keys(
            &fleet["ramp_up_ms"],
            &[
                "accepted_max",
                "accepted_p50",
                "accepted_p95",
                "connected_max",
            ],
        );
        assert!(
            fleet["ramp_up_ms"]
                .as_object()
                .unwrap()
                .values()
                .all(Value::is_null)
        );
        for root in [station, fleet] {
            let calls = &root["calls"];
            assert_keys(
                calls,
                &[
                    "by_action",
                    "closed",
                    "errors",
                    "results",
                    "rtt_ms",
                    "sent",
                    "timeouts",
                ],
            );
            let action = &calls["by_action"]["Heartbeat"];
            assert_keys(
                action,
                &["closed", "errors", "results", "rtt_ms", "sent", "timeouts"],
            );
            for rtt in [&calls["rtt_ms"], &action["rtt_ms"]] {
                assert_keys(rtt, &["max", "p50", "p95"]);
                assert!(rtt.as_object().unwrap().values().all(Value::is_null));
            }
        }
    }
}
