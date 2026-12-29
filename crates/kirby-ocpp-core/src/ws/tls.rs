//! TLS client settings for `wss://` URLs.
//!
//! * Trust: without `ca_file` the platform root store is used. With `ca_file` the
//!   certificates in that file **replace** the system roots, like Node's `ca` option.
//! * `skip_verify` accepts any server certificate and name (testing only). Handshake
//!   signatures are still verified through the crypto provider.
//! * A wildcard server certificate (`*` in a SAN DNS name or in the subject Common Name) is
//!   refused unless `allow_wildcard_certificates` is set (`AllowCentralSystemTLSWildcards`,
//!   `A00.FR.308`/`A00.FR.510`). The refusal is a certificate error like any other.
//! * `cert_file` + `key_file` give a client identity (mutual TLS).
//! * `server_name` overrides the SNI value and the name the certificate is checked against.
//!
//! The provider is always ring, passed explicitly (no process-wide default is installed).

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::sign::{CertifiedKey, Signer, SigningKey, SingleCertAndKey};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore,
    SignatureAlgorithm, SignatureScheme,
};
use url::Url;

use super::{ClientCertificate, ConnectError};
use crate::config::TlsConfig;

/// Builds the rustls client configuration for `tls`, reading the PEM files now.
pub(super) async fn client_config(tls: &TlsConfig) -> Result<Arc<ClientConfig>, ConnectError> {
    connection_config(tls, None).await
}

/// A server may finish the handshake without requesting the configured certificate.
/// Record the leaf only after its key signs CertificateVerify on this connection.
#[derive(Debug)]
struct ClientAuth<T> {
    inner: T,
    leaf: ClientCertificate,
    signed: Arc<OnceLock<ClientCertificate>>,
}

impl SigningKey for ClientAuth<Arc<dyn SigningKey>> {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        Some(Box::new(ClientAuth {
            inner: self.inner.choose_scheme(offered)?,
            leaf: self.leaf,
            signed: Arc::clone(&self.signed),
        }))
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        self.inner.public_key()
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        self.inner.algorithm()
    }
}

impl Signer for ClientAuth<Box<dyn Signer>> {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        let signature = self.inner.sign(message)?;
        let _ = self.signed.set(self.leaf);
        Ok(signature)
    }

    fn scheme(&self) -> SignatureScheme {
        self.inner.scheme()
    }
}

pub(super) async fn connection_config(
    tls: &TlsConfig,
    signed: Option<Arc<OnceLock<ClientCertificate>>>,
) -> Result<Arc<ClientConfig>, ConnectError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| ConnectError::Tls(e.to_string()))?;

    let builder = if tls.skip_verify {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SkipVerification {
                algorithms: provider.signature_verification_algorithms,
            }))
    } else {
        let roots = trust_roots(tls.ca_file.as_deref(), &tls.extra_roots_pem).await?;
        if tls.allow_wildcard_certificates {
            builder.with_root_certificates(roots)
        } else {
            let inner = WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
                .build()
                .map_err(|e| {
                    ConnectError::Tls(format!("cannot build the certificate verifier: {e}"))
                })?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoWildcards { inner }))
        }
    };

    let config = match client_identity(tls).await? {
        Some((chain, key)) => {
            // Use the same key checks and certificate resolver as with_client_auth_cert.
            let mut identity = CertifiedKey::from_der(chain, key, &provider)
                .map_err(|e| ConnectError::Tls(format!("client certificate rejected: {e}")))?;
            if !tls.skip_verify
                && let Some(signed) = signed
                && let Some(leaf) = identity.cert.first()
            {
                identity.key = Arc::new(ClientAuth {
                    inner: identity.key,
                    leaf: ClientCertificate::from_der(leaf),
                    signed,
                });
            }
            builder.with_client_cert_resolver(Arc::new(SingleCertAndKey::from(identity)))
        }
        None => builder.with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

/// The name the server certificate is checked against and sent as SNI: the
/// `server_name` override, else the URL host (without IPv6 brackets).
pub(super) fn server_name(url: &Url, tls: &TlsConfig) -> Result<ServerName<'static>, ConnectError> {
    let name = tls.server_name.clone().unwrap_or_else(|| {
        url.host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    });
    ServerName::try_from(name.clone())
        .map_err(|_| ConnectError::Tls(format!("invalid TLS server name `{name}`")))
}

