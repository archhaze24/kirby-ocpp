use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kirby_ocpp_core::text::is_unsafe_char;
use kirby_ocpp_core::ws::charge_point_url;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{OnceCell, mpsc};
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::client::{Response, generate_key};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::handshake::machine::TryParse;
use tokio_tungstenite::tungstenite::http::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_PROTOCOL, UPGRADE,
};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message, Utf8Bytes};
use url::Url;

use crate::{CsmsEvent, DisconnectReason, Frame, Protocol, Reply, UpstreamConfig};

use super::{CLOSE_WRITE_TIMEOUT, Session, SessionCmd, wait_for_stop, wait_until};

const PING_INTERVAL: Duration = Duration::from_secs(30);
const MAX_UPGRADE_HEAD: usize = 16 * 1024;
const MAX_QUEUED_UPSTREAM: usize = 64;
const MAX_FORWARDED_CALLS: usize = 64;
const MAX_PENDING_STATION_TEXT: usize = 64;
static SYSTEM_TLS: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();

trait RelayStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> RelayStream for S {}

pub(super) struct Relay {
    socket: WebSocketStream<Box<dyn RelayStream>>,
    url: String,
    pub ping_at: Instant,
    awaiting_pong: bool,
    // CALLs sent by the station that still need an upstream reply for the state fold.
    forwarded: BTreeMap<String, (String, Utf8Bytes)>,
    // CALLs sent by the upstream share one wire slot with the local CALL queue.
    queued: VecDeque<Utf8Bytes>,
    pub upstream_call: Option<UpstreamCall>,
    upstream_id_counter: u64,
    pub expired_local_id: Option<String>,
}

pub(super) struct UpstreamCall {
    pub frame: Frame,
    original_id: Option<String>,
}

impl Relay {
    async fn connect(
        config: &UpstreamConfig,
        url: Url,
        protocol: Option<&str>,
        authorization: Option<HeaderValue>,
        ws_config: WebSocketConfig,
    ) -> Result<Self, String> {
        let socket = timeout(
            config.connect_timeout,
            connect_socket(&url, config, protocol, authorization, ws_config),
        )
        .await
        .map_err(|_| "upstream handshake timed out".to_owned())??;
        Ok(Self {
            socket,
            url: url.to_string(),
            ping_at: Instant::now() + PING_INTERVAL,
            awaiting_pong: false,
            forwarded: BTreeMap::new(),
            queued: VecDeque::new(),
            upstream_call: None,
            upstream_id_counter: 0,
            expired_local_id: None,
        })
    }

    pub async fn read(&mut self) -> Option<Result<Message, Error>> {
        self.socket.next().await
    }

    async fn send(&mut self, msg: Message, write_timeout: Duration) -> bool {
        matches!(
            timeout(write_timeout, self.socket.send(msg)).await,
            Ok(Ok(()))
        )
    }

    async fn flush(&mut self, write_timeout: Duration) -> bool {
        matches!(
            timeout(write_timeout, self.socket.flush()).await,
            Ok(Ok(()))
        )
    }

    pub async fn close(&mut self, code: u16, write_timeout: Duration) {
        self.send(
            Message::Close(Some(CloseFrame {
                code: CloseCode::from(code),
                reason: "".into(),
            })),
            write_timeout,
        )
        .await;
    }

    /// Sends a ping at each tick while the previous ping has been answered.
    async fn ping(&mut self, write_timeout: Duration) -> bool {
        if self.awaiting_pong
            || !self
                .send(Message::Ping(Vec::new().into()), write_timeout)
                .await
        {
            return false;
        }
        self.awaiting_pong = true;
        self.ping_at = Instant::now() + PING_INTERVAL;
        true
    }

    fn pong(&mut self, payload: &[u8]) {
        if payload.is_empty() {
            self.awaiting_pong = false;
        }
    }

    pub fn remember_forwarded(&mut self, id: String, action: String, text: Utf8Bytes) -> bool {
        if self.forwarded.len() >= MAX_FORWARDED_CALLS && !self.forwarded.contains_key(&id) {
            return false;
        }
        self.forwarded.insert(id, (action, text));
        true
    }

    fn take_forwarded(&mut self, id: &str) -> Option<(String, Utf8Bytes)> {
        self.forwarded.remove(id)
    }

    fn queue_upstream(&mut self, text: Utf8Bytes) -> bool {
        if self.queued.len() == MAX_QUEUED_UPSTREAM {
            return false;
        }
        self.queued.push_back(text);
        true
    }

