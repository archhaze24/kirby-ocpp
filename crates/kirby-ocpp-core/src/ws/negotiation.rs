//! OCPP 2.x WebSocket subprotocol negotiation check.

use tokio::io::{AsyncRead, AsyncWrite};
use url::Url;

use super::handshake::{UpgradeInfo, upgrade_offering};
use super::{ConnectError, charge_point_url, tcp_connect, tls, tls_connect};
use crate::config::StationConfig;
use crate::ocpp::Protocol;
use crate::platform::time::timeout;

const UNSUPPORTED: &str = "ocpp0.1";

/// Check both offers against the same endpoint. Return the first refusal status
/// only after the CSMS has selected the station protocol on the second attempt.
pub(crate) async fn check_subprotocol_negotiation(config: &StationConfig) -> Result<u16, String> {
    let required = config.protocol.token();
    if !matches!(config.protocol, Protocol::V201 | Protocol::V21)
        || config.ws_subprotocol != required
    {
        return Err("the check requires the standard OCPP 2.0.1 or 2.1 subprotocol".to_owned());
    }
    let url = charge_point_url(&config.url, &config.charge_point_id)
        .map_err(|_| "invalid CSMS URL".to_owned())?;
    let status = match attempt(config, &url, UNSUPPORTED, UNSUPPORTED).await {
        Err(ConnectError::HttpStatus {
            status: code @ (400 | 406 | 426),
            ..
        }) => code,
        other => {
            let actual = other.map_or_else(|e| describe(&e), |()| "HTTP 101".to_owned());
            return Err(format!(
                "offered {UNSUPPORTED}, expected HTTP 400, 406 or 426, got {actual}"
            ));
        }
    };
    let mixed = format!("{UNSUPPORTED},{required}");
    attempt(config, &url, &mixed, required).await.map_err(|e| {
        format!(
            "offered {mixed}, expected HTTP 101 with {required}, got {}",
            describe(&e)
        )
    })?;
    Ok(status)
}

async fn attempt(
    config: &StationConfig,
    url: &Url,
    offered: &str,
    required: &str,
) -> Result<(), ConnectError> {
    timeout(config.call_timeout(), async {
        if url.scheme() == "wss" {
            let client = tls::client_config(&config.tls).await?;
            let stream = tls_connect(url, &config.tls, client).await?;
            upgrade_and_close(stream, url, offered, required).await
        } else {
            upgrade_and_close(tcp_connect(url).await?, url, offered, required).await
        }
    })
    .await
    .map_err(|_| ConnectError::Timeout)?
}

async fn upgrade_and_close<S>(
    stream: S,
    url: &Url,
    offered: &str,
    required: &str,
) -> Result<(), ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let mut info = UpgradeInfo::default();
    let mut socket = upgrade_offering(stream, url, offered, required, &mut info).await?;
    let _ = socket.close(None).await;
    Ok(())
}