/// The trust anchors: installed Central System roots (`extra_pem`) and the `ca_file`. Only when
/// both are absent the system roots are used: once a Central System root is installed, a server
/// certificate that chains only to a system root is refused.
async fn trust_roots(
    ca_file: Option<&Path>,
    extra_pem: &[String],
) -> Result<Arc<RootCertStore>, ConnectError> {
    if ca_file.is_none() && extra_pem.is_empty() {
        return native_trust_roots(&NATIVE_ROOTS, load_native_roots).await;
    }

    let mut roots = RootCertStore::empty();
    for pem in extra_pem {
        for certificate in CertificateDer::pem_slice_iter(pem.as_bytes()).flatten() {
            // An unusable installed certificate is skipped; the others still count.
            let _ = roots.add(certificate);
        }
    }
    if let Some(path) = ca_file {
        for certificate in read_certificates(path).await? {
            roots
                .add(certificate)
                .map_err(|e| file_error(path, format!("not a usable CA certificate: {e}")))?;
        }
    }
    Ok(Arc::new(roots))
}

static NATIVE_ROOTS: Mutex<Option<Arc<RootCertStore>>> = Mutex::new(None);

async fn native_trust_roots(
    cache: &'static Mutex<Option<Arc<RootCertStore>>>,
    load: impl FnOnce() -> Result<Arc<RootCertStore>, String> + Send + 'static,
) -> Result<Arc<RootCertStore>, ConnectError> {
    if let Ok(cached) = cache.try_lock()
        && let Some(roots) = cached.as_ref()
    {
        return Ok(Arc::clone(roots));
    }
    tokio::task::spawn_blocking(move || {
        let mut cached = cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(roots) = cached.as_ref() {
            return Ok(Arc::clone(roots));
        }
        let roots = load().map_err(ConnectError::Tls)?;
        *cached = Some(Arc::clone(&roots));
        Ok(roots)
    })
    .await
    .map_err(|e| ConnectError::Tls(format!("cannot load system root certificates: {e}")))?
}

fn load_native_roots() -> Result<Arc<RootCertStore>, String> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        return Err("no system root certificates found; set tls ca_file".to_owned());
    }
    Ok(Arc::new(roots))
}

async fn client_identity(
    tls: &TlsConfig,
) -> Result<Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>, ConnectError> {
    match (&tls.cert_file, &tls.key_file) {
        (None, None) => {
            let Some(identity) = &tls.identity_pem else {
                return Ok(None);
            };
            let chain = CertificateDer::pem_slice_iter(identity.chain_pem.as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| ConnectError::Tls(format!("stored client certificate: {e}")))?;
            let key = PrivateKeyDer::from_pem_slice(identity.key_pem.as_bytes())
                .map_err(|e| ConnectError::Tls(format!("stored client key: {e}")))?;
            Ok(Some((chain, key)))
        }
        (Some(cert_path), Some(key_path)) => {
            let chain = read_certificates(cert_path).await?;
            let bytes = tokio::fs::read(key_path)
                .await
                .map_err(|e| file_error(key_path, e.to_string()))?;
            let key = PrivateKeyDer::from_pem_slice(&bytes)
                .map_err(|e| file_error(key_path, format!("no usable private key: {e}")))?;
            Ok(Some((chain, key)))
        }
        _ => Err(ConnectError::Tls(
            "--tls-cert and --tls-key must be given together".to_owned(),
        )),
    }
}

async fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, ConnectError> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| file_error(path, e.to_string()))?;
    let certificates = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| file_error(path, format!("invalid PEM certificate: {e}")))?;
    if certificates.is_empty() {
        return Err(file_error(path, "no PEM certificates found"));
    }
    Ok(certificates)
}

fn file_error(path: &Path, reason: impl Into<String>) -> ConnectError {
    ConnectError::TlsFile {
        path: path.to_owned(),
        reason: reason.into(),
    }
}