    pub fn next_upstream_call(&mut self, protocol: Protocol) -> Option<(Utf8Bytes, UpstreamCall)> {
        let mut text = self.queued.pop_front()?;
        let mut frame = Frame::parse_for(protocol, text.as_str()).ok()?;
        let mut original_id = None;
        if let Frame::Call { id, .. } = &mut frame
            && id.starts_with("csms-")
        {
            self.upstream_id_counter += 1;
            let replacement = format!("csms-u{}", self.upstream_id_counter);
            original_id = Some(std::mem::replace(id, replacement));
            // Use the frame serializer for the new ID, preserving the upstream's
            // original spelling and whitespace everywhere else.
            let serialized = frame.to_json_string();
            text = replace_id(text.as_str(), serialized.get(id_range(&serialized)?)?)?;
        }
        Some((text, UpstreamCall { frame, original_id }))
    }
}

/// The byte range of the ID token in a parsed OCPP frame. The first field is
/// an integer, so the first comma always introduces the ID, even for escaped IDs.
fn id_range(text: &str) -> Option<Range<usize>> {
    let (_, after_type) = text.split_once(',')?;
    let id_and_rest = after_type.trim_start();
    let mut tokens = serde_json::Deserializer::from_str(id_and_rest).into_iter::<String>();
    tokens.next()?.ok()?;
    let start = text.len() - id_and_rest.len();
    Some(start..start + tokens.byte_offset())
}

fn replace_id(text: &str, serialized_id: &str) -> Option<Utf8Bytes> {
    let range = id_range(text)?;
    let mut rewritten = text.to_owned();
    rewritten.replace_range(range, serialized_id);
    Some(rewritten.into())
}

fn station_url(base: &Url, station: &str) -> Result<Url, String> {
    charge_point_url(without_userinfo(base.clone()).as_str(), station)
        .map_err(|error| error.to_string())
}

fn without_userinfo(mut url: Url) -> Url {
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url
}

fn sanitize_reason(reason: &str) -> String {
    reason
        .chars()
        .take(200)
        .map(|c| if is_unsafe_char(c) { '?' } else { c })
        .collect()
}

pub(super) fn application_code(code: u16) -> Option<u16> {
    (matches!(code, 1000 | 1001) || (3000..=4999).contains(&code)).then_some(code)
}

async fn connect_socket(
    url: &Url,
    config: &UpstreamConfig,
    protocol: Option<&str>,
    authorization: Option<HeaderValue>,
    ws_config: WebSocketConfig,
) -> Result<WebSocketStream<Box<dyn RelayStream>>, String> {
    let host = url
        .host_str()
        .ok_or_else(|| "upstream URL has no host".to_owned())?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "upstream URL has no port".to_owned())?;
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|error| error.to_string())?;
    let _ = tcp.set_nodelay(true);
    let stream: Box<dyn RelayStream> = if url.scheme() == "wss" {
        let tls = match &config.tls {
            Some(tls) => Arc::clone(tls),
            None => Arc::clone(SYSTEM_TLS.get_or_try_init(system_tls).await?),
        };
        let name = ServerName::try_from(host.to_owned()).map_err(|error| error.to_string())?;
        Box::new(
            TlsConnector::from(tls)
                .connect(name, tcp)
                .await
                .map_err(|error| error.to_string())?,
        )
    } else {
        Box::new(tcp)
    };
    upgrade(stream, url, protocol, authorization, ws_config).await
}

