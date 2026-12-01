//! The certificate choices of the next connection attempt, as a pure state machine:
//!
//! * **Old/new client certificate** (OCPP 2.x `A02.FR.28`/`29`, `A03.FR.24`/`25`; the same rule
//!   for 1.6): while a renewed client certificate waits for its first successful connection
//!   (the previous one is kept), failed attempts alternate between the new and the previous
//!   certificate so a bad renewal cannot strand the station. A refusal (TLS alert, HTTP
//!   401/403, a close or reset right after the TLS handshake) switches at once; any other
//!   failure (timeout, refused TCP, DNS) after [`ALTERNATE_AFTER_FAILURES`] consecutive ones,
//!   so a short outage does not flip the choice constantly. A successful connection settles
//!   it ([`Rotation::on_connected`]).
//! * **Fallback root** (`M05.FR.12` to `M05.FR.14`): after a refused server certificate the
//!   next attempt trusts the superseded root kept by `AdditionalRootCertificateCheck`, and the
//!   attempt after that the new one again; a connection verified with the new root ends it.
//!
//! The station owns the certificates and applies the [`Settle`] result; this type only keeps
//! the runtime flags (none of them is persisted).

use super::failure::FailureClass;

/// Consecutive failed attempts of any kind after which the client certificate alternates
/// (`A02.FR.28`) when the failure is not clearly a refusal.
pub const ALTERNATE_AFTER_FAILURES: u32 = 3;

/// Which stored client certificate a connection attempt presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presented {
    /// None (no stored certificate in use, or the identity comes from the command line).
    None,
    /// The current (newest) certificate.
    Current,
    /// The previous certificate (the new one failed; `A02.FR.28`).
    Previous,
}

/// A change of the client certificate for the next attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    /// The next attempt presents the previous certificate (else the new one).
    pub to_previous: bool,
    /// The switch happened because the server refused the certificate (else after
    /// [`ALTERNATE_AFTER_FAILURES`] failures in a row).
    pub refused: bool,
}

/// What a successful connection means for the stored client certificates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    /// Nothing to change.
    Unchanged,
    /// The previous certificate connected, but the new one was never refused: both stay.
    KeepBoth,
    /// The new certificate works: discard the previous one.
    DiscardPrevious,
    /// Only the previous certificate works: discard the new one, the previous becomes the
    /// current one again, and report `DiscardedRenewedClientCertificate`.
    RestorePrevious,
}

/// The runtime flags of the client certificate alternation and the fallback root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rotation {
    /// The next connection presents the previous client certificate.
    pub use_previous: bool,
    /// Consecutive failed attempts while a renewed certificate waits for its first
    /// successful connection.
    pub failures: u32,
    /// The server refused the NEW certificate at least once while it waited for its first
    /// connection (a success with the previous one discards the new one only then).
    pub new_refused: bool,
    /// The next connection trusts the fallback root instead of the new one.
    pub use_fallback_root: bool,
}

impl Rotation {
    /// A failed attempt that presented `used`; `has_previous` tells whether a previous
    /// certificate is kept. Returns the switch of the client certificate, if any. Nothing is
    /// discarded here: that needs a successful connection.
    pub fn on_failure(
        &mut self,
        class: FailureClass,
        used: Presented,
        has_previous: bool,
    ) -> Option<Switch> {
        if used == Presented::None || !has_previous {
            self.failures = 0;
            return None;
        }
        if class == FailureClass::ServerCertificate {
            // Says nothing about the client certificate: the root dimension handles it.
            return None;
        }
        self.failures = self.failures.saturating_add(1);
        let refused = class == FailureClass::ClientRefusal;
        if refused && used == Presented::Current {
            self.new_refused = true;
        }
        if !refused && self.failures < ALTERNATE_AFTER_FAILURES {
            return None;
        }
        self.failures = 0;
        self.use_previous = !self.use_previous;
        Some(Switch {
            to_previous: self.use_previous,
            refused,
        })
    }

    /// The server certificate was refused: with a fallback root kept, the next attempt
    /// trusts the other root (`M05.FR.13`).
    pub fn on_server_certificate_refused(&mut self, has_fallback: bool) {
        if has_fallback {
            self.use_fallback_root = !self.use_fallback_root;
        }
    }

    /// Whether the next attempt trusts the fallback root (only while one is kept).
    pub fn trusts_fallback(&self, has_fallback: bool) -> bool {
        self.use_fallback_root && has_fallback
    }