/// Text of the certificate error raised for a wildcard server certificate (the station tells it
/// apart from other certificate errors by this text).
pub(crate) const WILDCARD_REFUSED: &str = "wildcard Central System certificate refused";

#[derive(Debug)]
struct WildcardRefused(&'static str);

impl fmt::Display for WildcardRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for WildcardRefused {}

/// Whether the certificate names a wildcard (`*`) in a SAN DNS name or the subject Common Name.
/// A certificate that cannot be parsed counts as one (fail closed).
fn is_wildcard_certificate(der: &CertificateDer<'_>) -> bool {
    use x509_parser::extensions::GeneralName;
    use x509_parser::prelude::{FromDer, X509Certificate};
    let Ok((_, cert)) = X509Certificate::from_der(der.as_ref()) else {
        return true;
    };
    let in_common_name = cert
        .subject()
        .iter_common_name()
        .any(|cn| cn.as_str().map_or(true, |text| text.contains('*')));
    let in_san = cert
        .subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|san| {
            san.value
                .general_names
                .iter()
                .any(|name| matches!(name, GeneralName::DNSName(dns) if dns.contains('*')))
        });
    in_common_name || in_san
}

/// The normal verifier, plus the refusal of wildcard server certificates.
#[derive(Debug)]
struct NoWildcards {
    inner: Arc<WebPkiServerVerifier>,
}

impl ServerCertVerifier for NoWildcards {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verified = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        if is_wildcard_certificate(end_entity) {
            return Err(rustls::Error::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(WildcardRefused(WILDCARD_REFUSED))),
            )));
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Accepts any certificate chain and name; signatures are still checked.
struct SkipVerification {
    algorithms: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for SkipVerification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SkipVerification").finish_non_exhaustive()
    }
}

impl ServerCertVerifier for SkipVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tls_with_server_name(name: Option<&str>) -> TlsConfig {
        TlsConfig {
            server_name: name.map(str::to_owned),
            ..TlsConfig::default()
        }
    }

    #[test]
    fn server_name_defaults_to_the_url_host() {
        let url = Url::parse("wss://127.0.0.1:9443/ocpp").unwrap();
        let name = server_name(&url, &tls_with_server_name(None)).unwrap();
        assert_eq!(name.to_str(), "127.0.0.1");
    }

    #[test]
    fn server_name_strips_ipv6_brackets() {
        let url = Url::parse("wss://[::1]:9443/ocpp").unwrap();
        let name = server_name(&url, &tls_with_server_name(None)).unwrap();
        assert_eq!(name.to_str(), "::1");
    }

    #[test]
    fn server_name_override_wins() {
        let url = Url::parse("wss://127.0.0.1:9443/ocpp").unwrap();
        let name = server_name(&url, &tls_with_server_name(Some("central.example"))).unwrap();
        assert_eq!(name.to_str(), "central.example");
    }

    #[test]
    fn invalid_server_name_is_a_tls_error() {
        let url = Url::parse("wss://h/ocpp").unwrap();
        let error = server_name(&url, &tls_with_server_name(Some("not a name!"))).unwrap_err();
        assert!(matches!(error, ConnectError::Tls(_)), "{error}");
    }

    #[tokio::test]
    async fn failed_native_root_load_is_retried() {
        static CACHE: Mutex<Option<Arc<RootCertStore>>> = Mutex::new(None);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let first = native_trust_roots(&CACHE, || Err("temporary failure".to_owned())).await;
            assert!(
                matches!(first, Err(ConnectError::Tls(message)) if message == "temporary failure")
            );

            let second = native_trust_roots(&CACHE, || Ok(Arc::new(RootCertStore::empty())))
                .await
                .expect("the second native root load should succeed");
            let third = native_trust_roots(&CACHE, || panic!("successful load must be cached"))
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&second, &third));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn native_trust_roots_share_one_allocation() {
        let roots = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(trust_roots(None, &[]), trust_roots(None, &[]))
        })
        .await
        .unwrap();
        let first = roots.0.unwrap();
        let second = roots.1.unwrap();
        assert!(Arc::ptr_eq(&first, &second), "native roots must be shared");
    }
}
