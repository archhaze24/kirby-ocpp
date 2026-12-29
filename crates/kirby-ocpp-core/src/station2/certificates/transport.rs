//! The certificates of a connection attempt and what its outcome means for them.
//!
//! * **Client certificate:** on `wss` the stored charging station certificate is presented
//!   (the previous one while the alternation says so); it takes precedence over `--tls-cert`,
//!   so a certificate the CSMS signed replaces the one of the command line. With a stored or a
//!   `--tls-cert` certificate the security profile is 3.
//! * **Trust:** the installed `CSMSRootCertificate`s are trust anchors next to `--tls-ca`;
//!   `AdditionalRootCertificateCheck` keeps the replaced root as the fallback (M05.FR.12);
//!   after a refused server certificate the next attempt trusts that fallback root
//!   (M05.FR.14), and a connection verified with the new root removes it (M05.FR.13).
//! * **Events:** `InvalidCsmsCertificate`, `FailedToAuthenticateAtCsms`, `InvalidTLSVersion` and
//!   `InvalidTLSCipherSuite` are raised once per series of failed attempts; the series ends
//!   with the next successful connection. `DiscardedRenewedClientCertificate` when only the
//!   previous client certificate could connect (A02.FR.29, A03.FR.25).
//! * **Expiry (A03.FR.02):** after every accepted registration and once a day, a client
//!   certificate that expires within 30 days starts a certificate request. Once a request of
//!   the charging station certificate gave up after `CertSigningRepeatTimes` or its
//!   `CertificateSigned` was rejected, the check starts none until a `TriggerMessage`, a
//!   `request_certificate` command or a newly stored certificate (A03.FR.19; not kept across a
//!   process restart).

use std::time::Duration;

use super::{CertificateRequestKind, leaf_not_after};
use crate::config::{IdentityPem, StationConfig};
use crate::ocpp::v2::messages::InstallCertificateUse;
use crate::pki::failure::{FailureClass, classify_failure, failure_event};
use crate::pki::rotation::{ALTERNATE_AFTER_FAILURES, Presented, Settle};
use crate::station::LogLevel;
use crate::station2::actor::{Station2Actor, TimerKey2};
use crate::station2::link::security_profile_of;
use crate::station2::types::Origin2;
use crate::ws::ConnectError;

/// How often the expiry of the client certificate is checked.
const EXPIRY_CHECK: Duration = Duration::from_secs(24 * 3600);
/// A client certificate that expires within this is renewed.
const RENEW_BEFORE_DAYS: i64 = 30;

impl Station2Actor {
    /// Whether the CSMS URL (of the network profile in use) is `wss`.
    pub(in crate::station2) fn uses_tls(&self) -> bool {
        url::Url::parse(self.network_target_url()).is_ok_and(|url| url.scheme() == "wss")
    }

    /// `SecurityProfile`: the one of a network profile the CSMS set, else as
    /// [`security_profile_of`] says, and 3 on `wss` with a stored client certificate.
    pub(in crate::station2) fn effective_security_profile(&self) -> u8 {
        if let Some(profile) = self.network_target_security_profile() {
            return profile;
        }
        let profile = security_profile_of(&self.config, self.basic_auth_password().is_some());
        if profile < 3 && self.uses_tls() && self.has_stored_identity() {
            3
        } else {
            profile
        }
    }

    /// Puts the stored client certificate and the installed CSMS roots into the config of
    /// the next connection attempt.
    pub(in crate::station2) fn apply_certificate_transport(&mut self, config: &mut StationConfig) {
        self.certs.presented = Presented::None;
        if !self.uses_tls() {
            return;
        }
        let store = &self.certs.store;
        let keys = &self.certs.keys;
        let previous = store
            .previous_charging_station_chain
            .clone()
            .zip(keys.previous_charging_station.clone())
            .filter(|_| self.certs.rotation.use_previous);
        let current = store
            .charging_station_chain
            .clone()
            .zip(keys.charging_station.clone());
        let (chosen, which) = match (previous, current) {
            (Some(pair), _) => (Some(pair), Presented::Previous),
            (None, current) => (current, Presented::Current),
        };
        if let Some((chain_pem, key_pem)) = chosen {
            // A stored certificate wins over `--tls-cert` / `--tls-key`.
            config.tls.cert_file = None;
            config.tls.key_file = None;
            config.tls.identity_pem = Some(IdentityPem { chain_pem, key_pem });
            self.certs.presented = which;
        }
        let roots = &self.certs.store.roots;
        config.tls.extra_roots_pem = if self.certs.rotation.trusts_fallback(roots.has_fallback()) {
            roots.fallback_pems()
        } else {
            roots.pems(InstallCertificateUse::CsmsRootCertificate)
        };
    }

