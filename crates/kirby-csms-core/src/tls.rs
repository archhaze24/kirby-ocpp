use std::sync::Arc;

use rustls::ServerConfig;

use crate::error::CsmsError;

/// Builds a server-auth-only rustls configuration from a PEM certificate chain and key.
pub fn server_config_from_pem(
    cert_chain_pem: &[u8],
    private_key_pem: &[u8],
) -> Result<Arc<ServerConfig>, CsmsError> {
    kirby_ocpp_core::ws::server_config_from_pem(cert_chain_pem, private_key_pem)
        .map_err(CsmsError::Tls)
}

/// Builds a rustls configuration that also requires a client certificate from the given CA.
pub fn server_config_with_client_ca(
    cert_chain_pem: &[u8],
    private_key_pem: &[u8],
    client_ca_pem: &[u8],
) -> Result<Arc<ServerConfig>, CsmsError> {
    kirby_ocpp_core::ws::server_config_with_client_ca(
        cert_chain_pem,
        private_key_pem,
        client_ca_pem,
    )
    .map_err(CsmsError::Tls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_pem_is_a_tls_error() {
        assert!(matches!(
            server_config_from_pem(b"nope", b"nope"),
            Err(CsmsError::Tls(_))
        ));
    }
}
