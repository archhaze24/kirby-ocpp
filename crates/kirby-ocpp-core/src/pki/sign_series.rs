//! The `SignCertificate` back-off series (OCPP 2.x `A02.FR.17` to `A02.FR.20`, `A03.FR.17` to
//! `A03.FR.19`; Security Whitepaper edition 4 for 1.6).
//!
//! A certificate request starts a series: one key pair and CSR, sent in `SignCertificate`.
//! When no `CertificateSigned` arrives within `CertSigningWaitMinimum` seconds, the same CSR is
//! sent again, and the wait doubles before each further resend. `CertSigningRepeatTimes`
//! counts those doublings, so the number of resends is `CertSigningRepeatTimes + 1`: with 1,
//! the first request is resent after the wait and after twice the wait, then the series is
//! exhausted (test case `TC_A_23`). The station keeps the timer; this type only counts.

use std::time::Duration;

/// Request ids remembered per series (OCPP 2.1 `requestId`); older ones are dropped.
pub const MAX_REQUEST_IDS: usize = 32;

/// One back-off series: the key pair and CSR that every resend carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignSeries<K> {
    /// Identifies the series, so a timer or answer of a superseded one does nothing.
    pub id: u64,
    /// The PKCS#10 request (PEM).
    pub csr: String,
    /// The private key of the request (PEM). Never logged or shown.
    pub key: String,
    /// Resends sent so far (the first request is not counted).
    pub repeats: u32,
    /// What the certificate is for (`()` where the protocol has a single kind).
    pub kind: K,
    /// The OCPP 2.1 `requestId`s sent in this series, oldest first, at most
    /// [`MAX_REQUEST_IDS`].
    pub request_ids: Vec<i32>,
}

impl<K> SignSeries<K> {
    /// A new series with no resends yet.
    pub fn new(id: u64, csr: String, key: String, kind: K) -> Self {
        Self {
            id,
            csr,
            key,
            repeats: 0,
            kind,
            request_ids: Vec::new(),
        }
    }

    /// The wait before the next resend: `base_secs` doubled once per resend sent so far.
    pub fn wait(&self, base_secs: u64) -> Duration {
        wait(base_secs, self.repeats)
    }

    /// Whether the series sent every resend that `CertSigningRepeatTimes` = `limit` allows
    /// (`limit + 1`).
    pub fn exhausted(&self, limit: u32) -> bool {
        self.repeats > limit
    }

    /// Counts a resend.
    pub fn record_resend(&mut self) {
        self.repeats = self.repeats.saturating_add(1);
    }

    /// Remembers the `requestId` of a send; the oldest goes beyond [`MAX_REQUEST_IDS`].
    pub fn push_request_id(&mut self, request_id: i32) {
        if self.request_ids.len() >= MAX_REQUEST_IDS {
            self.request_ids.remove(0);
        }
        self.request_ids.push(request_id);
    }

    /// Whether `request_id` was sent in this series.
    pub fn owns_request_id(&self, request_id: i32) -> bool {
        self.request_ids.contains(&request_id)
    }
}

/// The back-off after `repeats` resends: `base_secs` doubled `repeats` times (saturating).
pub fn wait(base_secs: u64, repeats: u32) -> Duration {
    Duration::from_secs(base_secs.saturating_mul(1_u64.checked_shl(repeats).unwrap_or(u64::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates a series that never gets a `CertificateSigned`: the waits before each resend.
    fn waits(base: u64, limit: u32) -> Vec<u64> {
        let mut series = SignSeries::new(1, "csr".to_owned(), "key".to_owned(), ());
        let mut out = Vec::new();
        while !series.exhausted(limit) {
            out.push(series.wait(base).as_secs());
            series.record_resend();
        }
        out
    }

    #[test]
    fn repeat_times_counts_doublings_so_resends_are_one_more() {
        // TC_A_23: RepeatTimes 1 gives resends after W and after 2W, then nothing.
        assert_eq!(waits(10, 1), vec![10, 20]);
        assert_eq!(waits(20, 0), vec![20]);
        assert_eq!(waits(1, 3), vec![1, 2, 4, 8]);
    }

    #[test]
    fn waits_saturate() {
        assert_eq!(wait(5, 0), Duration::from_secs(5));
        assert_eq!(wait(5, 64), Duration::from_secs(u64::MAX));
        assert_eq!(wait(u64::MAX, 2), Duration::from_secs(u64::MAX));
    }

    #[test]
    fn request_ids_are_bounded_and_matched() {
        let mut series = SignSeries::new(7, String::new(), String::new(), 'x');
        for id in 0..40 {
            series.push_request_id(id);
        }
        assert_eq!(series.request_ids.len(), MAX_REQUEST_IDS);
        assert!(!series.owns_request_id(0));
        assert!(series.owns_request_id(39));
        assert!(series.owns_request_id(8));
    }
}