    /// A connection attempt failed: security events and the choices of the next attempt.
    pub(in crate::station2) fn on_certificate_connect_failure(&mut self, error: &ConnectError) {
        if let Some((event, tech_info)) = failure_event(error) {
            let kind = event.ocpp2_name();
            if self.certs.failure_series.insert(kind) {
                let tech_info = tech_info.to_owned();
                self.raise_security_event_with(kind, Some(&tech_info));
            }
        }
        let class = classify_failure(error);
        if class == FailureClass::ServerCertificate {
            let has_fallback = self.certs.store.roots.has_fallback();
            self.certs
                .rotation
                .on_server_certificate_refused(has_fallback);
            if has_fallback {
                let next = if self.certs.rotation.trusts_fallback(true) {
                    "the fallback root"
                } else {
                    "the new root"
                };
                self.log(
                    LogLevel::Warn,
                    format!("the CSMS certificate was refused; the next attempt trusts {next}"),
                );
            }
        }
        let has_previous = self.certs.store.previous_charging_station_chain.is_some();
        let presented = self.certs.presented;
        if let Some(switch) = self
            .certs
            .rotation
            .on_failure(class, presented, has_previous)
        {
            let next = if switch.to_previous {
                "previous"
            } else {
                "new"
            };
            let why = if switch.refused {
                "the CSMS refused the client certificate".to_owned()
            } else {
                format!("{ALTERNATE_AFTER_FAILURES} failed attempts in a row")
            };
            self.log(
                LogLevel::Warn,
                format!("{why}; the next attempt uses the {next} client certificate"),
            );
        }
    }

    /// A connection attempt succeeded: the failure series ends, the client certificate
    /// alternation settles and the fallback root goes once the new root proved itself.
    pub(in crate::station2) fn on_certificate_connected(&mut self) {
        self.certs.failure_series.clear();
        let used = self.certs.presented;
        let has_previous = self.certs.store.previous_charging_station_chain.is_some();
        let mut changed = false;
        match self.certs.rotation.on_connected(used, has_previous) {
            Settle::Unchanged => {}
            Settle::KeepBoth => self.log(
                LogLevel::Info,
                "connected with the previous client certificate; the new one was not refused and stays"
                    .to_owned(),
            ),
            Settle::DiscardPrevious => {
                self.certs.store.previous_charging_station_chain = None;
                self.certs.keys.previous_charging_station = None;
                changed = true;
                self.log(
                    LogLevel::Info,
                    "the new client certificate works; the previous one was discarded".to_owned(),
                );
            }
            Settle::RestorePrevious => {
                self.certs.store.charging_station_chain =
                    self.certs.store.previous_charging_station_chain.take();
                self.certs.keys.charging_station = self.certs.keys.previous_charging_station.take();
                changed = true;
                self.log(
                    LogLevel::Warn,
                    "the new client certificate did not work; it was discarded and the previous one is used again"
                        .to_owned(),
                );
                self.raise_security_event_with(
                    "DiscardedRenewedClientCertificate",
                    Some("the renewed client certificate could not establish a connection"),
                );
            }
        }
        if self.uses_tls() {
            let roots = &self.certs.store.roots;
            let has_primary = !roots
                .pems(InstallCertificateUse::CsmsRootCertificate)
                .is_empty();
            let has_fallback = roots.has_fallback();
            if self.certs.rotation.on_tls_connected(has_primary)
                && has_fallback
                && self.certs.store.roots.drop_fallback()
            {
                changed = true;
                self.log(
                    LogLevel::Info,
                    "connected with the new CSMS root; the fallback root was removed".to_owned(),
                );
            }
        }
        if changed {
            self.certificates_changed();
        }
    }

    /// A03.FR.02: starts a request for a new charging station certificate when the one in
    /// use (stored, else `--tls-cert`) expires within 30 days, none is requested yet and no
    /// earlier request gave up or was refused (A03.FR.19). Arms the next daily check.
    pub(in crate::station2) fn check_certificate_expiry(&mut self) {
        self.timers.set(TimerKey2::CertExpiry, EXPIRY_CHECK);
        let not_after = if self.has_stored_identity() {
            self.certs
                .store
                .charging_station_chain
                .as_deref()
                .and_then(leaf_not_after)
        } else {
            self.certs.configured.client_expiry()
        };
        let Some(not_after) = not_after else {
            return;
        };
        let left = not_after - self.clock.now_utc();
        if left > chrono::Duration::days(RENEW_BEFORE_DAYS)
            || self.certs.renewal_on_hold
            || self.sign_series_running(CertificateRequestKind::ChargingStation)
            || self.sign_series_running(CertificateRequestKind::Combined)
        {
            return;
        }
        self.log(
            LogLevel::Info,
            format!("the client certificate expires at {not_after}; requesting a new one (A03)"),
        );
        self.start_sign_series(
            CertificateRequestKind::ChargingStation,
            Origin2::Station,
            None,
        );
    }

    /// The daily expiry check.
    pub(in crate::station2) fn on_cert_expiry_timer(&mut self) {
        if self.registration_accepted() && self.link.conn.is_some() {
            self.check_certificate_expiry();
        } else {
            self.timers.set(TimerKey2::CertExpiry, EXPIRY_CHECK);
        }
    }
}
