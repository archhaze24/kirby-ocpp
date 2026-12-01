//! What a failed connection attempt says about the certificates in use: the classifiers behind
//! the security events of a failed attempt, the old/new client certificate alternation and the
//! fallback root (see [`super::rotation`]).
//!
//! Each protocol maps a [`FailureEvent`] to its own event name.

use crate::ws::ConnectError;

/// Why a TLS handshake failed, as far as the security events care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsFailure {
    /// The server only offers a protocol version below TLS 1.2 (`InvalidTLSVersion`).
    Version,
    /// No cipher suite (or key exchange group) in common (`InvalidTLSCipherSuite`).
    CipherSuite,
}

/// Maps the text of a failed TLS handshake to a version or cipher suite failure. Conservative:
/// only the rustls errors that say so. Version: alert `ProtocolVersion`, a server that supports
/// neither TLS 1.2 nor 1.3 or chose a version we disabled. Cipher suite: alerts
/// `HandshakeFailure` and `InsufficientSecurity` (the server's answer to a `ClientHello` when it
/// finds no acceptable parameters; with mutual TLS a missing client certificate can also end in
/// `HandshakeFailure`, which is then misreported), `NoCipherSuitesInCommon`,
/// `NoKxGroupsInCommon`. Anything else (certificate errors, I/O errors) is not classified.
pub fn classify_tls_failure(text: &str) -> Option<TlsFailure> {
    const VERSION: &[&str] = &[
        "received fatal alert: ProtocolVersion",
        "ServerDoesNotSupportTls12Or13",
        "ServerTlsVersionIsDisabledByOurConfig",
    ];
    const CIPHER: &[&str] = &[
        "received fatal alert: HandshakeFailure",
        "received fatal alert: InsufficientSecurity",
        "peer is incompatible: NoCipherSuitesInCommon",
        "peer is incompatible: NoKxGroupsInCommon",
    ];
    if VERSION.iter().any(|m| text.contains(m)) {
        Some(TlsFailure::Version)
    } else if CIPHER.iter().any(|m| text.contains(m)) {
        Some(TlsFailure::CipherSuite)
    } else {
        None
    }
}

/// Whether a failed attempt looks like the server refusing our client certificate (a fatal
/// alert about certificates, from the TLS handshake or right after it under TLS 1.3; an HTTP
/// 401/403 upgrade answer; a close or reset right after the handshake).
/// `HandshakeFailure` is deliberately not counted here.
pub fn is_client_certificate_refusal(error: &ConnectError) -> bool {
    if is_client_certificate_alert(error) {
        return true;
    }
    // The server completed the TLS handshake and then closed or reset the connection
    // before answering the upgrade request (see `ws::handshake::read_head`).
    matches!(error, ConnectError::Handshake(text)
        if !text.contains("received fatal alert")
            && (text.contains("closed before the upgrade response")
                || text.contains("cannot read the upgrade response")))
}

/// The strict form used by the profile fallback (`A05.FR.08`): an HTTP 401/403 upgrade answer
/// or a TLS alert that says the server refused OUR client certificate. Closes, resets,
/// server-certificate errors and generic TLS errors are not evidence about the profile and
/// can be forged by a man in the middle (downgrade resistance).
pub fn is_client_certificate_alert(error: &ConnectError) -> bool {
    const ALERTS: &[&str] = &[
        "BadCertificate",
        "UnsupportedCertificate",
        "CertificateRevoked",
        "CertificateExpired",
        "CertificateUnknown",
        "UnknownCA",
        "CertificateRequired",
        "AccessDenied",
    ];
    let has_alert = |text: &str| {
        ALERTS
            .iter()
            .any(|alert| text.contains(&format!("received fatal alert: {alert}")))
    };
    match error {
        ConnectError::HttpStatus {
            status: 401 | 403, ..
        } => true,
        ConnectError::Handshake(text) | ConnectError::Tls(text) | ConnectError::Network(text) => {
            has_alert(text)
        }
        _ => false,
    }
}

/// Which dimension of the next attempt a failure speaks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// The server certificate was not accepted (root dimension).
    ServerCertificate,
    /// The server refused our client certificate (client certificate dimension).
    ClientRefusal,
    /// Anything else.
    Other,
}

/// Classifies a failed connection attempt.
pub fn classify_failure(error: &ConnectError) -> FailureClass {
    if matches!(error, ConnectError::Tls(text) if text.contains("invalid peer certificate")) {
        FailureClass::ServerCertificate
    } else if is_client_certificate_refusal(error) {
        FailureClass::ClientRefusal
    } else {
        FailureClass::Other
    }
}

/// The security event a failed connection attempt raises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureEvent {
    /// HTTP 401/403 to the upgrade request.
    AuthenticationRejected,
    /// The server certificate was not accepted.
    InvalidServerCertificate,
    /// The server only offers a TLS version below 1.2.
    InvalidTlsVersion,
    /// No cipher suite in common.
    InvalidTlsCipherSuite,
}