    /// A connection that presented `used` succeeded.
    pub fn on_connected(&mut self, used: Presented, has_previous: bool) -> Settle {
        self.use_previous = false;
        self.failures = 0;
        let refused = std::mem::take(&mut self.new_refused);
        if used == Presented::Previous && has_previous && !refused {
            return Settle::KeepBoth;
        }
        match used {
            Presented::Current if has_previous => Settle::DiscardPrevious,
            Presented::Previous if has_previous => Settle::RestorePrevious,
            _ => Settle::Unchanged,
        }
    }

    /// A TLS connection was made. Returns whether it was verified with the new roots
    /// (`has_primary_roots`: roots of that kind are installed besides the fallback), in which
    /// case the fallback root is no longer needed (`M05.FR.12`).
    pub fn on_tls_connected(&mut self, has_primary_roots: bool) -> bool {
        let via_new_root = !self.use_fallback_root && has_primary_roots;
        self.use_fallback_root = false;
        via_new_root
    }

    /// A new client certificate was adopted: the alternation starts over.
    pub fn reset_client(&mut self) {
        self.use_previous = false;
        self.failures = 0;
        self.new_refused = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FailureClass::{ClientRefusal, Other, ServerCertificate};

    #[test]
    fn a_refusal_switches_at_once_other_failures_after_three() {
        let mut r = Rotation::default();
        assert_eq!(
            r.on_failure(ClientRefusal, Presented::Current, true),
            Some(Switch {
                to_previous: true,
                refused: true
            })
        );
        assert!(r.new_refused);
        assert!(r.use_previous);
        assert_eq!(r.on_failure(Other, Presented::Previous, true), None);
        assert_eq!(r.on_failure(Other, Presented::Previous, true), None);
        assert_eq!(
            r.on_failure(Other, Presented::Previous, true),
            Some(Switch {
                to_previous: false,
                refused: false
            })
        );
        assert_eq!(r.failures, 0);
    }

    #[test]
    fn server_certificate_failures_leave_the_client_choice_alone() {
        let mut r = Rotation::default();
        assert_eq!(
            r.on_failure(ServerCertificate, Presented::Current, true),
            None
        );
        assert_eq!(r, Rotation::default());
        // Without a previous certificate or a stored identity nothing alternates.
        r.failures = 2;
        assert_eq!(r.on_failure(ClientRefusal, Presented::None, true), None);
        assert_eq!(r.failures, 0);
        assert_eq!(r.on_failure(ClientRefusal, Presented::Current, false), None);
    }

    #[test]
    fn connections_settle_the_alternation() {
        let mut r = Rotation::default();
        assert_eq!(
            r.on_connected(Presented::Current, true),
            Settle::DiscardPrevious
        );
        // The previous one connected but the new one was never refused: both stay.
        assert_eq!(r.on_connected(Presented::Previous, true), Settle::KeepBoth);
        r.on_failure(ClientRefusal, Presented::Current, true);
        assert_eq!(
            r.on_connected(Presented::Previous, true),
            Settle::RestorePrevious
        );
        assert!(!r.new_refused && !r.use_previous);
        assert_eq!(r.on_connected(Presented::Current, false), Settle::Unchanged);
        assert_eq!(r.on_connected(Presented::None, true), Settle::Unchanged);
    }

    #[test]
    fn the_fallback_root_toggles_and_ends_with_a_connection_via_the_new_root() {
        let mut r = Rotation::default();
        r.on_server_certificate_refused(false);
        assert!(!r.trusts_fallback(true));
        r.on_server_certificate_refused(true);
        assert!(r.trusts_fallback(true));
        assert!(!r.trusts_fallback(false));
        // Connected while trusting the fallback: the new root is not proven.
        assert!(!r.on_tls_connected(true));
        assert!(!r.use_fallback_root);
        assert!(r.on_tls_connected(true));
        assert!(!r.on_tls_connected(false));
    }

    #[test]
    fn adopting_a_certificate_resets_the_client_flags_only() {
        let mut r = Rotation {
            use_previous: true,
            failures: 2,
            new_refused: true,
            use_fallback_root: true,
        };
        r.reset_client();
        assert_eq!(
            r,
            Rotation {
                use_fallback_root: true,
                ..Rotation::default()
            }
        );
    }
}