/// Omit server text and connection details that could contain credentials.
fn describe(error: &ConnectError) -> String {
    match error {
        ConnectError::HttpStatus { status, .. } => format!("HTTP {status}"),
        ConnectError::SubprotocolMismatch { .. } => {
            "HTTP 101 without a unique matching subprotocol".to_owned()
        }
        ConnectError::Handshake(_) => "an incomplete or invalid WebSocket handshake".to_owned(),
        ConnectError::Tls(_) | ConnectError::TlsFile { .. } => "a TLS error".to_owned(),
        ConnectError::Timeout => "a timeout".to_owned(),
        ConnectError::Network(_) => "a network error".to_owned(),
        ConnectError::InvalidCredentials(_) => "invalid credentials".to_owned(),
        ConnectError::InvalidUrl(_) => "an invalid CSMS URL".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
    use tokio_tungstenite::tungstenite::protocol::Role;
    use uuid::Uuid;

    use super::*;
    use crate::ws::handshake::read_head;

    enum Reply<'a> {
        Close,
        Http(&'a str),
        Upgrade(&'a [&'a str]),
    }

    async fn check(protocol: Protocol, replies: &[Reply<'_>]) -> Result<u16, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let password = Uuid::new_v4().simple().to_string();
        let config = StationConfig {
            protocol,
            ws_subprotocol: protocol.token().to_owned(),
            ..StationConfig::new(format!("ws://CP:{password}@{address}/ocpp?test=1"))
                .with_charge_point_id("CP")
                .with_call_timeout_ms(3000)
        };
        let server = async {
            for (i, reply) in replies.iter().enumerate() {
                let (mut tcp, _) = listener.accept().await.unwrap();
                let bytes = read_head(&mut tcp).await.unwrap();
                let head = String::from_utf8(bytes).unwrap();
                assert!(head.starts_with("GET /ocpp/CP?test=1 HTTP/1.1\r\n"));
                let basic = STANDARD.encode(format!("CP:{password}"));
                assert!(head.contains(&format!("Authorization: Basic {basic}\r\n")));
                let offers = head.lines().filter_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("sec-websocket-protocol")
                        .then(|| value.trim())
                });
                let expected = if i == 0 {
                    "ocpp0.1".to_owned()
                } else {
                    format!("ocpp0.1,{protocol}")
                };
                assert!(offers.eq([expected.as_str()]));
                match reply {
                    Reply::Close => {}
                    Reply::Http(line) => {
                        tcp.write_all(format!("{line}\r\n\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    Reply::Upgrade(values) => {
                        let key = head
                            .lines()
                            .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
                            .unwrap();
                        let accept = derive_accept_key(key.as_bytes());
                        let mut answer = format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                             Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
                        );
                        for value in *values {
                            answer.push_str("Sec-WebSocket-Protocol: ");
                            answer.push_str(value);
                            answer.push_str("\r\n");
                        }
                        answer.push_str("\r\n");
                        tcp.write_all(answer.as_bytes()).await.unwrap();
                        let mut ws =
                            WebSocketStream::from_raw_socket(tcp, Role::Server, None).await;
                        assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
                    }
                }
            }
        };
        timeout(Duration::from_secs(8), async {
            let (result, ()) = tokio::join!(check_subprotocol_negotiation(&config), server);
            result
        })
        .await
        .expect("subprotocol check did not finish")
    }

    #[tokio::test]
    async fn combines_the_offers_only_after_an_http_refusal() {
        for protocol in [Protocol::V201, Protocol::V21] {
            for status in [400, 406, 426] {
                let line = format!("HTTP/1.1 {status} Refused");
                let result = check(
                    protocol,
                    &[Reply::Http(&line), Reply::Upgrade(&[protocol.token()])],
                )
                .await;
                assert_eq!(result, Ok(status));
            }
        }
    }

    #[tokio::test]
    async fn both_upgrades_use_the_station_tls_settings() {
        use crate::config::{IdentityPem, TlsConfig};
        use kirby_ocpp_testkit::{CsmsOptions, MockCsms, SubprotocolPolicy, TlsOpts};

        timeout(Duration::from_secs(10), async {
            let csms = MockCsms::start(CsmsOptions {
                subprotocol: SubprotocolPolicy::Require("ocpp2.1".to_owned()),
                tls: Some(TlsOpts {
                    require_client_cert: true,
                }),
                ..CsmsOptions::default()
            })
            .await
            .unwrap();
            let material = csms.tls_material().unwrap();
            let mut config = StationConfig {
                protocol: Protocol::V21,
                ws_subprotocol: "ocpp2.1".to_owned(),
                tls: TlsConfig {
                    extra_roots_pem: vec![material.ca_cert_pem().to_owned()],
                    identity_pem: Some(IdentityPem {
                        chain_pem: material.client_cert_pem().to_owned(),
                        key_pem: material.client_key_pem().to_owned(),
                    }),
                    server_name: Some("wrong.example".to_owned()),
                    ..TlsConfig::default()
                },
                ..StationConfig::new(csms.url()).with_call_timeout_ms(3000)
            };
            let error = check_subprotocol_negotiation(&config).await.unwrap_err();
            assert!(error.contains("TLS"), "{error}");
            config.tls.server_name = Some("localhost".to_owned());
            assert_eq!(check_subprotocol_negotiation(&config).await, Ok(400));
            let connected = csms
                .wait_for_connection(Duration::from_secs(3))
                .await
                .unwrap();
            assert_eq!(connected.subprotocol.as_deref(), Some("ocpp2.1"));
            assert_eq!(csms.connections(), 1);
            csms.shutdown().await;
        })
        .await
        .expect("TLS subprotocol check did not finish");
    }

    #[tokio::test]
    async fn accepts_only_the_configured_standard_2x_token() {
        for (protocol, token) in [
            (Protocol::V16, "ocpp1.6"),
            (Protocol::V201, "ocpp2.1"),
            (Protocol::V21, "custom"),
        ] {
            let config = StationConfig {
                protocol,
                ws_subprotocol: token.to_owned(),
                ..StationConfig::default()
            };
            let error = check_subprotocol_negotiation(&config).await.unwrap_err();
            assert!(error.contains("standard OCPP"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_broken_connection_or_unrelated_status_is_not_a_refusal() {
        for reply in [
            Reply::Close,
            Reply::Http("untrusted 400 text"),
            Reply::Http("HTTP/1.1 200 OK"),
            Reply::Http("HTTP/1.1 302 Found"),
            Reply::Http("HTTP/1.1 401 untrusted"),
            Reply::Http("HTTP/1.1 403 Forbidden"),
            Reply::Http("HTTP/1.1 404 Not Found"),
            Reply::Http("HTTP/1.1 503 Service Unavailable"),
            Reply::Upgrade(&[]),
            Reply::Upgrade(&["ocpp0.1"]),
        ] {
            let error = check(Protocol::V21, &[reply]).await.unwrap_err();
            assert!(
                error.contains("ocpp0.1") && !error.contains("ocpp2.1"),
                "{error}"
            );
            assert!(!error.contains("untrusted"));
        }
    }

    #[tokio::test]
    async fn the_server_must_select_exactly_one_matching_protocol() {
        for reply in [
            Reply::Close,
            Reply::Http("HTTP/1.1 400 Bad Request"),
            Reply::Upgrade(&[]),
            Reply::Upgrade(&["ocpp0.1"]),
            Reply::Upgrade(&["ocpp2.0.1"]),
            Reply::Upgrade(&["ocpp2.1\u{a0}"]),
            Reply::Upgrade(&["ocpp0.1,ocpp2.1"]),
            Reply::Upgrade(&["ocpp2.1", "ocpp0.1"]),
            Reply::Upgrade(&["ocpp2.1", "ocpp2.1"]),
        ] {
            let error = check(
                Protocol::V21,
                &[Reply::Http("HTTP/1.1 400 Bad Request"), reply],
            )
            .await
            .unwrap_err();
            assert!(error.contains("ocpp0.1,ocpp2.1"), "{error}");
        }
    }
}