impl FailureEvent {
    /// The OCPP 1.6 Security Whitepaper event name.
    pub fn ocpp16_name(self) -> &'static str {
        match self {
            Self::AuthenticationRejected => "FailedToAuthenticateAtCentralSystem",
            Self::InvalidServerCertificate => "InvalidCentralSystemCertificate",
            Self::InvalidTlsVersion => "InvalidTLSVersion",
            Self::InvalidTlsCipherSuite => "InvalidTLSCipherSuite",
        }
    }

    /// The OCPP 2.x event name (`A00.FR.310`/`413` for the server certificate).
    pub fn ocpp2_name(self) -> &'static str {
        match self {
            Self::AuthenticationRejected => "FailedToAuthenticateAtCsms",
            Self::InvalidServerCertificate => "InvalidCsmsCertificate",
            Self::InvalidTlsVersion => "InvalidTLSVersion",
            Self::InvalidTlsCipherSuite => "InvalidTLSCipherSuite",
        }
    }
}

/// The security event of a failed connection attempt and its technical detail (the status
/// line or the TLS error text), or `None` when the failure raises none.
pub fn failure_event(error: &ConnectError) -> Option<(FailureEvent, &str)> {
    match error {
        ConnectError::HttpStatus {
            status: 401 | 403,
            line,
        } => Some((FailureEvent::AuthenticationRejected, line.as_str())),
        ConnectError::Tls(text) if classify_failure(error) == FailureClass::ServerCertificate => {
            Some((FailureEvent::InvalidServerCertificate, text.as_str()))
        }
        ConnectError::Tls(text) => match classify_tls_failure(text) {
            Some(TlsFailure::Version) => Some((FailureEvent::InvalidTlsVersion, text.as_str())),
            Some(TlsFailure::CipherSuite) => {
                Some((FailureEvent::InvalidTlsCipherSuite, text.as_str()))
            }
            None => None,
        },
        _ => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rustls::{AlertDescription, Error, PeerIncompatible};

    use super::*;

    /// The text `ws::Connection::connect` builds for a handshake error.
    fn shown(error: Error) -> String {
        format!("TLS handshake failed: {}", std::io::Error::other(error))
    }

    #[test]
    fn tls_failures_are_classified_conservatively() {
        use TlsFailure::{CipherSuite, Version};
        let alert = |a| shown(Error::AlertReceived(a));
        assert_eq!(
            classify_tls_failure(&alert(AlertDescription::ProtocolVersion)),
            Some(Version)
        );
        assert_eq!(
            classify_tls_failure(&shown(Error::PeerIncompatible(
                PeerIncompatible::ServerDoesNotSupportTls12Or13
            ))),
            Some(Version)
        );
        for a in [
            AlertDescription::HandshakeFailure,
            AlertDescription::InsufficientSecurity,
        ] {
            assert_eq!(classify_tls_failure(&alert(a)), Some(CipherSuite));
        }
        assert_eq!(
            classify_tls_failure(&shown(Error::PeerIncompatible(
                PeerIncompatible::NoCipherSuitesInCommon
            ))),
            Some(CipherSuite)
        );
        // Everything else is not a version or cipher suite problem.
        for other in [
            alert(AlertDescription::BadCertificate),
            alert(AlertDescription::InternalError),
            shown(Error::InvalidCertificate(rustls::CertificateError::Expired)),
            "TLS handshake failed: unexpected end of file".to_owned(),
        ] {
            assert_eq!(classify_tls_failure(&other), None, "{other}");
        }
    }

    #[test]
    fn client_certificate_refusals_are_recognised() {
        let refusal = |a| {
            is_client_certificate_refusal(&ConnectError::Handshake(format!(
                "cannot read the upgrade response: {}",
                std::io::Error::other(Error::AlertReceived(a))
            )))
        };
        assert!(refusal(AlertDescription::UnknownCA));
        assert!(refusal(AlertDescription::BadCertificate));
        assert!(!refusal(AlertDescription::HandshakeFailure));
        assert!(!is_client_certificate_refusal(&ConnectError::Timeout));
        assert!(!is_client_certificate_refusal(&ConnectError::Network(
            "connection refused".to_owned()
        )));
    }

    #[test]
    fn failure_events_map_to_both_protocols() {
        let auth = ConnectError::HttpStatus {
            status: 401,
            line: "HTTP/1.1 401 Unauthorized".to_owned(),
        };
        assert_eq!(
            failure_event(&auth),
            Some((
                FailureEvent::AuthenticationRejected,
                "HTTP/1.1 401 Unauthorized"
            ))
        );
        let server = ConnectError::Tls(shown(Error::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer,
        )));
        let (event, _) = failure_event(&server).unwrap();
        assert_eq!(event, FailureEvent::InvalidServerCertificate);
        assert_eq!(event.ocpp16_name(), "InvalidCentralSystemCertificate");
        assert_eq!(event.ocpp2_name(), "InvalidCsmsCertificate");
        let version = ConnectError::Tls(shown(Error::AlertReceived(
            AlertDescription::ProtocolVersion,
        )));
        assert_eq!(
            failure_event(&version).map(|(e, _)| e.ocpp2_name()),
            Some("InvalidTLSVersion")
        );
        let cipher = ConnectError::Tls(shown(Error::AlertReceived(
            AlertDescription::HandshakeFailure,
        )));
        assert_eq!(
            failure_event(&cipher).map(|(e, _)| e.ocpp16_name()),
            Some("InvalidTLSCipherSuite")
        );
        assert_eq!(failure_event(&ConnectError::Timeout), None);
        assert_eq!(
            failure_event(&ConnectError::HttpStatus {
                status: 500,
                line: "HTTP/1.1 500".to_owned()
            }),
            None
        );
    }
}
