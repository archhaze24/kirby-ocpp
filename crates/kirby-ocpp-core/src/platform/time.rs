//! Monotonic time and timers.

#[cfg(not(target_arch = "wasm32"))]
pub use native::{interval, interval_at, sleep, sleep_until, timeout};
#[cfg(not(target_arch = "wasm32"))]
pub use tokio::time::{Instant, Interval, error::Elapsed};
#[cfg(target_arch = "wasm32")]
pub use wasmtimer::std::Instant;
#[cfg(target_arch = "wasm32")]
pub use wasmtimer::tokio::{
    Interval, error::Elapsed, interval, interval_at, sleep, sleep_until, timeout,
};

/// Returns the current monotonic time.
#[cfg_attr(not(target_arch = "wasm32"), allow(clippy::disallowed_methods))]
pub fn now() -> Instant {
    Instant::now()
}

// Clippy resolves re-exported functions to their original definitions. Keep the
// lint active at call sites by forwarding to Tokio here.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::disallowed_methods)]
mod native {
    use std::time::Duration;

    use super::{Instant, Interval};

    /// Waits for a duration.
    #[track_caller]
    pub fn sleep(duration: Duration) -> tokio::time::Sleep {
        tokio::time::sleep(duration)
    }

    /// Waits until a deadline.
    #[track_caller]
    pub fn sleep_until(deadline: Instant) -> tokio::time::Sleep {
        tokio::time::sleep_until(deadline)
    }

    /// Gives a future a deadline relative to the current time.
    #[track_caller]
    pub fn timeout<F: IntoFuture>(
        duration: Duration,
        future: F,
    ) -> tokio::time::Timeout<F::IntoFuture> {
        tokio::time::timeout(duration, future)
    }

    /// Creates a periodic timer whose first tick is ready immediately.
    #[track_caller]
    pub fn interval(period: Duration) -> Interval {
        tokio::time::interval(period)
    }

    /// Creates a periodic timer whose first tick is due at `start`.
    #[track_caller]
    pub fn interval_at(start: Instant, period: Duration) -> Interval {
        tokio::time::interval_at(start, period)
    }
}
