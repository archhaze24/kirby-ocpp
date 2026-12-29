//! The HTTP upgrade to WebSocket, written out by hand.
//!
//! tungstenite fails the handshake (and drops the stream) when the server does not
//! select the offered subprotocol, so a close with 1002 could never be sent. Here
//! the response head is read and checked first: a `101` answer without the requested
//! subprotocol is closed with 1002 and reported as
//! [`ConnectError::SubprotocolMismatch`]. Framing is then tungstenite's.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};

use crate::platform::time::timeout;
use url::Url;
use uuid::Uuid;

use super::ConnectError;

/// Largest HTTP response head accepted from the server.
const MAX_HEAD: usize = 16 * 1024;
/// Bounds the 1002 close sent to a server that did not select the subprotocol.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Non-secret facts about the HTTP upgrade.
#[derive(Debug, Default, Clone)]
pub(super) struct UpgradeInfo {
    /// The sent Basic header matched the station ID and the A_01 password requirements.
    pub basic_auth: bool,
    /// HTTP status of the answer.
    pub status: Option<u16>,
    /// The `Sec-WebSocket-Protocol` header of the answer, control characters removed.
    pub protocol: Option<String>,
}

/// Returns the WebSocket and whether its upgrade sent a matching Basic header.
pub(super) async fn upgrade<S>(
    stream: S,
    url: &Url,
    subprotocol: &str,
) -> Result<(WebSocketStream<S>, bool), ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let mut info = UpgradeInfo::default();
    let ws = upgrade_with_info(stream, url, subprotocol, &mut info).await?;
    Ok((ws, info.basic_auth))
}

/// [`upgrade`] that also reports the server's answer in `info`, failures included.
pub(super) async fn upgrade_with_info<S>(
    stream: S,
    url: &Url,
    subprotocol: &str,
    info: &mut UpgradeInfo,
) -> Result<WebSocketStream<S>, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    upgrade_offering(stream, url, subprotocol, subprotocol, info).await
}

/// A mixed offer still requires a single, exact selection by the CSMS.
pub(super) async fn upgrade_offering<S>(
    mut stream: S,
    url: &Url,
    offered: &str,
    required: &str,
    info: &mut UpgradeInfo,
) -> Result<WebSocketStream<S>, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let key = STANDARD.encode(Uuid::new_v4().as_bytes());
    let (request, basic_auth) = request_head(url, offered, &key);
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| handshake_error(format!("cannot send the upgrade request: {e}")))?;

    let head = parse_head(&read_head(&mut stream).await?)?;
    info.status = Some(head.status);
    let selected = head.selected_protocol();
    info.protocol = selected.map(|value| {
        value
            .chars()
            .filter(|c| !crate::text::is_unsafe_char(*c))
            .take(100)
            .collect()
    });
    if head.status != 101 {
        return Err(ConnectError::HttpStatus {
            status: head.status,
            line: head
                .status_line
                .chars()
                .filter(|c| !crate::text::is_unsafe_char(*c))
                .take(200)
                .collect(),
        });
    }
    let upgrades = head
        .header("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    let connection_upgrades = head.header("connection").is_some_and(|value| {
        value
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
    });
    let accepted =
        head.header("sec-websocket-accept") == Some(derive_accept_key(key.as_bytes()).as_str());
    if !(upgrades && connection_upgrades && accepted) {
        return Err(handshake_error(
            "the upgrade response is not a valid WebSocket handshake",
        ));
    }

    let mut ws =
        WebSocketStream::from_raw_socket(stream, Role::Client, Some(websocket_config())).await;
    if selected != Some(required) {
        let close = CloseFrame {
            code: CloseCode::Protocol,
            reason: "OCPP subprotocol required".into(),
        };
        let _ = timeout(CLOSE_TIMEOUT, ws.close(Some(close))).await;
        return Err(ConnectError::SubprotocolMismatch {
            expected: required.to_owned(),
        });
    }
    info.basic_auth = basic_auth;
    Ok(ws)
}

/// Largest WebSocket message and frame accepted from the CSMS, in bytes. A peer that sends
/// more is disconnected (tungstenite's defaults would take 64 MiB messages).
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_INBOUND_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_INBOUND_MESSAGE_BYTES))
}

fn handshake_error(message: impl Into<String>) -> ConnectError {
    ConnectError::Handshake(message.into())
}

/// The request head: target is the URL path and query exactly as written in the URL
/// (the charge point id is already percent-encoded in the path); userinfo becomes a
/// Basic `Authorization` header and is never part of the target or `Host`.
fn request_head(url: &Url, subprotocol: &str, key: &str) -> (String, bool) {
    let host = url.host_str().unwrap_or_default();
    let host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let mut target = url.path().to_owned();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut head = format!(
        "GET {target} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: {subprotocol}\r\n"
    );
    let mut basic_auth = false;
    if let Some((authorization, matches)) = authorization(url) {
        head.push_str("Authorization: ");
        head.push_str(&authorization);
        head.push_str("\r\n");
        basic_auth = matches;
    }
    head.push_str("\r\n");
    (head, basic_auth)
}

/// Encode the URL userinfo as supplied. A_01 checks the same decoded bytes that go on the wire.
fn authorization(url: &Url) -> Option<(String, bool)> {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    // Basic credentials are bytes: invalid UTF-8 after decoding is passed through as is.
    let mut credentials: Vec<u8> = percent_decode_str(url.username()).collect();
    let station_matches = !credentials.is_empty()
        && !credentials.contains(&b':')
        && url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .is_some_and(|id| percent_decode_str(id).eq(credentials.iter().copied()));
    credentials.push(b':');
    let start = credentials.len();
    credentials.extend(percent_decode_str(url.password().unwrap_or_default()));
    let basic_auth = station_matches
        && credentials.get(start..).is_some_and(|password| {
            password.len() <= 40
                && std::str::from_utf8(password).is_ok_and(crate::ocpp::v2::is_basic_auth_password)
        });
    Some((
        format!("Basic {}", STANDARD.encode(credentials)),
        basic_auth,
    ))
}