async fn upgrade(
    mut stream: Box<dyn RelayStream>,
    url: &Url,
    protocol: Option<&str>,
    authorization: Option<HeaderValue>,
    ws_config: WebSocketConfig,
) -> Result<WebSocketStream<Box<dyn RelayStream>>, String> {
    // The tungstenite client logs its serialized upgrade request at TRACE, including
    // Authorization. Write the headers directly and reuse its parser and frame codec.
    let key = generate_key();
    let mut authority = url.host_str().unwrap_or_default().to_owned();
    if let Some(port) = url.port() {
        authority.push(':');
        authority.push_str(&port.to_string());
    }
    let mut target = url.path().to_owned();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut request = format!(
        "GET {target} HTTP/1.1\r\n\
         Host: {authority}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n"
    )
    .into_bytes();
    if let Some(protocol) = protocol {
        request.extend_from_slice(b"Sec-WebSocket-Protocol: ");
        request.extend_from_slice(protocol.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    if let Some(authorization) = authorization {
        request.extend_from_slice(b"Authorization: ");
        request.extend_from_slice(authorization.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    request.extend_from_slice(b"\r\n");
    stream
        .write_all(&request)
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())?;

    let (response, tail) = read_upgrade(&mut stream).await?;
    check_upgrade(&response, &key, protocol)?;
    Ok(WebSocketStream::from_partially_read(stream, tail, Role::Client, Some(ws_config)).await)
}

async fn read_upgrade(
    stream: &mut (impl AsyncRead + Unpin),
) -> Result<(Response, Vec<u8>), String> {
    let mut head = Vec::new();
    while head.len() < MAX_UPGRADE_HEAD {
        let mut chunk = [0; 1024];
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("upstream closed during handshake".to_owned());
        }
        head.extend_from_slice(chunk.get(..read).unwrap_or_default());
        if let Some((end, response)) = Response::try_parse(&head)
            .map_err(|_| "invalid upstream upgrade response".to_owned())?
        {
            if end <= MAX_UPGRADE_HEAD {
                return Ok((response, head.split_off(end)));
            }
            break;
        }
    }
    Err("upstream upgrade response too large".to_owned())
}

fn check_upgrade(response: &Response, key: &str, protocol: Option<&str>) -> Result<(), String> {
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!("HTTP error: {}", response.status()));
    }
    let headers = response.headers();
    let upgrades = headers
        .get(UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let connection_upgrades = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    let expected_accept = derive_accept_key(key.as_bytes());
    let accepts = headers
        .get(SEC_WEBSOCKET_ACCEPT)
        .is_some_and(|value| value == expected_accept.as_str());
    if !upgrades
        || !connection_upgrades
        || !accepts
        || headers.contains_key(SEC_WEBSOCKET_EXTENSIONS)
    {
        return Err("invalid upstream upgrade response".to_owned());
    }
    if !headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .map(HeaderValue::as_bytes)
        .eq(protocol.map(str::as_bytes))
    {
        return Err("upstream subprotocol mismatch".to_owned());
    }
    Ok(())
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> Session<S> {
    pub(super) async fn connect_relay(
        &mut self,
        config: &UpstreamConfig,
        authorization: Option<HeaderValue>,
        ws_config: WebSocketConfig,
        commands: &mut mpsc::UnboundedReceiver<SessionCmd>,
    ) -> Result<VecDeque<Utf8Bytes>, DisconnectReason> {
        let url = match station_url(&config.url, &self.station) {
            Ok(url) => url,
            Err(reason) => {
                let url = without_userinfo(config.url.clone());
                return Err(self.upstream_unavailable(url.as_str(), &reason).await);
            }
        };
        let mut stop = self.inner.shutdown.subscribe();
        let protocol = self.subprotocol.clone();
        let mut connect = Box::pin(Relay::connect(
            config,
            url.clone(),
            protocol.as_deref(),
            authorization,
            ws_config,
        ));
        let mut buffered = VecDeque::new();
        loop {
            let deadline = self.next_deadline();
            tokio::select! {
                () = wait_for_stop(&mut stop) => return Err(self.shutdown().await),
                result = &mut connect => {
                    return match result {
                        Ok(relay) => {
                            self.relay = Some(relay);
                            Ok(buffered)
                        }
                        Err(reason) => Err(self.upstream_unavailable(url.as_str(), &reason).await),
                    };
                }
                message = self.socket.next() => match message {
                    Some(Ok(Message::Text(text))) => {
                        if buffered.len() == MAX_PENDING_STATION_TEXT {
                            drop(connect);
                            self.emit_upstream_failure(url.as_str(), "relay queue full");
                            self.close(1011, "relay queue full").await;
                            return Err(DisconnectReason::UpstreamClosed);
                        }
                        self.station_activity();
                        buffered.push_back(text);
                    }
                    message @ (Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                        drop(connect);
                        return Err(self.on_station(message).await.unwrap_or(DisconnectReason::Closed));
                    }
                    message => {
                        self.on_station(message).await;
                    }
                },
                command = commands.recv() => {
                    if let Some(reason) = self.on_command(command).await {
                        return Err(reason);
                    }
                }
                () = wait_until(deadline) => self.expire_calls(),
            }
        }
    }

    pub(super) async fn relay_station_result(
        &mut self,
        text: Utf8Bytes,
        frame: &Frame,
    ) -> Option<DisconnectReason> {
        let relay = self.relay.as_mut()?;
        let call = relay
            .upstream_call
            .as_ref()
            .filter(|call| call.frame.id() == frame.id());
        let text = if let Some(id) = call.and_then(|call| call.original_id.as_deref()) {
            replace_id(text.as_str(), &serde_json::Value::from(id).to_string())?
        } else {
            text
        };
        if matches!(frame, Frame::CallResultError { .. }) {
            return self.send_upstream(text).await;
        }
        if relay.expired_local_id.as_deref() == Some(frame.id()) {
            relay.expired_local_id = None;
            self.slots.set_wire(None);
            return None;
        }
        call?;
        let Frame::Call {
            action,
            payload: request,
            ..
        } = relay.upstream_call.take()?.frame
        else {
            return None;
        };
        match frame {
            Frame::CallResult { payload, .. } => {
                self.inner.track_result(
                    &self.station,
                    Some(self.link_id),
                    self.protocol,
                    &action,
                    &request,
                    payload,
                );
            }
            Frame::CallError { .. } => self
                .inner
                .note_failed_call(&self.station, Some(self.link_id)),
            _ => {}
        }
        self.send_upstream(text).await
    }

    pub(super) async fn on_upstream(
        &mut self,
        message: Option<Result<Message, Error>>,
    ) -> Option<DisconnectReason> {
        let relay = self.relay.as_mut()?;
        let write_timeout = self.inner.config.write_timeout;
        match message {
            Some(Ok(Message::Text(text))) => self.on_upstream_text(text).await,
            Some(Ok(Message::Ping(_))) => {
                if relay.flush(write_timeout).await {
                    None
                } else {
                    Some(self.upstream_closed(1006).await)
                }
            }
            Some(Ok(Message::Pong(payload))) => {
                relay.pong(&payload);
                None
            }
            Some(Ok(Message::Close(frame))) => {
                let code = frame.map_or(1006, |frame| frame.code.into());
                let _ = relay.flush(CLOSE_WRITE_TIMEOUT).await;
                Some(self.upstream_closed(code).await)
            }
            Some(Err(_)) | None => Some(self.upstream_closed(1006).await),
            Some(Ok(_)) => None,
        }
    }

    async fn on_upstream_text(&mut self, text: Utf8Bytes) -> Option<DisconnectReason> {
        let relay = self.relay.as_mut()?;
        let frame = Frame::parse_for(self.protocol, text.as_str()).ok();
        match frame {
            Some(Frame::Call { .. }) => {
                if relay.queue_upstream(text) {
                    None
                } else {
                    Some(self.relay_queue_full().await)
                }
            }
            Some(frame @ (Frame::CallResult { .. } | Frame::CallError { .. })) => {
                if let Some((action, text)) = relay.take_forwarded(frame.id())
                    && let Ok(Frame::Call { payload, .. }) =
                        Frame::parse_for(self.protocol, text.as_str())
                {
                    let reply = match &frame {
                        Frame::CallResult { payload, .. } => Reply::Result(payload.clone()),
                        _ => Reply::Silence,
                    };
                    self.fold_forwarded_call(&action, &payload, &reply);
                }
                self.send_text(text, Some(&frame)).await
            }
            frame => self.send_text(text, frame.as_ref()).await,
        }
    }

    pub(super) async fn send_upstream(&mut self, text: Utf8Bytes) -> Option<DisconnectReason> {
        let relay = self.relay.as_mut()?;
        if relay
            .send(Message::Text(text), self.inner.config.write_timeout)
            .await
        {
            None
        } else {
            Some(self.upstream_closed(1006).await)
        }
    }

    pub(super) async fn ping_upstream(&mut self) -> Option<DisconnectReason> {
        let relay = self.relay.as_mut()?;
        if relay.ping(self.inner.config.write_timeout).await {
            None
        } else {
            Some(self.upstream_closed(1006).await)
        }
    }

    pub(super) async fn relay_queue_full(&mut self) -> DisconnectReason {
        if let Some(relay) = self.relay.as_mut() {
            relay.close(1011, CLOSE_WRITE_TIMEOUT).await;
        }
        self.fail_relay(1011, "relay queue full").await
    }

    async fn upstream_closed(&mut self, code: u16) -> DisconnectReason {
        self.fail_relay(
            application_code(code).unwrap_or(1011),
            &format!("closed by upstream ({code})"),
        )
        .await
    }

    async fn fail_relay(&mut self, code: u16, reason: &str) -> DisconnectReason {
        if let Some(relay) = self.relay.take() {
            self.emit_upstream_failure(&relay.url, reason);
        }
        self.close(code, "upstream closed").await;
        DisconnectReason::UpstreamClosed
    }

    async fn upstream_unavailable(&mut self, url: &str, reason: &str) -> DisconnectReason {
        self.emit_upstream_failure(url, reason);
        self.close(1011, "upstream unavailable").await;
        DisconnectReason::UpstreamClosed
    }

    fn emit_upstream_failure(&self, url: &str, reason: &str) {
        let state = self.inner.lock();
        if state
            .stations
            .get(&self.station)
            .and_then(|record| record.session.as_ref())
            .is_some_and(|session| session.id == self.link_id)
        {
            self.inner.emit(CsmsEvent::UpstreamFailed {
                station: self.station.clone(),
                url: url.to_owned(),
                reason: sanitize_reason(reason),
            });
        }
    }
}

async fn system_tls() -> Result<Arc<ClientConfig>, String> {
    tokio::task::spawn_blocking(|| {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            return Err("no system root certificates found".to_owned());
        }
        let tls =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|error| error.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Ok(Arc::new(tls))
    })
    .await
    .map_err(|error| error.to_string())?
}