/// Reads the response head byte by byte, so no WebSocket frame that follows it
/// in the stream is consumed.
pub(super) async fn read_head<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Vec<u8>, ConnectError> {
    let mut head = Vec::with_capacity(256);
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return Err(handshake_error("the upgrade response head is too large"));
        }
        let read = stream
            .read(&mut byte)
            .await
            .map_err(|e| handshake_error(format!("cannot read the upgrade response: {e}")))?;
        if read == 0 {
            return Err(handshake_error(
                "the connection closed before the upgrade response",
            ));
        }
        head.push(byte[0]);
    }
    Ok(head)
}

struct Head {
    status_line: String,
    status: u16,
    /// Header names lower-cased, values trimmed.
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, lowercase_name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(name, _)| name == lowercase_name)
            .map(|(_, value)| value.as_str())
    }

    fn selected_protocol(&self) -> Option<&str> {
        let mut values = self
            .headers
            .iter()
            .filter(|(name, _)| name == "sec-websocket-protocol");
        let (_, selected) = values.next()?;
        values.next().is_none().then_some(selected.as_str())
    }
}

fn parse_head(bytes: &[u8]) -> Result<Head, ConnectError> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or_default().to_owned();
    let status = status_line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| status_line.strip_prefix("HTTP/1.0 "))
        .and_then(|line| line.split(' ').next())
        .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| handshake_error("malformed HTTP status line"))?;
    let mut headers = Vec::new();
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .filter(|(name, _)| crate::config::is_http_token(name))
            .ok_or_else(|| handshake_error("malformed HTTP response header"))?;
        headers.push((
            name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_owned(),
        ));
    }
    Ok(Head {
        status_line,
        status,
        headers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_head_keeps_query_and_moves_userinfo_into_authorization() {
        let url = Url::parse("ws://user:p%40ss@h:9000/ocpp/CP-1?token=x").unwrap();
        let (head, _) = request_head(&url, "ocpp1.6", "key");
        assert!(head.starts_with("GET /ocpp/CP-1?token=x HTTP/1.1\r\nHost: h:9000\r\n"));
        assert!(
            !head.contains("user:p"),
            "userinfo must not appear in the head"
        );
        let expected = format!("Authorization: Basic {}", STANDARD.encode("user:p@ss"));
        assert!(head.contains(&expected), "{head}");
        assert!(head.ends_with("\r\n\r\n"));
    }

    #[test]
    fn request_head_without_userinfo_has_no_authorization() {
        let url = Url::parse("ws://h/ocpp/CP-1").unwrap();
        let (head, basic_auth) = request_head(&url, "ocpp1.6", "key");
        assert!(!basic_auth);
        assert!(!head.contains("Authorization"));
        assert!(head.contains("Host: h\r\n"));
        assert!(head.contains("Sec-WebSocket-Protocol: ocpp1.6\r\n"));
    }

    #[test]
    fn basic_auth_checks_the_decoded_station_id_and_the_part_6_limits() {
        let mut url = Url::parse("ws://h/ocpp/CP%2D1").unwrap();
        url.set_username("CP-1").unwrap();
        let sent = |url: &Url| request_head(url, "ocpp2.0.1", "key").1;
        assert!(!sent(&url));
        let value = Uuid::new_v4().simple().to_string();
        for (len, accepted) in [(15, false), (16, true), (40, true), (41, false)] {
            let password: String = value.chars().cycle().take(len).collect();
            url.set_password(Some(&password)).unwrap();
            assert_eq!(sent(&url), accepted);
        }
        for suffix in ["%20", "%FF", "!"] {
            url.set_password(Some(&format!("{value}{suffix}"))).unwrap();
            assert!(!sent(&url));
        }
        url.set_password(Some(&format!("{value}%3A"))).unwrap();
        assert!(sent(&url));
        url.set_username("CP-2").unwrap();
        assert!(!sent(&url));
        url.set_username("CP%3A1").unwrap();
        url.set_path("/ocpp/CP%3A1");
        assert!(!sent(&url));
    }

    #[test]
    fn parses_status_and_headers_case_insensitively() {
        let head = parse_head(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSEC-WebSocket-Protocol:  ocpp1.6 \r\n\r\n",
        )
        .unwrap();
        assert_eq!(head.status, 101);
        assert_eq!(head.header("sec-websocket-protocol"), Some("ocpp1.6"));
        assert_eq!(head.header("upgrade"), Some("websocket"));
        assert_eq!(head.header("connection"), None);
    }

    #[test]
    fn malformed_status_line_is_a_handshake_error() {
        for line in [
            "garbage",
            "garbage 400 Bad Request",
            "HTTP/1.1 0400 Bad Request",
        ] {
            assert!(matches!(
                parse_head(format!("{line}\r\n\r\n").as_bytes()),
                Err(ConnectError::Handshake(_))
            ));
        }
    }

    #[test]
    fn malformed_headers_cannot_hide_a_second_protocol() {
        let response =
            b"HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Protocol: ocpp2.1\r\n ,ocpp0.1\r\n\r\n";
        assert!(parse_head(response).is_err());
    }
}
