use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use kirby_ocpp_core::ocpp::frame::{Direction as RecordDirection, FrameRecord};
use kirby_ocpp_core::ocpp::{ErrorCode, Frame, Protocol, SchemaRegistry, redact_secrets};
use kirby_ocpp_core::recording::RecordSink;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, Utf8Bytes};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async_with_config};

use crate::auth::{self, PeerIdentity};
use crate::config::{CsmsConfig, SecurityPolicy, SecurityProfile};
use crate::defaults::{default_reply_for, is_charge_point_action_for};
use crate::error::CsmsError;
use crate::event::{CsmsEvent, Direction, DisconnectReason, FrameEntry, StationInfo};
use crate::fault::{Fault, Reply, Responder};
use crate::gate::{self, RegistrationGate};
use crate::ids;
use crate::observe::{self, MAX_OBSERVED_ID_TAG, Observation, ObserveSender, Observer, SessionId};
use crate::policy::{SubprotocolPolicy, TransactionIdAllocator};
use crate::rules::{FaultInfo, RuleInfo, Scope, Scripted};
use crate::schemas::{EngineSchemas, session_protocol};
use crate::signing::{SignOptions, SignRequest};
use crate::state::{DecodedCall, StationState};

mod deferred;
mod offline;
mod profile;
#[path = "relay.rs"]
mod relay;
mod rotation;

pub use deferred::{DeferredSigning, MAX_DEFERRED_REQUESTS};
use offline::{Admission, Outage};
pub use offline::{OfflineHold, ReconnectTiming};
pub use profile::{ProfileRoute, ProfileWatch};
use relay::Relay;
pub use rotation::PasswordChange;

const SEC_WEBSOCKET_PROTOCOL: HeaderName = HeaderName::from_static("sec-websocket-protocol");
/// Time a new socket gets for the TLS and WebSocket handshakes.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Time sessions get to close their sockets on shutdown before they are aborted.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// Time one close frame may take to be written.
const CLOSE_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Longest timeout of a CALL; larger ones are clamped (keeps the deadline arithmetic safe).
const MAX_CALL_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// Most CALLs that may wait for one station (it answers one at a time); more are refused.
const MAX_QUEUED_CALLS: usize = 1024;
/// Most distinct actions counted per station; further ones are counted as `other`.
const MAX_ACTION_KEYS: usize = 64;
/// Bucket of `received_by_action` for actions beyond [`MAX_ACTION_KEYS`].
const OTHER_ACTION: &str = "other";
/// Longest action name kept as a key of `received_by_action`, in characters; longer names are
/// counted under `other`.
const MAX_ACTION_KEY_CHARS: usize = 64;
/// Longest text kept in a [`CsmsEvent::Malformed`] event.
const MALFORMED_TEXT_CHARS: usize = 512;
/// Close code for injected closes (internal error), as in the test mock.
const CLOSE_CODE_ERROR: u16 = 1011;

/// Entry point: starts a multi-station OCPP 1.6J, 2.0.1 and 2.1 central system.
///
/// # Station identity
///
/// A station's id is the last non-empty segment of the WebSocket URL path, percent-decoded;
/// any prefix is accepted (`/ocpp/CP-1`, `/a/b/CP-1` and `/CP-1` are all station `CP-1`).
/// A second connection with an id that is already connected replaces the old one: the old
/// socket gets a close frame (1000) and [`CsmsEvent::Disconnected`] with
/// [`DisconnectReason::Replaced`] is emitted before [`CsmsEvent::Connected`] for the new one.
///
/// # Outbound CALLs
///
/// OCPP-J allows one outstanding CALL per direction per connection. Calls made with
/// [`CsmsHandle::call`] are queued per station and written one at a time: the next CALL is
/// sent when the previous one was answered, timed out or abandoned. The timeout counts from
/// the moment `call()` is made, so it covers the time spent queued too: a call that waited
/// longer than its timeout fails with [`CsmsError::Timeout`] without being written. Dropping
/// the future of a call cancels it. After the CALL was written the answer is discarded and the
/// session waits at most the default call timeout ([`CsmsConfig::call_timeout`]) more for
/// it; after that the next queued CALL may be written while the station is still working on the
/// abandoned one, and a late answer to it is recorded but ignored.
///
/// # Memory and the registry
///
/// Station records, their state and their frame history are never evicted by the server: a
/// station id stays in the registry (up to [`CsmsConfig::max_stations`]) until
/// [`CsmsHandle::forget`] removes it. Each record is bounded ([`CsmsConfig::history_cap`] frames
/// and [`CsmsConfig::history_bytes_cap`] bytes of history, a bounded number of action
/// counters), but a CSMS that accepts connections from untrusted networks should still call
/// `forget` for stations it no longer wants. The default [`SecurityPolicy`] is unauthenticated
/// (profile 0): anybody who can reach the listener may register stations; use a security
/// profile or a firewall.
///
/// # Example
///
/// ```no_run
/// use kirby_csms_core::{CsmsConfig, CsmsError, CsmsServer, Fault};
/// use serde_json::json;
///
/// # async fn run() -> Result<(), CsmsError> {
/// let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:9000".parse().unwrap())).await?;
/// csms.inject(Fault::call_error("StartTransaction").times(2));
///
/// let mut events = csms.subscribe();
/// let _ = events.recv().await; // CsmsEvent::Connected { station, .. }
///
/// let reply = csms
///     .call("CP-1", "GetConfiguration", json!({ "key": ["HeartbeatInterval"] }))
///     .await?;
/// println!("{}", reply.to_json_string());
/// csms.shutdown().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CsmsServer;

impl CsmsServer {
    /// Binds `config.listen` and starts serving.
    ///
    /// # Errors
    ///
    /// [`CsmsError::Config`] if the security profile needs TLS (2 and 3) and
    /// [`CsmsConfig::tls`] is not set; [`CsmsError::Bind`] if the address is unavailable.
    pub async fn start(config: CsmsConfig) -> Result<CsmsHandle, CsmsError> {
        Self::start_inner(config, None, None, no_init)
            .await
            .map(|(handle, _, ())| handle)
            .map_err(InitError::into_start)
    }

    /// Starts the server with a recorder attached before connections are accepted.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::start`].
    pub async fn start_recorded(
        config: CsmsConfig,
        sink: RecordSink,
    ) -> Result<CsmsHandle, CsmsError> {
        Self::start_inner(config, Some(sink), None, no_init)
            .await
            .map(|(handle, _, ())| handle)
            .map_err(InitError::into_start)
    }

    /// Starts the server with the optional extras of [`StartOptions`], all attached before
    /// connections are accepted. The [`Observer`] is returned when
    /// [`StartOptions::observe`] asked for one.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::start`].
    pub async fn start_with(
        config: CsmsConfig,
        options: StartOptions,
    ) -> Result<(CsmsHandle, Option<Observer>), CsmsError> {
        Self::start_inner(config, options.recording, options.observe, no_init)
            .await
            .map(|(handle, observer, ())| (handle, observer))
            .map_err(InitError::into_start)
    }

    /// Like [`Self::start_with`], and runs `init` on the handle before the first connection is
    /// accepted. The listener is already bound (its address is known), but a station that
    /// connects meanwhile waits in the accept backlog and is served only after `init` returned
    /// `Ok`. Use it for what must be in place for every first CALL and event: rules, faults,
    /// responders and [`CsmsHandle::subscribe`] receivers, whose value `init` returns.
    ///
    /// `init` is plain synchronous code and must not block. If it fails nothing is accepted:
    /// the listener closes and the error comes back as [`InitError::Init`].
    ///
    /// # Errors
    /// [`InitError::Start`] with the errors of [`Self::start`]; [`InitError::Init`] with the
    /// error of `init`.
    pub async fn start_initialized<T, E>(
        config: CsmsConfig,
        options: StartOptions,
        init: impl FnOnce(&CsmsHandle) -> Result<T, E>,
    ) -> Result<(CsmsHandle, Option<Observer>, T), InitError<E>> {
        Self::start_inner(config, options.recording, options.observe, init).await
    }

    async fn start_inner<T, E>(
        config: CsmsConfig,
        recording: Option<RecordSink>,
        observe: Option<usize>,
        init: impl FnOnce(&CsmsHandle) -> Result<T, E>,
    ) -> Result<(CsmsHandle, Option<Observer>, T), InitError<E>> {
        if config.tls.is_none()
            && matches!(
                config.security.profile,
                SecurityProfile::BasicAuthTls | SecurityProfile::MutualTls
            )
        {
            return Err(InitError::Start(CsmsError::Config(format!(
                "security profile {} needs TLS (`tls` is not set)",
                config.security.profile.number()
            ))));
        }
        if config.security.has_empty_key() {
            return Err(InitError::Start(CsmsError::Config(
                "security keys must not be empty".to_owned(),
            )));
        }
        let listener = TcpListener::bind(config.listen)
            .await
            .map_err(|error| InitError::Start(CsmsError::Bind(error)))?;
        let local_addr = listener
            .local_addr()
            .map_err(|error| InitError::Start(CsmsError::Bind(error)))?;
        let acceptor = config.tls.clone().map(TlsAcceptor::from);
        let (events, _) = broadcast::channel(config.event_buffer.max(1));
        let (shutdown, _) = watch::channel(false);
        let (observer_tx, observer) = match observe.map(observe::channel) {
            Some((tx, rx)) => (Some(tx), Some(rx)),
            None => (None, None),
        };
        let inner = Arc::new(Inner {
            local_addr,
            secure: acceptor.is_some(),
            state: Mutex::new(State {
                stations: BTreeMap::new(),
                rotation: rotation::Rotation::default(),
                scripted: Scripted::default(),
                responders: std::collections::HashMap::new(),
                tx_ids: config.transaction_ids.allocator(),
                next_session: 0,
                next_profile_watch: 0,
                frame_seq: unix_micros(),
                history_dropped: 0,
            }),
            config,
            schemas: EngineSchemas::load(),
            recording,
            observer: observer_tx,
            events,
            shutdown,
            next_message: AtomicU64::new(0),
            accept: Mutex::new(None),
        });
        let handle = CsmsHandle { inner };
        // Nothing is accepted yet. On failure the listener is dropped here, closing every
        // socket that waited in its backlog.
        let ready = init(&handle).map_err(InitError::Init)?;
        let task = tokio::spawn(accept_loop(listener, acceptor, Arc::clone(&handle.inner)));
        *handle
            .inner
            .accept
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(task);
        Ok((handle, observer, ready))
    }
}

/// The `init` of the plain start functions: nothing to do.
#[allow(
    clippy::unnecessary_wraps,
    reason = "has the signature of `start_initialized`'s `init`"
)]
fn no_init(_: &CsmsHandle) -> Result<(), CsmsError> {
    Ok(())
}

/// Why [`CsmsServer::start_initialized`] did not start the server.
#[derive(Debug)]
pub enum InitError<E> {
    /// The server could not start; see [`CsmsServer::start`].
    Start(CsmsError),
    /// The `init` function failed. Nothing was accepted.
    Init(E),
}

impl InitError<CsmsError> {
    /// Collapses the error of a start without an `init` that can fail.
    fn into_start(self) -> CsmsError {
        match self {
            Self::Start(error) | Self::Init(error) => error,
        }
    }
}

impl<E: fmt::Display> fmt::Display for InitError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => error.fmt(f),
            Self::Init(error) => error.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for InitError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Start(error) => Some(error),
            Self::Init(error) => Some(error),
        }
    }
}

/// Extras that must be attached before the server accepts its first connection; see
/// [`CsmsServer::start_with`].
#[derive(Debug, Default)]
pub struct StartOptions {
    /// Record every frame of every station.
    pub recording: Option<RecordSink>,
    /// Feed an [`Observer`] with this many pending observations at most. `None` observes
    /// nothing and costs nothing.
    pub observe: Option<usize>,
}

/// Cheap-to-clone handle to a running server. See [`CsmsServer`].
#[derive(Clone)]
pub struct CsmsHandle {
    inner: Arc<Inner>,
}

/// An opaque reference to one connected session on one server.
///
/// A replacement connection gets a different token, even when its station id is unchanged.
#[derive(Clone)]
pub struct ConnectedSession {
    station: String,
    protocol: Option<String>,
    generation: u64,
    server: Weak<Inner>,
}

impl ConnectedSession {
    /// The station id of this session.
    pub fn station(&self) -> &str {
        &self.station
    }

    /// The negotiated WebSocket subprotocol.
    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }

    /// The OCPP version of the negotiated subprotocol; `None` when none was negotiated or the
    /// name is not one this build knows.
    pub fn protocol_kind(&self) -> Option<Protocol> {
        self.protocol.as_deref().and_then(Protocol::from_token)
    }

    /// The identity of this connection in [`Observation`]s.
    pub fn id(&self) -> SessionId {
        SessionId(self.generation)
    }
}

impl fmt::Debug for ConnectedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectedSession")
            .field("station", &self.station)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl PartialEq for ConnectedSession {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation && Weak::ptr_eq(&self.server, &other.server)
    }
}

impl Eq for ConnectedSession {}

impl std::hash::Hash for ConnectedSession {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.generation, state);
        std::hash::Hash::hash(&self.server.as_ptr(), state);
    }
}

impl fmt::Debug for CsmsHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CsmsHandle")
            .field("local_addr", &self.inner.local_addr)
            .field("tls", &self.inner.secure)
            .finish_non_exhaustive()
    }
}

impl CsmsHandle {
    /// The bound socket address (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr
    }

    /// Base URL stations connect to (`ws://addr` or `wss://addr`, no trailing slash).
    /// Append `/<station id>`, optionally behind any path prefix.
    pub fn url(&self) -> String {
        let scheme = if self.inner.secure { "wss" } else { "ws" };
        format!("{scheme}://{}", self.inner.local_addr)
    }

    /// The configured connection security profile.
    pub fn security_profile(&self) -> SecurityProfile {
        self.inner.config.security.profile
    }

    /// Both peers use loopback and no upstream CSMS receives the traffic.
    #[must_use]
    pub fn is_direct_loopback(&self, session: &ConnectedSession) -> bool {
        self.local_addr().ip().is_loopback()
            && self.inner.config.upstream.is_none()
            && self
                .inner
                .lock()
                .stations
                .get(session.station())
                .is_some_and(|rec| {
                    rec.info
                        .remote_addr
                        .is_some_and(|peer| peer.ip().is_loopback())
                        && self.session_token(rec).as_ref() == Some(session)
                })
    }

    /// Whether this listener signs accepted certificate requests automatically.
    #[must_use]
    pub fn signs_certificates(&self) -> bool {
        self.inner.config.signing_ca.is_some()
    }

    /// Sequence of the latest frame on any connection. Suitable as the starting
    /// cursor for [`Self::history_since`] or [`Self::session_with_certificate`].
    #[must_use]
    pub fn frame_cursor(&self) -> u64 {
        self.inner.lock().frame_seq
    }

    /// The current session if it opened after the specified frame sequence and
    /// presented the leaf of this PEM chain on a mutual TLS connection.
    #[must_use]
    pub fn session_with_certificate(
        &self,
        station: &str,
        protocol: Protocol,
        after: u64,
        chain: &str,
    ) -> Option<ConnectedSession> {
        if self.security_profile() != SecurityProfile::MutualTls {
            return None;
        }
        let (_, pem) = x509_parser::pem::parse_x509_pem(chain.as_bytes()).ok()?;
        if pem.label != "CERTIFICATE" {
            return None;
        }
        let expected = leaf_digest(&pem.contents);
        let state = self.inner.lock();
        let rec = state.stations.get(station)?;
        let link = rec.session.as_ref()?;
        if rec.info.subprotocol.as_deref() != Some(protocol.token())
            || link.closing
            || link.opened_after < after
            || link.client_leaf != Some(expected)
        {
            return None;
        }
        self.session_token(rec)
    }

    /// Identity and time of the latest boot on this connection, if the CSMS
    /// accepted it. The station snapshot may still hold a previous session's boot.
    pub fn accepted_boot(
        &self,
        station: &str,
        protocol: Protocol,
    ) -> Option<(SessionId, DateTime<Utc>)> {
        let state = self.inner.lock();
        let rec = state.stations.get(station)?;
        let link = rec.session.as_ref()?;
        if link.closing
            || !link.accepted_boot
            || rec.info.subprotocol.as_deref() != Some(protocol.token())
        {
            return None;
        }
        Some((SessionId(link.id), rec.state.boot.as_ref()?.booted_at))
    }

    /// Whether the configured Basic password meets the OCPP 2.x Part 6 A_01
    /// character and length requirements. Does not expose the password.
    pub fn basic_password_for_a01(&self, station: &str) -> bool {
        let state = self.inner.lock();
        state
            .rotation
            .active_for(station)
            .map_or(&self.inner.config.security, Arc::as_ref)
            .key_for(station)
            .is_some_and(|key| {
                key.len() <= 40 && kirby_ocpp_core::ocpp::v2::is_basic_auth_password(key)
            })
    }

    /// Whether secrets are shown as received ([`CsmsConfig::show_secrets`]); by default frames
    /// and replies handed to callers have them masked.
    pub fn show_secrets(&self) -> bool {
        self.inner.config.show_secrets
    }

    /// Subscribes to server events. See [`CsmsEvent`] for lag behaviour.
    pub fn subscribe(&self) -> broadcast::Receiver<CsmsEvent> {
        self.inner.events.subscribe()
    }

    /// A token for the current connection of a station, or `None` when disconnected.
    pub fn connected_session(&self, station: &str) -> Option<ConnectedSession> {
        let state = self.inner.lock();
        let rec = state.stations.get(station)?;
        self.session_token(rec)
    }

    /// The protocol `station` negotiated; 1.6 for an unknown station, a station without a
    /// subprotocol and a subprotocol name this build does not know.
    pub(crate) fn station_protocol(&self, station: &str) -> Protocol {
        let state = self.inner.lock();
        session_protocol(
            state
                .stations
                .get(station)
                .and_then(|rec| rec.info.subprotocol.as_deref()),
        )
    }

    /// The schemas of `protocol`; `None` for a protocol this build has none for, which
    /// leaves its payloads unchecked.
    pub(crate) fn schemas_for(&self, protocol: Protocol) -> Option<&SchemaRegistry> {
        self.inner.schemas.schemas_for(protocol)
    }

    /// Tokens for every currently connected session.
    pub fn connected_sessions(&self) -> Vec<ConnectedSession> {
        self.inner
            .lock()
            .stations
            .values()
            .filter_map(|rec| self.session_token(rec))
            .collect()
    }

    fn session_token(&self, rec: &StationRec) -> Option<ConnectedSession> {
        Some(ConnectedSession {
            station: rec.info.id.clone(),
            protocol: rec.info.subprotocol.clone(),
            generation: rec.session.as_ref()?.id,
            server: Arc::downgrade(&self.inner),
        })
    }

    /// Every station in the registry (connected or not), ordered by id.
    pub fn stations(&self) -> Vec<StationInfo> {
        self.inner
            .lock()
            .stations
            .values()
            .map(|rec| rec.info.clone())
            .collect()
    }

    /// How many stations the registry holds and how many of them are connected.
    pub fn station_counts(&self) -> (usize, usize) {
        let state = self.inner.lock();
        let connected = state
            .stations
            .values()
            .filter(|rec| rec.info.connected)
            .count();
        (state.stations.len(), connected)
    }

    /// One station of the registry.
    pub fn station(&self, id: &str) -> Option<StationInfo> {
        self.inner
            .lock()
            .stations
            .get(id)
            .map(|rec| rec.info.clone())
    }

    /// The most recent frames of a station (at most `history_cap`), oldest first.
    pub fn history(&self, id: &str) -> Option<Vec<FrameEntry>> {
        self.inner.lock().stations.get(id).map(|rec| {
            rec.history
                .iter()
                .map(|item| FrameEntry::clone(&item.entry))
                .collect()
        })
    }

    /// The protocol state of a station (see [`StationState`]); it survives disconnects and
    /// reconnects and is dropped by [`CsmsHandle::forget`]. A change is announced by
    /// [`CsmsEvent::StateChanged`]; there is no per-station watch channel, which keeps a
    /// thousand idle stations cheap.
    pub fn state(&self, id: &str) -> Option<StationState> {
        self.inner
            .lock()
            .stations
            .get(id)
            .map(|rec| rec.state.clone())
    }

    /// The newest `limit` frames of a station, oldest first (like [`CsmsHandle::history`], but
    /// clones only the tail).
    pub fn history_tail(&self, id: &str, limit: usize) -> Option<Vec<FrameEntry>> {
        self.inner.lock().stations.get(id).map(|rec| {
            let skip = rec.history.len().saturating_sub(limit);
            rec.history
                .iter()
                .skip(skip)
                .map(|item| FrameEntry::clone(&item.entry))
                .collect()
        })
    }

    /// Locate a received CALL event in the retained history. Reusing an id on
    /// another connection cannot associate a new payload with an earlier event.
    #[must_use]
    pub fn received_call(
        &self,
        station: &str,
        at: DateTime<Utc>,
        id: &str,
    ) -> Option<(u64, SessionId, Arc<FrameEntry>)> {
        let state = self.inner.lock();
        let item = state.stations.get(station)?.history.iter().rev().find(|item| {
            item.entry.ts == at && item.entry.direction == Direction::In
                && matches!(&item.entry.frame, Frame::Call { id: found, .. } if found.as_str() == id)
        })?;
        Some((item.seq, item.session, Arc::clone(&item.entry)))
    }

    /// Connection that carried a retained frame, even after the station reconnects.
    /// Use the sequence number from [`Self::history_since`].
    #[must_use]
    pub fn frame_session(&self, id: &str, seq: u64) -> Option<SessionId> {
        let state = self.inner.lock();
        let history = &state.stations.get(id)?.history;
        let index = history.binary_search_by_key(&seq, |item| item.seq).ok()?;
        history.get(index).map(|item| item.session)
    }

    /// Ask one specific connection to close without disturbing a replacement.
    /// Returns false if the session already ended or is closing.
    #[must_use]
    pub fn close_session(&self, id: &str, session: SessionId) -> bool {
        let mut state = self.inner.lock();
        let Some(link) = state
            .stations
            .get_mut(id)
            .and_then(|rec| rec.session.as_mut())
            .filter(|link| link.id == session.0 && !link.closing)
        else {
            return false;
        };
        if link
            .tx
            .send(SessionCmd::Close {
                code: 1001,
                reason: "reconnect requested",
            })
            .is_err()
        {
            return false;
        }
        link.closing = true;
        true
    }

    /// The frames of a station that are newer than the sequence `after` (all of them for
    /// `None`), oldest first, each with its sequence number. Sequence numbers increase over
    /// every station and never repeat during one run. See [`HistoryPage`].
    pub fn history_since(&self, id: &str, after: Option<u64>) -> Option<HistoryPage> {
        let state = self.inner.lock();
        let newest = state.frame_seq;
        state.stations.get(id).map(|rec| {
            let after = after.unwrap_or(0);
            let start = rec.history.partition_point(|item| item.seq <= after);
            HistoryPage {
                frames: rec
                    .history
                    .iter()
                    .skip(start)
                    .map(|item| (item.seq, Arc::clone(&item.entry)))
                    .collect(),
                dropped_through: rec.dropped_seq,
                newest,
            }
        })
    }

    /// How many frames left a station history for good so far (evicted by a cap, or too big
    /// to be kept), over every station of this run.
    pub fn history_dropped(&self) -> u64 {
        self.inner.lock().history_dropped
    }

    /// Up to `limit` transactions of the registry, ordered by station id and then as the
    /// station state holds them, with the station id. `active` keeps only the running
    /// (`Some(true)`) or only the stopped ones, `since` those that started (by the station's
    /// clock) at or after it. The flag is `true` when more matched than `limit`.
    pub fn transactions(
        &self,
        station: Option<&str>,
        active: Option<bool>,
        since: Option<chrono::DateTime<Utc>>,
        limit: usize,
    ) -> (Vec<(String, crate::state::TransactionRow)>, bool) {
        let state = self.inner.lock();
        let mut found = Vec::new();
        let mut more = false;
        for (id, rec) in &state.stations {
            if station.is_some_and(|wanted| wanted != id) {
                continue;
            }
            for tx in rec.state.transaction_rows() {
                let running = tx.status == crate::state::TransactionStatus::Active;
                if active.is_some_and(|wanted| wanted != running)
                    || since.is_some_and(|since| tx.started_at < since)
                {
                    continue;
                }
                if found.len() >= limit {
                    more = true;
                    return (found, more);
                }
                found.push((id.clone(), tx));
            }
        }
        (found, more)
    }

    /// The CALL that `station` owes an answer to and that further calls to it wait for
    /// (including one whose caller gave up); `None` when nothing is outstanding or the station
    /// is not connected. Upstream CALLs in relay mode are not reported.
    pub fn outstanding_call(&self, station: &str) -> Option<OutstandingCall> {
        let slots = {
            let state = self.inner.lock();
            Arc::clone(&state.stations.get(station)?.session.as_ref()?.slots)
        };
        slots.outstanding()
    }

    /// Removes a station from the registry, closing its connection if it has one.
    /// Returns whether the station existed.
    pub fn forget(&self, id: &str) -> bool {
        self.forget_inner(id, false) == Some(true)
    }

    /// Like [`CsmsHandle::forget`], but only when the station has no open connection, decided
    /// atomically with the removal. `Some(true)`: forgotten; `Some(false)`: the station is
    /// connected and was left alone; `None`: unknown station.
    pub fn forget_if_disconnected(&self, id: &str) -> Option<bool> {
        self.forget_inner(id, true)
    }

    fn forget_inner(&self, id: &str, only_disconnected: bool) -> Option<bool> {
        let mut state = self.inner.lock();
        if only_disconnected && state.stations.get(id)?.session.is_some() {
            return Some(false);
        }
        let rec = state.stations.remove(id)?;
        if let Some(session) = rec.session {
            let _ = session.tx.send(SessionCmd::Close {
                code: 1000,
                reason: "station forgotten",
            });
            self.inner.observe(|| Observation::Ended {
                station: id.to_owned(),
                session: SessionId(session.id),
            });
            self.inner.emit(CsmsEvent::Disconnected {
                station: id.to_owned(),
                reason: DisconnectReason::Forgotten,
            });
        }
        self.inner.emit(CsmsEvent::Forgotten {
            station: id.to_owned(),
        });
        Some(true)
    }

    /// Sends a CALL to a connected station and waits for its CALLRESULT or CALLERROR, using
    /// [`CsmsConfig::call_timeout`]. See [`CsmsServer`] for queueing rules.
    pub async fn call(
        &self,
        station: &str,
        action: &str,
        payload: Value,
    ) -> Result<Frame, CsmsError> {
        self.call_timeout(station, action, payload, self.inner.config.call_timeout)
            .await
    }

    /// Like [`CsmsHandle::call`] with an explicit timeout.
    pub async fn call_timeout(
        &self,
        station: &str,
        action: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Frame, CsmsError> {
        self.call_inner(station, action, payload, timeout, CallTarget::Current(None))
            .await
    }

    /// Sends only when `session` is still the station's current connection on this server.
    /// The identity check and enqueue happen under the same registry lock.
    pub async fn call_session_timeout(
        &self,
        session: &ConnectedSession,
        action: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Frame, CsmsError> {
        self.call_inner(
            session.station(),
            action,
            payload,
            timeout,
            CallTarget::Current(Some(session)),
        )
        .await
    }

    /// Signs the station's last `SignCertificate` CSR again with the
    /// [`CsmsConfig::signing_ca`] and sends `CertificateSigned` (the leaf followed by the CA
    /// certificate(s); 2.x echoes the `certificateType`, 2.1 the `requestId`). Fails with
    /// [`CsmsError::NoSigningCa`], [`CsmsError::NoCertificateRequest`] or
    /// [`CsmsError::SigningFailed`] before anything is sent; otherwise like
    /// [`CsmsHandle::call_timeout`], with [`CsmsConfig::call_timeout`] when `timeout` is
    /// `None`.
    pub async fn sign_certificate(
        &self,
        station: &str,
        options: SignOptions,
        timeout: Option<Duration>,
    ) -> Result<Frame, CsmsError> {
        let (request, protocol) = {
            let state = self.inner.lock();
            let rec = state
                .stations
                .get(station)
                .ok_or_else(|| CsmsError::UnknownStation {
                    station: station.to_owned(),
                })?;
            let protocol = session_protocol(rec.info.subprotocol.as_deref());
            (rec.state.certificate_request.clone(), protocol)
        };
        let ca = self
            .inner
            .config
            .signing_ca
            .clone()
            .ok_or(CsmsError::NoSigningCa)?;
        let request = request
            .ok_or_else(|| CsmsError::NoCertificateRequest {
                station: station.to_owned(),
            })?
            .sign_request();
        let chain = ca
            .chain_for(station, protocol, &request, options, Utc::now())
            .map_err(|reason| CsmsError::SigningFailed {
                station: station.to_owned(),
                reason,
            })?;
        let payload = request.certificate_signed(protocol, chain);
        let timeout = timeout.unwrap_or(self.inner.config.call_timeout);
        self.call_timeout(station, "CertificateSigned", payload, timeout)
            .await
    }

    async fn call_inner(
        &self,
        station: &str,
        action: &str,
        payload: Value,
        timeout: Duration,
        target: CallTarget<'_>,
    ) -> Result<Frame, CsmsError> {
        let timeout = timeout.min(MAX_CALL_TIMEOUT);
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(|| Instant::now() + MAX_CALL_TIMEOUT);
        let tracked_payload = StationState::folds_result(action).then(|| payload.clone());
        let (reply, receiver) = oneshot::channel();
        let mut request = CallRequest {
            action: action.to_owned(),
            replacement: None,
            payload,
            timeout,
            deadline,
            reply,
        };
        let (session, protocol) = match target {
            CallTarget::Current(expected) => self.enqueue(station, request, expected)?,
            CallTarget::Password(session, policy) => {
                request.replacement = Some(Arc::downgrade(policy));
                self.enqueue(station, request, Some(session))?
            }
            CallTarget::Reconnect(hold) => {
                let token = hold.resume(Some(request), deadline, timeout).await?;
                (token.generation, session_protocol(token.protocol()))
            }
        };
        // A socket write can keep the session from polling its own deadline.
        let result = match timeout_at(deadline, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CsmsError::ConnectionClosed {
                station: station.to_owned(),
                action: action.to_owned(),
            }),
            Err(_) => Err(CsmsError::Timeout {
                station: station.to_owned(),
                action: action.to_owned(),
                timeout,
            }),
        };
        if let (Some(request), Ok(Frame::CallResult { payload, .. })) = (&tracked_payload, &result)
        {
            self.inner
                .track_result(station, Some(session), protocol, action, request, payload);
        }
        if matches!(
            result,
            Ok(Frame::CallError { .. }) | Err(CsmsError::Timeout { .. })
        ) {
            self.inner.note_failed_call(station, None);
        }
        result
    }

    fn enqueue(
        &self,
        station: &str,
        request: CallRequest,
        expected: Option<&ConnectedSession>,
    ) -> Result<(u64, Protocol), CsmsError> {
        let state = self.inner.lock();
        let rec = state
            .stations
            .get(station)
            .ok_or_else(|| CsmsError::UnknownStation {
                station: station.to_owned(),
            })?;
        let not_connected = || CsmsError::NotConnected {
            station: station.to_owned(),
        };
        let session = rec
            .session
            .as_ref()
            .filter(|s| !s.closing)
            .ok_or_else(not_connected)?;
        if expected.is_some_and(|token| {
            token.generation != session.id
                || !Weak::ptr_eq(&token.server, &Arc::downgrade(&self.inner))
        }) {
            return Err(not_connected());
        }
        let Some(slot) = session.slots.reserve() else {
            // Calls whose callers gave up may hold the slots: have the session drop them.
            if !session.slots.prune.swap(true, Ordering::AcqRel) {
                let _ = session.tx.send(SessionCmd::Prune);
            }
            return Err(CsmsError::QueueFull {
                station: station.to_owned(),
            });
        };
        session
            .tx
            .send(SessionCmd::Call(QueuedCall {
                request,
                _slot: slot,
            }))
            .map_err(|_| not_connected())?;
        Ok((
            session.id,
            session_protocol(rec.info.subprotocol.as_deref()),
        ))
    }

    /// Overrides the default answer for `action` for all stations. Faults still take
    /// precedence. The closure runs outside the internal lock but must not block.
    pub fn respond<F>(&self, action: &str, responder: F)
    where
        F: Fn(&Value) -> Reply + Send + Sync + 'static,
    {
        let responder: Responder = Arc::new(responder);
        self.inner
            .lock()
            .responders
            .insert(action.to_owned(), responder);
    }

    /// Removes the responder for `action`; returns whether there was one.
    pub fn clear_responder(&self, action: &str) -> bool {
        self.inner.lock().responders.remove(action).is_some()
    }

    /// Scripts a fault for the next occurrences of an action, across all stations. Faults
    /// are used in the order injected.
    pub fn inject(&self, fault: Fault) {
        let _ = self.inject_scoped(fault, Scope::global());
    }

    /// Like [`CsmsHandle::inject`], but for one [`Scope`] (a station, a protocol or both).
    /// Returns the id of the stored fault (`None` for a fault with no occurrences). Stores
    /// any fault, without the caps of [`CsmsHandle::try_inject_scoped`].
    pub fn inject_scoped(&self, fault: Fault, scope: Scope) -> Option<String> {
        if fault.remaining == 0 {
            return None;
        }
        self.inner
            .lock()
            .scripted
            .add_fault(fault, scope, false)
            .ok()
    }

    /// Like [`CsmsHandle::inject`], but refuses a fault that would take the stored faults over
    /// 1000 entries or 8 MiB of action and payload text. Only the `try_` methods enforce the
    /// caps: [`CsmsHandle::inject`] (used by the terminal UI) stores any fault.
    pub fn try_inject(&self, fault: Fault) -> Result<(), String> {
        self.try_inject_scoped(fault, Scope::global()).map(|_| ())
    }

    /// Like [`CsmsHandle::try_inject`] for one [`Scope`]; also refuses more than 100 faults
    /// for one station. Returns the id of the fault (an empty string for a fault with no
    /// occurrences, which is not stored).
    pub fn try_inject_scoped(&self, fault: Fault, scope: Scope) -> Result<String, String> {
        if fault.remaining == 0 {
            return Ok(String::new());
        }
        self.inner.lock().scripted.add_fault(fault, scope, true)
    }

    /// Like [`CsmsHandle::try_inject_scoped`], but the fault is listed with `kind` (see
    /// [`FaultInfo::kind`]) instead of the name of its reply: a `result` fault answers with a
    /// regular CALLRESULT, an `invalid_payload` one with a broken one, and both are a
    /// [`Reply::Result`].
    pub fn try_inject_scoped_as(
        &self,
        fault: Fault,
        scope: Scope,
        kind: &'static str,
    ) -> Result<String, String> {
        if fault.remaining == 0 {
            return Ok(String::new());
        }
        self.inner
            .lock()
            .scripted
            .add_fault_as(fault, scope, true, Some(kind))
    }

    /// Number of fault occurrences still waiting to be triggered, over all scopes.
    pub fn faults_remaining(&self) -> usize {
        self.inner.lock().scripted.faults_remaining()
    }

    /// The stored faults in injection order.
    pub fn faults(&self) -> Vec<FaultInfo> {
        self.inner.lock().scripted.faults()
    }

    /// Removes one fault by id; returns whether it was still stored.
    pub fn remove_fault(&self, id: &str) -> bool {
        self.inner.lock().scripted.remove_fault(id)
    }

    /// Sets the fixed CALLRESULT payload for `action` in `scope`, replacing the rule of the
    /// same station (or the same protocol-scoped global rule) and action. A scope with a
    /// station or a protocol is stored as data; refuses a rule beyond 1000 rules, 64 for one
    /// station or 8 MiB of text.
    pub fn respond_scoped(
        &self,
        scope: &Scope,
        action: &str,
        payload: Value,
    ) -> Result<(), String> {
        self.inner.lock().scripted.set_rule(scope, action, payload)
    }

    /// Removes the scoped rule of `station` for `action` (`None`: the global rules with a
    /// protocol for `action`, of every protocol); returns whether there was one.
    pub fn clear_scoped_rule(&self, station: Option<&str>, action: &str) -> bool {
        self.inner.lock().scripted.clear_rule(station, action)
    }

    /// Clears the global rule of `protocol` for `action`; the rules of other protocols stay.
    pub fn clear_global_rule_for_protocol(&self, action: &str, protocol: &str) -> bool {
        self.inner
            .lock()
            .scripted
            .clear_global_rule_for_protocol(action, protocol)
    }

    /// The scoped rule of one station for `action`.
    pub fn scoped_rule(&self, station: &str, action: &str) -> Option<RuleInfo> {
        self.inner.lock().scripted.rule(station, action)
    }

    /// The scoped rules of one station (`Some`) or of every station and the global rules with
    /// a protocol (`None`), sorted by station then action.
    pub fn scoped_rules(&self, station: Option<&str>) -> Vec<RuleInfo> {
        self.inner.lock().scripted.rules(station)
    }

    /// Drops every scoped rule (not the global responders).
    pub fn clear_scoped_rules(&self) {
        self.inner.lock().scripted.clear_rules();
    }

    /// Actions that currently have a responder, sorted.
    pub fn responder_actions(&self) -> Vec<String> {
        let mut actions: Vec<String> = self.inner.lock().responders.keys().cloned().collect();
        actions.sort();
        actions
    }

    /// Drops every scripted fault that has not triggered yet, in every scope.
    pub fn clear_faults(&self) {
        self.inner.lock().scripted.clear_faults();
    }

    /// Stops accepting, closes every connection (close frame 1001) and waits for the
    /// sessions to end (at most a couple of seconds). Calling it again is a no-op.
    pub async fn shutdown(&self) {
        self.inner.shutdown.send_replace(true);
        let task = self
            .inner
            .accept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            let _ = task.await;
        }
        // Sessions that were aborted could not report their end themselves.
        let mut state = self.inner.lock();
        for (id, rec) in &mut state.stations {
            rec.outage = None;
            rec.migration = None;
            if let Some(session) = rec.session.take() {
                self.inner.observe(|| Observation::Ended {
                    station: id.clone(),
                    session: SessionId(session.id),
                });
                rec.info.connected = false;
                rec.info.disconnected_at = Some(Utc::now());
                self.inner.emit(CsmsEvent::Disconnected {
                    station: id.clone(),
                    reason: DisconnectReason::Shutdown,
                });
            }
        }
    }
}

// ---- shared state -----------------------------------------------------------------

struct Inner {
    config: CsmsConfig,
    /// Schemas per protocol, loaded once for this server.
    schemas: EngineSchemas,
    recording: Option<RecordSink>,
    observer: Option<ObserveSender>,
    local_addr: SocketAddr,
    secure: bool,
    state: Mutex<State>,
    events: broadcast::Sender<CsmsEvent>,
    shutdown: watch::Sender<bool>,
    next_message: AtomicU64,
    accept: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    stations: BTreeMap<String, StationRec>,
    rotation: rotation::Rotation,
    /// Faults and scoped rules (per station and protocol), with their ids and caps.
    scripted: Scripted,
    /// Global rules without a protocol: one closure per action.
    responders: std::collections::HashMap<String, Responder>,
    tx_ids: TransactionIdAllocator,
    next_session: u64,
    next_profile_watch: u64,
    /// Sequence of the last frame recorded in any station history. It starts at the start time
    /// in microseconds, so a sequence from an earlier run is smaller than every one of this run.
    frame_seq: u64,
    /// Frames that left a history for good: evicted by a cap, or too big to be kept.
    history_dropped: u64,
}

/// Microseconds since the Unix epoch (0 before it).
fn unix_micros() -> u64 {
    u64::try_from(Utc::now().timestamp_micros()).unwrap_or(0)
}

/// A page of a station's frame history, see [`CsmsHandle::history_since`].
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPage {
    /// Every frame still held that is newer than `after`, oldest first, with its sequence
    /// number.
    pub frames: Vec<(u64, Arc<FrameEntry>)>,
    /// The largest sequence of a frame of this station that left the history without being
    /// kept (0 when none did): a cursor older than this has lost frames.
    pub dropped_through: u64,
    /// The sequence of the newest frame recorded in any history so far.
    pub newest: u64,
}

struct StationRec {
    info: StationInfo,
    history: VecDeque<HistoryItem>,
    /// Sequence of the newest frame of this station that was evicted or not kept.
    dropped_seq: u64,
    /// Sum of `HistoryItem::bytes`.
    history_bytes: usize,
    state: StationState,
    session: Option<SessionLink>,
    /// Reject handshakes started before the last controlled reconnect.
    last_reconnect: u64,
    outage: Option<Box<Outage>>,
    migration: Option<Box<profile::Tracker>>,
}

impl StationRec {
    fn new(id: &str) -> Self {
        Self {
            info: StationInfo {
                id: id.to_owned(),
                connected: false,
                connected_at: None,
                disconnected_at: None,
                remote_addr: None,
                subprotocol: None,
                received_calls: 0,
                received_by_action: BTreeMap::new(),
            },
            history: VecDeque::new(),
            dropped_seq: 0,
            history_bytes: 0,
            state: StationState::default(),
            session: None,
            last_reconnect: 0,
            outage: None,
            migration: None,
        }
    }
}

struct HistoryItem {
    session: SessionId,
    /// Position in the sequence of [`State::frame_seq`].
    seq: u64,
    /// Shared so that a history page copies pointers under the engine lock, not frames.
    entry: Arc<FrameEntry>,
    /// Size of the frame as JSON text.
    bytes: usize,
}

struct SessionLink {
    id: u64,
    opened_after: u64,
    endpoint: profile::Endpoint,
    client_leaf: Option<[u8; 32]>,
    deferred: Option<Box<deferred::Queue>>,
    accepted_boot: bool,
    tx: mpsc::UnboundedSender<SessionCmd>,
    slots: Arc<CallSlots>,
    closing: bool,
}

/// Calls of one session that [`CsmsHandle::call`] accepted and that have not left its queue
/// yet (in the command channel or in the session's queue). Counted at call time, because the
/// channel is unbounded and the session loop may be stuck in a write.
#[derive(Default)]
struct CallSlots {
    used: AtomicUsize,
    /// A `Prune` command is on its way.
    prune: AtomicBool,
    /// The CALL written to the station and not answered yet, as the session last saw it.
    wire: Mutex<Option<WireCall>>,
}

/// What the session publishes about its outstanding CALL.
#[derive(Clone)]
struct WireCall {
    action: String,
    abandoned: bool,
    /// When it stops holding the queue; `None`: only the station's answer releases it.
    deadline: Option<Instant>,
}

/// The CALL a station owes an answer to, which every further CALL to it waits for (OCPP-J
/// allows one outstanding CALL). See [`CsmsHandle::outstanding_call`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutstandingCall {
    /// The action of the CALL.
    pub action: String,
    /// Its caller stopped waiting (a cancelled command, a timeout in relay mode): the CALL
    /// still holds the queue until the station answers or `release_in` passes.
    pub abandoned: bool,
    /// How long it holds the queue at most; `None` when only the station's answer releases
    /// it (relay mode, after a timeout).
    pub release_in: Option<Duration>,
    /// Calls accepted for the station that wait behind it.
    pub queued: usize,
}

impl CallSlots {
    fn set_wire(&self, wire: Option<WireCall>) {
        *self.wire.lock().unwrap_or_else(PoisonError::into_inner) = wire;
    }

    fn outstanding(&self) -> Option<OutstandingCall> {
        let wire = self
            .wire
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let now = Instant::now();
        Some(OutstandingCall {
            action: wire.action,
            abandoned: wire.abandoned,
            release_in: wire
                .deadline
                .map(|deadline| deadline.saturating_duration_since(now)),
            queued: self.used.load(Ordering::Acquire),
        })
    }

    /// Takes a slot, or `None` when [`MAX_QUEUED_CALLS`] are in use.
    fn reserve(self: &Arc<Self>) -> Option<CallSlot> {
        if self.used.fetch_add(1, Ordering::AcqRel) >= MAX_QUEUED_CALLS {
            self.used.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(CallSlot(Arc::clone(self)))
    }
}

/// A taken slot of [`CallSlots`]; freed when dropped.
struct CallSlot(Arc<CallSlots>);

impl Drop for CallSlot {
    fn drop(&mut self) {
        self.0.used.fetch_sub(1, Ordering::AcqRel);
    }
}

enum SessionCmd {
    Call(QueuedCall),
    /// Drop queued calls whose callers gave up.
    Prune,
    Close {
        code: u16,
        reason: &'static str,
    },
}

enum CallTarget<'a> {
    Current(Option<&'a ConnectedSession>),
    Reconnect(&'a OfflineHold),
    Password(&'a ConnectedSession, &'a Arc<SecurityPolicy>),
}

struct CallRequest {
    action: String,
    replacement: Option<Weak<SecurityPolicy>>,
    payload: Value,
    timeout: Duration,
    /// When the call times out, counted from `call()` (queueing included).
    deadline: Instant,
    reply: oneshot::Sender<Result<Frame, CsmsError>>,
}

struct QueuedCall {
    request: CallRequest,
    /// Freed when the call leaves the queue.
    _slot: CallSlot,
}

#[derive(Debug)]
enum RegisterError {
    Shutdown,
    Unavailable(&'static str),
}

#[cfg(test)]
thread_local! {
    static ENGINE_LOCK_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BYTES_PROCESSED_UNDER_LOCK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static AFTER_VALIDATION: TestHook = const { std::cell::RefCell::new(None) };
    static AFTER_FRAME_PREPARATION: TestHook = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
type TestHook = std::cell::RefCell<Option<Box<dyn FnOnce()>>>;

#[cfg(test)]
fn run_hook(hook: &'static std::thread::LocalKey<TestHook>) {
    if let Some(run) = hook.with(std::cell::RefCell::take) {
        run();
    }
}

/// A frame record built outside the engine lock: its time, the recording line, the history
/// entry with its size and the event copy.
struct FrameParts<'a> {
    ts: DateTime<Utc>,
    recording: Option<(&'a RecordSink, kirby_ocpp_core::recording::PreparedFrame)>,
    history: Option<(Frame, usize)>,
    event: Frame,
}

#[cfg(test)]
struct TestStateGuard<'a>(MutexGuard<'a, State>);

#[cfg(test)]
impl std::ops::Deref for TestStateGuard<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        &self.0
    }
}

#[cfg(test)]
impl std::ops::DerefMut for TestStateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.0
    }
}

#[cfg(test)]
impl Drop for TestStateGuard<'_> {
    fn drop(&mut self) {
        ENGINE_LOCK_HELD.set(false);
    }
}

#[cfg(test)]
pub(crate) fn count_locked_bytes(bytes: impl FnOnce() -> usize) {
    if ENGINE_LOCK_HELD.get() {
        BYTES_PROCESSED_UNDER_LOCK.set(BYTES_PROCESSED_UNDER_LOCK.get() + bytes());
    }
}

impl Inner {
    #[cfg(not(test))]
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn lock(&self) -> TestStateGuard<'_> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        ENGINE_LOCK_HELD.set(true);
        TestStateGuard(guard)
    }

    /// Sends an event. Callers hold the state lock where order matters.
    fn emit(&self, event: CsmsEvent) {
        // No receivers is fine.
        let _ = self.events.send(event);
    }

    /// Feeds the observer, if there is one; the closure is not run otherwise. Callers hold
    /// the state lock so that the order matches the registry.
    fn observe(&self, make: impl FnOnce() -> Observation) {
        if let Some(observer) = &self.observer {
            observer.send(make());
        }
    }

    /// Reports boot and transaction observations unless the session was replaced or forgotten.
    fn observe_inbound(
        &self,
        station: &str,
        session_id: u64,
        action: &str,
        request: &Value,
        reply: &Reply,
    ) {
        let Some(observer) = &self.observer else {
            return;
        };
        if !matches!(
            action,
            "BootNotification" | "StartTransaction" | "StopTransaction" | "TransactionEvent"
        ) {
            return;
        }
        let state = self.lock();
        let Some(record) = state.stations.get(station).filter(|record| {
            record
                .session
                .as_ref()
                .is_some_and(|link| link.id == session_id)
        }) else {
            return;
        };
        let session = SessionId(session_id);
        let protocol = session_protocol(record.info.subprotocol.as_deref());
        if action == "TransactionEvent" {
            if protocol != Protocol::V16
                && let Some(event) = Observation::transaction_event(station, session, request)
            {
                observer.send(event);
            }
            return;
        }
        if protocol != Protocol::V16 && action != "BootNotification" {
            return;
        }
        let station = station.to_owned();
        let int = |value: Option<&Value>| {
            value
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
        };
        observer.send(match action {
            "BootNotification" => Observation::Boot {
                station,
                session,
                accepted: matches!(reply, Reply::Result(r) if r.get("status").and_then(Value::as_str) == Some("Accepted")),
            },
            "StartTransaction" => Observation::Start {
                station,
                session,
                connector: request
                    .get("connectorId")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                id_tag: request
                    .get("idTag")
                    .and_then(Value::as_str)
                    .filter(|tag| tag.len() <= MAX_OBSERVED_ID_TAG)
                    .map(str::to_owned),
                transaction_id: match reply {
                    Reply::Result(r) => int(r.get("transactionId")),
                    _ => None,
                },
            },
            _ => Observation::Stop {
                station,
                session,
                transaction_id: int(request.get("transactionId")),
            },
        });
    }

    fn next_message_id(&self) -> String {
        format!(
            "csms-{}",
            self.next_message.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    /// Registers a new connection, replacing an older one with the same id.
    /// Rechecks shutdown, the station limit and temporary outages after the upgrade.
    fn register(
        self: &Arc<Self>,
        id: &str,
        peer: Peer,
        subprotocol: Option<String>,
        admission: Admission,
        tx: mpsc::UnboundedSender<SessionCmd>,
        slots: Arc<CallSlots>,
    ) -> Result<(u64, Option<QueuedCall>), RegisterError> {
        let mut state = self.lock();
        if *self.shutdown.borrow() {
            return Err(RegisterError::Shutdown);
        }
        // A Basic Auth update may have committed between the HTTP request and registration.
        if peer.updated_password != state.rotation.active_for(id).is_some() {
            return Err(RegisterError::Unavailable(
                "credentials changed during the handshake",
            ));
        }
        // The registry can fill up or an outage can start while the upgrade is in progress.
        let current = state
            .admission(id, subprotocol.as_deref(), self.config.max_stations)
            .map_err(RegisterError::Unavailable)?;
        if current != admission {
            return Err(RegisterError::Unavailable("temporary outage"));
        }
        state.next_session += 1;
        let session_id = state.next_session;
        let opened_after = state.frame_seq;
        let rec = state
            .stations
            .entry(id.to_owned())
            .or_insert_with(|| StationRec::new(id));
        let had_session = rec.info.connected_at.is_some();
        if let Some(old) = rec.session.take() {
            let _ = old.tx.send(SessionCmd::Close {
                code: 1000,
                reason: "replaced by a new connection",
            });
            self.observe(|| Observation::Ended {
                station: id.to_owned(),
                session: SessionId(old.id),
            });
            self.emit(CsmsEvent::Disconnected {
                station: id.to_owned(),
                reason: DisconnectReason::Replaced,
            });
        }
        let first = rec.outage.take().and_then(|outage| {
            rec.last_reconnect = session_id;
            outage.connected(self, id, subprotocol.clone(), session_id, &slots)
        });
        if let Some(watch) = rec.migration.take() {
            watch.registered(peer.profile_stamp, session_id);
        }
        rec.session = Some(SessionLink {
            id: session_id,
            opened_after,
            endpoint: peer.endpoint,
            client_leaf: peer.client_leaf,
            deferred: None,
            accepted_boot: false,
            tx,
            slots,
            closing: false,
        });
        rec.info.connected = true;
        rec.info.connected_at = Some(Utc::now());
        rec.info.disconnected_at = None;
        rec.info.remote_addr = Some(peer.addr);
        // A state folded for one protocol means nothing for another (a 1.6 connector map next
        // to a 2.0.1 transaction list would mislead), so a protocol change starts it afresh.
        let protocol_changed = had_session
            && session_protocol(rec.info.subprotocol.as_deref())
                != session_protocol(subprotocol.as_deref());
        rec.info.subprotocol = subprotocol;
        if protocol_changed {
            rec.state = StationState::default();
        }
        self.observe(|| {
            Observation::Connected(ConnectedSession {
                station: id.to_owned(),
                protocol: rec.info.subprotocol.clone(),
                generation: session_id,
                server: Arc::downgrade(self),
            })
        });
        self.emit(CsmsEvent::Connected {
            station: id.to_owned(),
            remote_addr: rec.info.remote_addr,
            subprotocol: rec.info.subprotocol.clone(),
        });
        if protocol_changed {
            self.emit(CsmsEvent::StateChanged {
                station: id.to_owned(),
            });
        }
        Ok((session_id, first))
    }

    /// Marks a session as ended, unless it was replaced or forgotten already.
    fn session_ended(&self, station: &str, session_id: u64, reason: DisconnectReason) {
        let mut state = self.lock();
        let Some(rec) = state.stations.get_mut(station) else {
            return;
        };
        if rec.session.as_ref().map(|s| s.id) != Some(session_id) {
            return;
        }
        rec.session = None;
        rec.info.connected = false;
        rec.info.disconnected_at = Some(Utc::now());
        if let Some(outage) = &mut rec.outage {
            outage.disconnected();
        }
        // Power readings describe a live station; energy and transactions stay.
        let power_dropped = rec.state.went_offline();
        self.observe(|| Observation::Ended {
            station: station.to_owned(),
            session: SessionId(session_id),
        });
        self.emit(CsmsEvent::Disconnected {
            station: station.to_owned(),
            reason,
        });
        if power_dropped {
            self.emit(CsmsEvent::StateChanged {
                station: station.to_owned(),
            });
        }
    }

    /// `subprotocol` is the one the writing session negotiated, not the registry's: a session
    /// that was replaced or forgotten keeps its own.
    fn record_frame(
        &self,
        station: &str,
        subprotocol: Option<&str>,
        session_id: u64,
        direction: Direction,
        frame: &Frame,
    ) {
        let prepared = self.prepare_frame(station, subprotocol, session_id, direction, frame);
        let mut guard = self.lock();
        // A forwarded boot is undecided until the upstream answers.
        if direction == Direction::In {
            Self::note_boot_request(&mut guard, station, session_id, frame);
        }
        self.commit_frame(&mut guard, station, session_id, direction, frame, prepared);
    }

    /// An unanswered, malformed or refused boot invalidates the previous one.
    fn note_boot_request(state: &mut State, station: &str, session_id: u64, frame: &Frame) {
        if matches!(frame, Frame::Call { action, .. } if action == "BootNotification")
            && let Some(link) = state
                .stations
                .get_mut(station)
                .and_then(|rec| rec.session.as_mut())
            && link.id == session_id
        {
            link.accepted_boot = false;
        }
    }

    /// Records an inbound CALL this engine answered and folds it into the station's state
    /// under one lock, so a reader that sees the fold also finds the frame in the history (a
    /// script's `wait_station booted` followed by `history`) and whoever sees the frame (a
    /// script's `wait_call`) also sees its effect.
    fn record_answered_call(
        &self,
        station: &str,
        subprotocol: Option<&str>,
        session_id: u64,
        protocol: Protocol,
        frame: &Frame,
        reply: &Reply,
    ) -> Option<SignRequest> {
        let request = match (frame, reply) {
            (
                Frame::Call {
                    action, payload, ..
                },
                Reply::Result(result),
            ) if self.config.signing_ca.is_some()
                && action == "SignCertificate"
                && result.get("status").and_then(Value::as_str) == Some("Accepted") =>
            {
                SignRequest::decode(protocol, payload)
            }
            _ => None,
        };
        let decoded = match (frame, reply) {
            (
                Frame::Call {
                    action, payload, ..
                },
                Reply::Result(response),
            ) => DecodedCall::decode(protocol, action, payload, response),
            _ => None,
        };
        let prepared = self.prepare_frame(station, subprotocol, session_id, Direction::In, frame);
        let mut guard = self.lock();
        Self::note_boot_request(&mut guard, station, session_id, frame);
        if let Some(call) = decoded {
            self.apply_call(&mut guard, station, session_id, call);
        }
        // A subscriber can issue a batch as soon as the CALL is visible.
        let immediate = request.filter(|req| !guard.defer_accepted(station, session_id, req));
        self.commit_frame(
            &mut guard,
            station,
            session_id,
            Direction::In,
            frame,
            prepared,
        );
        immediate
    }

    /// The parts of a frame record that are built outside the engine lock.
    fn prepare_frame(
        &self,
        station: &str,
        subprotocol: Option<&str>,
        session_id: u64,
        direction: Direction,
        frame: &Frame,
    ) -> FrameParts<'_> {
        let ts = Utc::now();
        let recording = self.recording.as_ref().map(|sink| {
            #[cfg(test)]
            count_locked_bytes(|| frame.to_json_string().len());
            let prepared = RecordSink::prepare_frame(
                Some(station),
                subprotocol,
                session_id,
                &FrameRecord {
                    ts,
                    direction: match direction {
                        Direction::In => RecordDirection::In,
                        Direction::Out => RecordDirection::Out,
                    },
                    msg_id: None,
                    action: None,
                    frame: frame.to_value(),
                },
            );
            (sink, prepared)
        });
        let redacted;
        let visible = if self.config.show_secrets {
            frame
        } else {
            #[cfg(test)]
            count_locked_bytes(|| frame.to_json_string().len());
            redacted = redact_secrets(frame);
            &redacted
        };
        let cap = self.config.history_cap;
        let bytes_cap = self.config.history_bytes_cap;
        let history = (cap > 0).then(|| history_frame(visible, bytes_cap));
        let event = event_frame(visible);

        #[cfg(test)]
        run_hook(&AFTER_FRAME_PREPARATION);
        FrameParts {
            ts,
            recording,
            history,
            event,
        }
    }

    /// Writes a prepared frame into the recording, the station's history and the event
    /// stream; the caller holds the engine lock.
    fn commit_frame(
        &self,
        state: &mut State,
        station: &str,
        session_id: u64,
        direction: Direction,
        frame: &Frame,
        prepared: FrameParts<'_>,
    ) {
        let FrameParts {
            ts,
            recording,
            history,
            event,
        } = prepared;
        let cap = self.config.history_cap;
        let bytes_cap = self.config.history_bytes_cap;
        // Record in engine order, including frames from replaced or forgotten sessions.
        if let Some((sink, prepared)) = recording {
            sink.push_prepared(prepared);
        }
        let Some(rec) = state.stations.get_mut(station) else {
            return;
        };
        if rec.session.as_ref().map(|s| s.id) != Some(session_id) {
            return; // A session that was replaced or forgotten must not write into the record.
        }
        state.frame_seq += 1;
        let seq = state.frame_seq;
        if let (Direction::In, Frame::Call { action, .. }) = (direction, frame) {
            rec.info.received_calls += 1;
            let by_action = &mut rec.info.received_by_action;
            let short =
                action.chars().take(MAX_ACTION_KEY_CHARS + 1).count() <= MAX_ACTION_KEY_CHARS;
            let key =
                if short && (by_action.contains_key(action) || by_action.len() < MAX_ACTION_KEYS) {
                    action.as_str()
                } else {
                    OTHER_ACTION
                };
            *by_action.entry(key.to_owned()).or_insert(0) += 1;
        }
        if let Some((stored, bytes)) = history {
            while rec.history.len() >= cap
                || (rec.history_bytes.saturating_add(bytes) > bytes_cap && !rec.history.is_empty())
            {
                if let Some(old) = rec.history.pop_front() {
                    rec.history_bytes = rec.history_bytes.saturating_sub(old.bytes);
                    rec.dropped_seq = rec.dropped_seq.max(old.seq);
                    state.history_dropped += 1;
                }
            }
            if rec.history_bytes.saturating_add(bytes) <= bytes_cap {
                rec.history_bytes += bytes;
                rec.history.push_back(HistoryItem {
                    session: SessionId(session_id),
                    seq,
                    entry: Arc::new(FrameEntry {
                        ts,
                        direction,
                        frame: stored,
                    }),
                    bytes,
                });
            } else {
                rec.dropped_seq = rec.dropped_seq.max(seq);
                state.history_dropped += 1;
            }
        }
        self.emit(CsmsEvent::Frame {
            station: station.to_owned(),
            ts,
            direction,
            frame: event,
        });
    }

    /// Folds an answered inbound CALL into the station's state.
    ///
    /// `protocol` is the one the answering session negotiated; the fold of another protocol's
    /// state is never touched by it.
    fn track(
        &self,
        station: &str,
        session_id: u64,
        protocol: Protocol,
        action: &str,
        request: &Value,
        reply: &Reply,
    ) {
        let Reply::Result(response) = reply else {
            return;
        };
        let Some(call) = DecodedCall::decode(protocol, action, request, response) else {
            return;
        };
        let mut state = self.lock();
        self.apply_call(&mut state, station, session_id, call);
    }

    /// Folds a decoded CALL into the station's state; the caller holds the engine lock.
    fn apply_call(&self, state: &mut State, station: &str, session_id: u64, call: DecodedCall) {
        let Some(rec) = state.stations.get_mut(station) else {
            return;
        };
        let Some(link) = rec.session.as_mut().filter(|s| s.id == session_id) else {
            return;
        };
        let cap = self.config.transaction_history_cap;
        let now = Utc::now();
        let boot = matches!(
            call,
            DecodedCall::Boot(..) | DecodedCall::V2(_, crate::state201::DecodedCall201::Boot(..))
        );
        if rec.state.apply_decoded(call, now, cap) {
            if boot {
                link.accepted_boot = rec.state.boot.as_ref().is_some_and(|boot| {
                    boot.registration
                        == Some(kirby_ocpp_core::ocpp::types::RegistrationStatus::Accepted)
                });
            }
            self.emit(CsmsEvent::StateChanged {
                station: station.to_owned(),
            });
        }
    }

    fn note_failed_call(&self, station: &str, session_id: Option<u64>) {
        let mut state = self.lock();
        if let Some(rec) = state.stations.get_mut(station)
            && session_id.is_none_or(|id| rec.session.as_ref().is_some_and(|link| link.id == id))
        {
            rec.state.failed_calls += 1;
            self.emit(CsmsEvent::StateChanged {
                station: station.to_owned(),
            });
        }
    }

    /// Folds the answer of a CSMS-originated CALL into the station's state.
    fn track_result(
        &self,
        station: &str,
        session_id: Option<u64>,
        protocol: Protocol,
        action: &str,
        request: &Value,
        response: &Value,
    ) {
        let mut state = self.lock();
        let Some(rec) = state.stations.get_mut(station) else {
            return;
        };
        if session_id.is_none_or(|id| rec.session.as_ref().is_some_and(|link| link.id == id))
            && rec
                .state
                .apply_result(protocol, action, request, response, Utc::now())
        {
            self.emit(CsmsEvent::StateChanged {
                station: station.to_owned(),
            });
        }
    }

    fn relay_reply(&self, station: &str, subprotocol: Option<&str>, action: &str) -> Option<Reply> {
        let mut state = self.lock();
        state
            .scripted
            .take_fault(station, subprotocol, action)
            .or_else(|| {
                state
                    .scripted
                    .rule_payload(station, subprotocol, action)
                    .map(Reply::Result)
            })
    }

    /// Decides the reply to a CALL from `station`: fault (the station's own first, then
    /// global ones), then the `refusal` of the registration gate, then schema validation
    /// (`validate_inbound`), then the station's rule, a global rule with a protocol, a global
    /// responder, then the default; known actions a charge point may not send get
    /// `NotSupported`, unknown ones `NotImplemented`.
    ///
    /// `subprotocol` is the one the asking session negotiated, not the registry's: a session
    /// that was replaced or forgotten keeps its own protocol.
    fn decide(
        &self,
        station: &str,
        subprotocol: Option<&str>,
        protocol: Protocol,
        action: &str,
        payload: &Value,
        refusal: Option<Reply>,
    ) -> Reply {
        let violation = if self.config.validate_inbound {
            #[cfg(test)]
            count_locked_bytes(|| payload.to_string().len());
            self.schemas
                .inbound_violation(protocol, action, payload)
                .map(|(code, errors)| {
                    Reply::Error(code, truncate_chars(&errors, MAX_ERROR_DESCRIPTION))
                })
        } else {
            None
        };
        #[cfg(test)]
        run_hook(&AFTER_VALIDATION);
        let mut state = self.lock();
        if let Some(reply) = state.scripted.take_fault(station, subprotocol, action) {
            return reply;
        }
        if let Some(reply) = refusal {
            return reply;
        }
        if let Some(reply) = violation {
            return reply;
        }
        if let Some(payload) = state.scripted.rule_payload(station, subprotocol, action) {
            return Reply::Result(payload);
        }
        if let Some(responder) = state.responders.get(action).cloned() {
            // Run outside the lock: the closure may call back into the handle.
            drop(state);
            return (*responder)(payload);
        }
        if !is_charge_point_action_for(protocol, action) {
            drop(state);
            return match unhandled_code(protocol, action) {
                ErrorCode::NotSupported => Reply::Error(
                    ErrorCode::NotSupported,
                    format!("action {} is not supported", sanitize_action(action)),
                ),
                code => Reply::Error(
                    code,
                    format!("action {} is not implemented", sanitize_action(action)),
                ),
            };
        }
        let transaction_id = (action == "StartTransaction").then(|| state.tx_ids.allocate());
        drop(state);
        default_reply_for(
            protocol,
            action,
            payload,
            self.config.heartbeat_interval,
            transaction_id,
        )
    }
}

// ---- listener and sessions ----------------------------------------------------------

async fn accept_loop(listener: TcpListener, acceptor: Option<TlsAcceptor>, inner: Arc<Inner>) {
    let mut stop = inner.shutdown.subscribe();
    let mut sessions = JoinSet::new();
    let pending = Arc::new(Semaphore::new(inner.config.max_pending_handshakes));
    loop {
        tokio::select! {
            () = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
            accepted = listener.accept() => match accepted {
                Ok((tcp, peer)) => {
                    // Too many half-open sockets: drop this one (closes it) instead of
                    // letting a single host exhaust file descriptors.
                    if let Ok(permit) = Arc::clone(&pending).try_acquire_owned() {
                        sessions.spawn(serve_tcp(
                            tcp,
                            peer,
                            acceptor.clone(),
                            Arc::clone(&inner),
                            permit,
                        ));
                    }
                }
                // Out of file descriptors and the like: do not spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            },
            Some(_) = sessions.join_next(), if !sessions.is_empty() => {}
        }
    }
    drop(listener);
    // Sessions watch the same flag and close their sockets themselves.
    let _ = timeout(SHUTDOWN_GRACE, async {
        while sessions.join_next().await.is_some() {}
    })
    .await;
    sessions.shutdown().await;
}

fn leaf_digest(der: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    let mut bytes = [0; 32];
    bytes.copy_from_slice(digest.as_ref());
    bytes
}

/// The address and the verified TLS leaf travel together through registration.
#[derive(Clone, Copy)]
struct Peer {
    addr: SocketAddr,
    updated_password: bool,
    endpoint: profile::Endpoint,
    profile_stamp: Option<u64>,
    client_leaf: Option<[u8; 32]>,
}

impl Peer {
    fn new(addr: SocketAddr, leaf: Option<&[u8]>) -> Self {
        Self {
            addr,
            client_leaf: leaf.map(leaf_digest),
            updated_password: false,
            endpoint: profile::Endpoint::Other,
            profile_stamp: None,
        }
    }
}

async fn serve_tcp(
    tcp: TcpStream,
    peer: SocketAddr,
    acceptor: Option<TlsAcceptor>,
    inner: Arc<Inner>,
    handshake: OwnedSemaphorePermit,
) {
    let _ = tcp.set_nodelay(true);
    match acceptor {
        Some(acceptor) => {
            // A failed or stalled TLS handshake is never registered as a connection.
            match timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                Ok(Ok(tls)) => {
                    let leaf = tls
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|chain| chain.first())
                        .map(AsRef::as_ref);
                    let identity = PeerIdentity::from_leaf(leaf);
                    let peer = Peer::new(peer, leaf);
                    run_session(tls, peer, identity, inner, handshake).await;
                }
                // With profile 3 a failed handshake is most likely a missing or untrusted
                // client certificate; say so (other profiles stay quiet about scanners).
                _ if inner.config.security.profile == SecurityProfile::MutualTls => {
                    inner.emit(CsmsEvent::AuthFailed {
                        station: None,
                        remote_addr: peer,
                        reason: "TLS handshake failed".to_owned(),
                    });
                }
                _ => {}
            }
        }
        None => {
            run_session(
                tcp,
                Peer::new(peer, None),
                PeerIdentity::Plain,
                inner,
                handshake,
            )
            .await;
        }
    }
}

struct StationUpgrade<'a> {
    pending: Option<offline::PendingUpgrade<'a>>,
    station: String,
    subprotocol: Option<String>,
    authorization: Option<HeaderValue>,
    admission: Admission,
    updated_password: bool,
    endpoint: profile::Endpoint,
    profile_stamp: Option<u64>,
}

async fn accept_station<S>(
    stream: S,
    peer: SocketAddr,
    identity: PeerIdentity,
    inner: &Inner,
    ws_config: WebSocketConfig,
) -> Option<(
    WebSocketStream<profile::UpgradeStream<S>>,
    StationUpgrade<'_>,
)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let silent = (peer.ip().is_loopback()
        && inner.local_addr.ip().is_loopback()
        && inner.config.security.profile == SecurityProfile::BasicAuthTls)
        .then(|| Arc::new(AtomicBool::new(false)));
    let stream = profile::UpgradeStream::new(stream, silent.clone());
    let mut target = None;
    let mut profile_refusal = None;
    // `ErrorResponse` (the refusal) is large, but its type is fixed by tungstenite's `Callback`.
    #[allow(clippy::result_large_err)]
    let callback = |request: &Request, mut response: Response| -> Result<Response, ErrorResponse> {
        let requested_at = Instant::now();
        let Some(id) = station_id_from_path(request.uri().path()) else {
            // Reported with the fixed phrase only: the id is attacker controlled and unusable.
            inner.emit(CsmsEvent::AuthFailed {
                station: None,
                remote_addr: peer,
                reason: "refused: no valid station id in the URL path (1 to 128 bytes, no control characters)".to_owned(),
            });
            return Err(refusal("no valid charge point id in the URL path"));
        };
        // Selected first so authentication knows the session protocol, but a failed selection is
        // reported only after the credentials passed (bad credentials stay a 401).
        let selection = inner.config.subprotocol.select(&offered_protocols(request));
        let chosen_protocol = selection
            .as_ref()
            .ok()
            .map(|chosen| session_protocol(chosen.as_deref()));
        // The id rule comes before the credentials: a bad id is a 400 whatever they are.
        check_station_id(inner, peer, chosen_protocol, &id)?;
        let binary_key = chosen_protocol == Some(Protocol::V16);
        let updated = inner.lock().rotation.active_for(&id).cloned();
        let security = updated.as_deref().unwrap_or(&inner.config.security);
        if let Err(denied) = auth::check(security, request, &id, &identity, binary_key) {
            inner.emit(CsmsEvent::AuthFailed {
                station: Some(id),
                remote_addr: peer,
                reason: denied.reason.to_owned(),
            });
            return Err(denied.response());
        }
        let chosen = chosen_subprotocol(inner, peer, request, &id, selection)?;
        if let Some(name) = &chosen {
            let value = HeaderValue::from_str(name)
                .map_err(|_| refusal("invalid subprotocol name in configuration"))?;
            response.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, value);
        }
        let authorization = inner
            .config
            .upstream
            .as_ref()
            .and_then(|_| request.headers().get(AUTHORIZATION).cloned());
        let endpoint = profile::Endpoint::of(request.uri().path());
        let (admission, profile_stamp) = {
            let mut state = inner.lock();
            let admission = state
                .admit_upgrade(&id, chosen.as_deref(), inner.config.max_stations)
                .map_err(unavailable)?;
            let stamp = state
                .profile_attempt(&id, chosen.as_deref(), endpoint, requested_at)
                .map_err(|refusal| {
                    match refusal {
                        profile::Refusal::Silent => {
                            if let Some(silent) = &silent {
                                silent.store(true, Ordering::Relaxed);
                            }
                        }
                        profile::Refusal::Cycle(stamp) => {
                            profile_refusal = Some((id.clone(), stamp));
                        }
                        profile::Refusal::Invalid => {}
                    }
                    unavailable("temporary outage")
                })?;
            (admission, stamp)
        };
        target = Some(StationUpgrade {
            pending: offline::PendingUpgrade::new(inner, &id, admission),
            station: id,
            subprotocol: chosen,
            authorization,
            admission,
            updated_password: updated.is_some(),
            endpoint,
            profile_stamp,
        });
        Ok(response)
    };
    let result = timeout(
        HANDSHAKE_TIMEOUT,
        accept_hdr_async_with_config(stream, callback, Some(ws_config)),
    )
    .await;
    if let Some((id, stamp)) = profile_refusal {
        // Tungstenite reports the HTTP error after it flushes the response.
        let sent_at = matches!(result, Ok(Err(WsError::Http(reply)))
            if reply.status() == StatusCode::SERVICE_UNAVAILABLE)
        .then(Instant::now);
        inner.lock().finish_profile_refusal(&id, stamp, sent_at);
        return None;
    }
    Some((result.ok()?.ok()?, target?))
}

async fn run_session<S>(
    stream: S,
    peer: Peer,
    identity: PeerIdentity,
    inner: Arc<Inner>,
    handshake: OwnedSemaphorePermit,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let limit = inner.config.max_message_size;
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let Some((
        socket,
        StationUpgrade {
            pending,
            station,
            subprotocol,
            authorization,
            admission,
            updated_password,
            endpoint,
            profile_stamp,
        },
    )) = accept_station(stream, peer.addr, identity, &inner, ws_config).await
    else {
        return;
    };
    // The socket is established: it no longer counts as a pending handshake.
    drop(handshake);

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let slots = Arc::new(CallSlots::default());
    let protocol = session_protocol(subprotocol.as_deref());
    let (session_id, first) = match inner.register(
        &station,
        Peer {
            updated_password,
            endpoint,
            profile_stamp,
            ..peer
        },
        subprotocol.clone(),
        admission,
        cmd_tx,
        Arc::clone(&slots),
    ) {
        Ok(registered) => registered,
        Err(RegisterError::Shutdown) => return,
        Err(RegisterError::Unavailable(reason)) => {
            // The upgrade is done, so there is no HTTP 503 any more: say it in the close frame.
            let mut socket = socket;
            let close = Message::Close(Some(CloseFrame {
                code: CloseCode::Again,
                reason: reason.into(),
            }));
            let _ = timeout(CLOSE_WRITE_TIMEOUT, socket.send(close)).await;
            return;
        }
    };
    drop(pending);
    // Ends the session in the registry even if the user's responder panics below.
    let mut guard = EndGuard {
        inner: Arc::clone(&inner),
        station: station.clone(),
        link_id: session_id,
        reason: DisconnectReason::Closed,
    };
    let mut session = Session {
        inner: Arc::clone(&inner),
        link_id: session_id,
        protocol,
        subprotocol,
        station,
        socket,
        slots,
        // The session pumps this queue before reading the station's first message.
        queue: first.into_iter().collect(),
        in_flight: None,
        relay: None,
        last_seen: Instant::now(),
        ping_sent: None,
        gate: RegistrationGate::default(),
    };
    let mut commands = cmd_rx;
    let buffered = if let Some(config) = &inner.config.upstream {
        match session
            .connect_relay(config, authorization, ws_config, &mut commands)
            .await
        {
            Ok(buffered) => buffered,
            Err(reason) => {
                guard.reason = reason;
                return;
            }
        }
    } else {
        VecDeque::new()
    };
    guard.reason = session.run(commands, buffered).await;
    if let Some(mut relay) = session.relay.take() {
        relay.close(1000, CLOSE_WRITE_TIMEOUT).await;
    }
}

/// Reports the end of a session when dropped, also while unwinding from a panic.
struct EndGuard {
    inner: Arc<Inner>,
    station: String,
    link_id: u64,
    reason: DisconnectReason,
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        self.inner
            .session_ended(&self.station, self.link_id, self.reason);
    }
}

struct InFlight {
    id: String,
    replacement: Option<Weak<SecurityPolicy>>,
    action: String,
    report_request_id: Option<i32>,
    timeout: Duration,
    deadline: Instant,
    /// The caller dropped its future; the deadline was shortened to the default call timeout.
    abandoned: bool,
    reply: oneshot::Sender<Result<Frame, CsmsError>>,
}

struct Session<S> {
    inner: Arc<Inner>,
    link_id: u64,
    /// The protocol of the negotiated subprotocol (1.6 when none or an unknown one).
    protocol: Protocol,
    /// The negotiated subprotocol name, the scope key of faults and rules.
    subprotocol: Option<String>,
    station: String,
    socket: WebSocketStream<S>,
    slots: Arc<CallSlots>,
    queue: VecDeque<QueuedCall>,
    in_flight: Option<InFlight>,
    relay: Option<Relay>,
    /// When the station last sent anything (a frame of any kind, a pong included).
    last_seen: Instant,
    /// When the outstanding watchdog ping was written; cleared by any inbound message.
    ping_sent: Option<Instant>,
    /// The registration state this session's boot answers left (OCPP 2.x only).
    gate: RegistrationGate,
}

impl<S> Session<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    /// Pumps the socket and the command queue until the session ends. Dropping the session
    /// afterwards fails every queued or in-flight call with `ConnectionClosed`.
    async fn run(
        &mut self,
        mut commands: mpsc::UnboundedReceiver<SessionCmd>,
        mut buffered: VecDeque<Utf8Bytes>,
    ) -> DisconnectReason {
        let mut stop = self.inner.shutdown.subscribe();
        loop {
            if let Some(reason) = self.pump().await {
                return reason;
            }
            let deadline = self.next_deadline();
            let watchdog = self.watchdog_deadline();
            let relay_ping = self.relay.as_ref().map(|relay| relay.ping_at);
            let ended = tokio::select! {
                () = wait_for_stop(&mut stop) => Some(self.shutdown().await),
                inbound = async {
                    match buffered.pop_front() {
                        Some(text) => Some(Ok(Message::Text(text))),
                        None => self.socket.next().await,
                    }
                } => self.on_station(inbound).await,
                upstream = async {
                    match self.relay.as_mut() {
                        Some(relay) => relay.read().await,
                        None => std::future::pending().await,
                    }
                } => self.on_upstream(upstream).await,
                () = wait_until(relay_ping) => self.ping_upstream().await,
                () = wait_until(watchdog) => self.watchdog_fired().await,
                command = commands.recv() => self.on_command(command).await,
                // The caller of the outstanding CALL is gone (its future was dropped): wait at
                // most the default call timeout more for the station, so an abandoned long
                // timeout cannot block the queue for hours. The answer, if it comes, is
                // discarded in `on_text`.
                () = async {
                    match self.in_flight.as_mut() {
                        Some(flight) if !flight.abandoned => flight.reply.closed().await,
                        _ => std::future::pending().await,
                    }
                } => {
                    let grace = self.inner.config.call_timeout.min(MAX_CALL_TIMEOUT);
                    if let Some(flight) = self.in_flight.as_mut() {
                        flight.abandoned = true;
                        flight.deadline = flight.deadline.min(Instant::now() + grace);
                    }
                    self.publish_in_flight();
                    None
                }
                () = wait_until(deadline) => {
                    self.expire_calls();
                    None
                }
            };
            if let Some(reason) = ended {
                return reason;
            }
        }
    }

    fn station_activity(&mut self) {
        self.last_seen = Instant::now();
        self.ping_sent = None;
    }

    async fn on_station(
        &mut self,
        message: Option<Result<Message, WsError>>,
    ) -> Option<DisconnectReason> {
        if matches!(message, Some(Ok(_))) {
            self.station_activity();
        }
        match message {
            Some(Ok(Message::Text(text))) => self.on_text(text).await,
            Some(Ok(Message::Binary(bytes))) => {
                self.inner.emit(CsmsEvent::Malformed {
                    station: self.station.clone(),
                    text: format!(
                        "binary WebSocket message of {} bytes ignored (OCPP-J uses text frames)",
                        bytes.len()
                    ),
                });
                None
            }
            Some(Ok(Message::Close(frame))) => {
                // RFC 6455 5.5.1: answer a Close with a Close. tungstenite queued
                // the reply when it read the frame; flushing writes it.
                let _ = timeout(CLOSE_WRITE_TIMEOUT, self.socket.flush()).await;
                if let Some(mut relay) = self.relay.take() {
                    let code = frame.and_then(|frame| relay::application_code(frame.code.into()));
                    relay.close(code.unwrap_or(1000), CLOSE_WRITE_TIMEOUT).await;
                }
                Some(DisconnectReason::Closed)
            }
            Some(Err(_)) | None => Some(DisconnectReason::Closed),
            Some(Ok(_)) => None,
        }
    }

    async fn shutdown(&mut self) -> DisconnectReason {
        self.close(1001, "server shutting down").await;
        DisconnectReason::Shutdown
    }

    async fn on_command(&mut self, command: Option<SessionCmd>) -> Option<DisconnectReason> {
        match command {
            // `call()` reserved a slot, so the queue cannot outgrow its limit.
            Some(SessionCmd::Call(call)) => {
                self.queue.push_back(call);
                None
            }
            Some(SessionCmd::Prune) => {
                // Callers that gave up hold a slot until they are popped or pruned.
                self.slots.prune.store(false, Ordering::Release);
                self.queue
                    .retain(|queued| !queued.request.reply.is_closed());
                None
            }
            Some(SessionCmd::Close { code, reason }) => {
                self.inner.lock().closing(&self.station, self.link_id);
                self.close(code, reason).await;
                Some(DisconnectReason::Closed)
            }
            None => Some(DisconnectReason::Closed),
        }
    }

    /// When the watchdog next acts: send a ping after `ping_interval` of silence, or give up
    /// `pong_timeout` after a ping. `None` if it is disabled.
    fn watchdog_deadline(&self) -> Option<Instant> {
        let config = &self.inner.config;
        if config.ping_interval.is_zero() {
            return None;
        }
        match self.ping_sent {
            Some(sent) => sent.checked_add(config.pong_timeout),
            None => self.last_seen.checked_add(config.ping_interval),
        }
    }

    async fn watchdog_fired(&mut self) -> Option<DisconnectReason> {
        if self.ping_sent.is_some() {
            return Some(DisconnectReason::PingTimeout);
        }
        let write = self.socket.send(Message::Ping(Vec::new().into()));
        match timeout(self.inner.config.write_timeout, write).await {
            Ok(Ok(())) => {
                self.ping_sent = Some(Instant::now());
                None
            }
            Ok(Err(_)) | Err(_) => Some(DisconnectReason::Closed),
        }
    }

    /// Writes the next queued CALL if none is outstanding.
    async fn pump(&mut self) -> Option<DisconnectReason> {
        if self.in_flight.is_none()
            && let Some(relay) = self.relay.as_mut()
        {
            if relay.upstream_call.is_some() || relay.expired_local_id.is_some() {
                return None;
            }
            if let Some((text, call)) = relay.next_upstream_call(self.protocol) {
                let reason = self.send_text(text, Some(&call.frame)).await;
                if let Some(relay) = self.relay.as_mut() {
                    relay.upstream_call = Some(call);
                }
                return reason;
            }
        }
        while self.in_flight.is_none() {
            let call = self.queue.pop_front()?.request;
            if call.reply.is_closed() {
                continue; // The caller gave up before it was sent.
            }
            if call.deadline <= Instant::now() {
                self.fail_timeout(call.reply, call.action, call.timeout);
                continue;
            }
            let id = self.inner.next_message_id();
            self.gate.csms_call(&call.action, &call.payload);
            let report_request_id =
                StationState::report_request_id(self.protocol, &call.action, &call.payload);
            let frame = Frame::call(id.clone(), call.action.clone(), call.payload);
            // Outstanding from before the write on, so whoever sees the CALL arrive also
            // finds it reported.
            self.in_flight = Some(InFlight {
                id,
                replacement: call.replacement,
                action: call.action,
                report_request_id,
                timeout: call.timeout,
                deadline: call.deadline,
                abandoned: false,
                reply: call.reply,
            });
            self.publish_in_flight();
            if let Some(reason) = self.send(&frame).await {
                // The reply is dropped with the session, which the caller sees as
                // ConnectionClosed.
                return Some(reason);
            }
        }
        None
    }

    /// Publishes the outstanding CALL for [`CsmsHandle::outstanding_call`].
    fn publish_in_flight(&self) {
        self.slots
            .set_wire(self.in_flight.as_ref().map(|flight| WireCall {
                action: flight.action.clone(),
                abandoned: flight.abandoned,
                deadline: Some(flight.deadline),
            }));
    }

    /// The earliest deadline of the outstanding CALL and of the queued ones.
    fn next_deadline(&self) -> Option<Instant> {
        self.in_flight
            .iter()
            .map(|flight| flight.deadline)
            .chain(self.queue.iter().map(|queued| queued.request.deadline))
            .min()
    }

    /// Fails every call (outstanding or queued) whose deadline has passed with a timeout.
    fn expire_calls(&mut self) {
        let now = Instant::now();
        if self
            .in_flight
            .as_ref()
            .is_some_and(|flight| flight.deadline <= now)
            && let Some(flight) = self.in_flight.take()
        {
            if let Some(relay) = self.relay.as_mut() {
                // A timed-out caller is gone, but the station still owes the wire slot a
                // reply. Wait for it before sending the next CALL.
                relay.expired_local_id = Some(flight.id);
                self.slots.set_wire(Some(WireCall {
                    action: flight.action.clone(),
                    abandoned: true,
                    deadline: None,
                }));
            } else {
                self.publish_in_flight();
            }
            self.fail_timeout(flight.reply, flight.action, flight.timeout);
        }
        let mut index = 0;
        while let Some(queued) = self.queue.get(index) {
            if queued.request.deadline <= now {
                if let Some(queued) = self.queue.remove(index) {
                    let queued = queued.request;
                    self.fail_timeout(queued.reply, queued.action, queued.timeout);
                }
            } else {
                index += 1;
            }
        }
    }

    fn fail_timeout(
        &self,
        reply: oneshot::Sender<Result<Frame, CsmsError>>,
        action: String,
        timeout: Duration,
    ) {
        let _ = reply.send(Err(CsmsError::Timeout {
            station: self.station.clone(),
            action,
            timeout,
        }));
    }

    fn record_inbound(&self, frame: &Frame) {
        self.inner.record_frame(
            &self.station,
            self.subprotocol.as_deref(),
            self.link_id,
            Direction::In,
            frame,
        );
    }

    async fn on_text(&mut self, text: Utf8Bytes) -> Option<DisconnectReason> {
        let frame = match Frame::parse_for(self.protocol, text.as_str()) {
            Ok(frame) => frame,
            Err(error) => {
                self.record_malformed(RecordDirection::In, text.as_str());
                self.inner.emit(CsmsEvent::Malformed {
                    station: self.station.clone(),
                    text: malformed_text(text.as_str(), self.inner.config.show_secrets),
                });
                if self.relay.is_some() {
                    return self.send_upstream(text).await;
                }
                // Only a CALL with a readable id gets a FormationViolation (FormatViolation
                // in 2.x); the rest is dropped.
                return match error.reply_for(self.protocol) {
                    Some(reply) => self.send(&reply).await,
                    None => None,
                };
            }
        };
        if matches!(frame, Frame::Call { .. }) {
            return self.on_station_call(text, frame).await;
        }
        self.record_inbound(&frame);
        match frame {
            Frame::CallResult { .. } | Frame::CallError { .. } => {
                if self
                    .in_flight
                    .as_ref()
                    .is_some_and(|flight| flight.id == frame.id())
                    && let Some(flight) = self.in_flight.take()
                {
                    self.publish_in_flight();
                    return self.complete_call(flight, frame).await;
                }
                self.relay_station_result(text, &frame).await
            }
            Frame::Send {
                action, payload, ..
            } => {
                if self.relay.is_some() {
                    return self.send_upstream(text).await;
                }
                // Never answered, not even with an error; it touches no CALL bookkeeping.
                if let Some(reason) = self.send_violation(&action, &payload) {
                    self.inner.emit(CsmsEvent::Malformed {
                        station: self.station.clone(),
                        text: truncate_chars(&reason, MALFORMED_TEXT_CHARS),
                    });
                }
                None
            }
            // A CALLRESULTERROR never completes a CALL or gets an answer.
            Frame::CallResultError { .. } => self.relay_station_result(text, &frame).await,
            _ => None,
        }
    }

    /// A station CALL. One this engine answers (also a fault or rule in relay mode) is
    /// published after it is folded into the state, so whoever sees the frame (a script's
    /// `wait_call`) also sees its effect. One forwarded to the upstream is recorded at once
    /// and folded when the upstream answers.
    async fn on_station_call(&mut self, text: Utf8Bytes, call: Frame) -> Option<DisconnectReason> {
        let Frame::Call {
            id,
            action,
            payload,
        } = &call
        else {
            return None;
        };
        let reply = if self.relay.is_some() {
            let local = self
                .inner
                .relay_reply(&self.station, self.subprotocol.as_deref(), action);
            match local {
                Some(reply) => reply,
                None => return self.forward_call(text, &call).await,
            }
        } else {
            self.decide_gated(action, payload)
        };
        self.record_and_fold(&call, &reply);
        let id = id.clone();
        match reply {
            Reply::Result(payload) => self.send(&Frame::call_result(id, payload)).await,
            Reply::Error(code, description) => {
                self.send(&Frame::call_error(id, code, description)).await
            }
            Reply::Silence => None,
            Reply::Close => {
                self.close(CLOSE_CODE_ERROR, "injected close").await;
                Some(DisconnectReason::Injected)
            }
        }
    }

    /// Hands a station CALL that no local fault or rule answers to the upstream.
    async fn forward_call(&mut self, text: Utf8Bytes, call: &Frame) -> Option<DisconnectReason> {
        self.record_inbound(call);
        let Frame::Call { id, action, .. } = call else {
            return None;
        };
        let remembered = self.relay.as_mut().is_some_and(|relay| {
            relay.remember_forwarded(id.clone(), action.clone(), text.clone())
        });
        if !remembered {
            return Some(self.relay_queue_full().await);
        }
        self.send_upstream(text).await
    }

    /// The engine's reply to a station CALL, with the registration gate of a 2.x session; a
    /// `BootNotification` answer moves the gate.
    fn decide_gated(&mut self, action: &str, payload: &Value) -> Reply {
        let refusal = if self.inner.config.registration_gate && gate::applies_to(self.protocol) {
            self.gate.refusal(action)
        } else {
            None
        };
        let reply = self.inner.decide(
            &self.station,
            self.subprotocol.as_deref(),
            self.protocol,
            action,
            payload,
            refusal,
        );
        if action == "BootNotification" {
            self.gate.boot_answered(&reply);
        }
        reply
    }

    /// Folds a station CALL that the upstream answered. Nothing is signed: the upstream owns
    /// the answer, and its own `CertificateSigned` reaches the station unchanged.
    fn fold_forwarded_call(&self, action: &str, payload: &Value, reply: &Reply) {
        self.inner.track(
            &self.station,
            self.link_id,
            self.protocol,
            action,
            payload,
            reply,
        );
        self.inner
            .observe_inbound(&self.station, self.link_id, action, payload, reply);
    }

    /// Records an answered station CALL and folds it at once, then runs what follows the fold.
    fn record_and_fold(&self, call: &Frame, reply: &Reply) {
        let immediate = self.inner.record_answered_call(
            &self.station,
            self.subprotocol.as_deref(),
            self.link_id,
            self.protocol,
            call,
            reply,
        );
        if let Frame::Call {
            action, payload, ..
        } = call
        {
            self.inner
                .observe_inbound(&self.station, self.link_id, action, payload, reply);
        }
        if let Some(request) = immediate {
            self.sign_accepted(request);
        }
    }

    /// The session reads its command queue after writing the SignCertificate reply.
    fn sign_accepted(&self, request: SignRequest) {
        let Some(ca) = self.inner.config.signing_ca.clone() else {
            return;
        };
        let token = ConnectedSession {
            station: self.station.clone(),
            protocol: self.subprotocol.clone(),
            generation: self.link_id,
            server: Arc::downgrade(&self.inner),
        };
        let handle = CsmsHandle {
            inner: Arc::clone(&self.inner),
        };
        let protocol = self.protocol;
        tokio::spawn(async move {
            match ca.chain_for(
                &token.station,
                protocol,
                &request,
                SignOptions::default(),
                Utc::now(),
            ) {
                Ok(chain) => {
                    let payload = request.certificate_signed(protocol, chain);
                    let timeout = handle.inner.config.call_timeout;
                    // The outcome is in the frames and the failed-call counter.
                    let _ = handle
                        .call_session_timeout(&token, "CertificateSigned", payload, timeout)
                        .await;
                }
                Err(reason) => handle.inner.emit(CsmsEvent::SigningRefused {
                    station: token.station,
                    reason,
                }),
            }
        });
    }

    /// Hands the station's reply to the caller. OCPP 2.1: a CALLRESULT that violates the
    /// response schema is answered with a CALLRESULTERROR and fails the call.
    async fn complete_call(&mut self, flight: InFlight, frame: Frame) -> Option<DisconnectReason> {
        // The socket and the deadline can become ready in the same select.
        if flight.deadline <= Instant::now() {
            self.fail_timeout(flight.reply, flight.action, flight.timeout);
            return None;
        }
        let rejection = match &frame {
            Frame::CallResult { payload, .. } => self.result_violation(&flight.action, payload),
            _ => None,
        };
        let Some((code, errors)) = rejection else {
            // Commit before the next connection can overtake the response.
            if let Some(policy) = &flight.replacement
                && !flight.reply.is_closed()
            {
                self.inner.commit_password(
                    &self.station,
                    self.link_id,
                    self.protocol,
                    policy,
                    &frame,
                );
            }
            // A station may send NotifyReport before the caller resumes.
            if let Some(id) = flight.report_request_id
                && let Frame::CallResult { payload, .. } = &frame
                && !flight.reply.is_closed()
            {
                self.inner.track_result(
                    &self.station,
                    Some(self.link_id),
                    self.protocol,
                    &flight.action,
                    &json!({"requestId":id}),
                    payload,
                );
            }
            let _ = flight.reply.send(Ok(frame));
            return None;
        };
        let reply = Frame::call_result_error(
            frame.id(),
            code,
            truncate_chars(&errors, MAX_ERROR_DESCRIPTION),
        );
        let _ = flight.reply.send(Err(CsmsError::InvalidResponse {
            station: self.station.clone(),
            action: flight.action,
            reason: errors,
        }));
        self.send(&reply).await
    }

    /// The 2.x error code and the joined schema errors of a CALLRESULT that violates the
    /// response schema of `action`. `None` when valid, when inbound validation is off, or
    /// when the session is not OCPP 2.1.
    fn result_violation(&self, action: &str, payload: &Value) -> Option<(ErrorCode, String)> {
        if self.protocol != Protocol::V21 || !self.inner.config.validate_inbound {
            return None;
        }
        let schemas = self.inner.schemas.schemas_for(self.protocol)?;
        let violation = schemas.validate_response(action, payload).err()?;
        Some((
            violation.error_code_for(Protocol::V21),
            violation.errors.join("; "),
        ))
    }

    /// Why a station SEND is invalid (schema violation, or not a SEND message of this
    /// protocol); `None` when valid or when inbound validation is off.
    fn send_violation(&self, action: &str, payload: &Value) -> Option<String> {
        if !self.inner.config.validate_inbound {
            return None;
        }
        let schemas = self.inner.schemas.schemas_for(self.protocol)?;
        let violation = schemas.validate_send(action, payload).err()?;
        let name = sanitize_action(action);
        let reason = if schemas.knows_send(action) {
            format!("invalid SEND {name}: {}", violation.errors.join("; "))
        } else {
            format!("SEND {name} is not an OCPP 2.1 SEND message")
        };
        Some(
            reason
                .chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .collect(),
        )
    }

    /// Records and writes a frame. `Some` means the socket is gone.
    async fn send(&mut self, frame: &Frame) -> Option<DisconnectReason> {
        self.send_text(frame.to_json_string().into(), Some(frame))
            .await
    }

    async fn send_text(
        &mut self,
        text: Utf8Bytes,
        frame: Option<&Frame>,
    ) -> Option<DisconnectReason> {
        if let Some(frame) = frame {
            self.inner.record_frame(
                &self.station,
                self.subprotocol.as_deref(),
                self.link_id,
                Direction::Out,
                frame,
            );
        } else {
            self.record_malformed(RecordDirection::Out, text.as_str());
        }
        let write = self.socket.send(Message::Text(text));
        match timeout(self.inner.config.write_timeout, write).await {
            Ok(Ok(())) => None,
            // Failed, or the peer stopped reading for too long.
            Ok(Err(_)) | Err(_) => Some(DisconnectReason::Closed),
        }
    }

    fn record_malformed(&self, direction: RecordDirection, text: &str) {
        if let Some(sink) = &self.inner.recording {
            let _state = self.inner.lock();
            sink.frame_for_session(
                &self.station,
                self.subprotocol.as_deref(),
                self.link_id,
                &FrameRecord {
                    ts: Utc::now(),
                    direction,
                    msg_id: None,
                    action: None,
                    frame: Value::String(text.to_owned()),
                },
            );
        }
    }

    async fn close(&mut self, code: u16, reason: &str) {
        let close = Message::Close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.to_owned().into(),
        }));
        let _ = timeout(CLOSE_WRITE_TIMEOUT, self.socket.send(close)).await;
    }
}

async fn wait_for_stop(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await;
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The action name for a CALLERROR text: at most 64 characters, control characters replaced.
fn sanitize_action(action: &str) -> String {
    truncate_chars(action, MAX_ACTION_KEY_CHARS)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// The text kept in a [`CsmsEvent::Malformed`]: redacted, then cut to 512 characters.
/// Invalid JSON is omitted unless secrets are shown.
fn malformed_text(text: &str, show_secrets: bool) -> String {
    kirby_ocpp_core::ocpp::frame::redact_malformed_text(text, show_secrets)
        .chars()
        .take(MALFORMED_TEXT_CHARS)
        .collect()
}

/// Largest frame (as JSON text) that an event carries in full; bigger ones are replaced by the
/// marker of [`truncated_frame`], so a stalled event consumer cannot pin large frames.
const EVENT_FRAME_MAX_BYTES: usize = 64 * 1024;

/// The form of a frame in a [`CsmsEvent::Frame`]: the frame itself, or for a frame above
/// 64 KiB as JSON the same frame with its payload replaced by
/// `{"truncated": true, "originalBytes": n}`. The frame history keeps the full frame (within
/// its byte cap), so to tell a history entry from the event of the same frame, compare
/// `event_frame(&entry.frame)` with the event's frame.
#[must_use]
pub fn event_frame(frame: &Frame) -> Frame {
    let bytes = frame_json_len(frame);
    if bytes > EVENT_FRAME_MAX_BYTES && !is_truncated_marker(frame) {
        truncated_frame(frame, bytes)
    } else {
        frame.clone()
    }
}

fn history_frame(frame: &Frame, bytes_cap: usize) -> (Frame, usize) {
    let bytes = frame_json_len(frame);
    if bytes > bytes_cap {
        let stored = truncated_frame(frame, bytes);
        let bytes = frame_json_len(&stored);
        (stored, bytes)
    } else {
        (frame.clone(), bytes)
    }
}

fn frame_json_len(frame: &Frame) -> usize {
    let bytes = frame.to_json_string().len();
    #[cfg(test)]
    count_locked_bytes(|| bytes);
    bytes
}

/// Whether the frame already carries the truncation marker.
fn is_truncated_marker(frame: &Frame) -> bool {
    let payload = match frame {
        Frame::Call { payload, .. }
        | Frame::CallResult { payload, .. }
        | Frame::Send { payload, .. } => payload,
        Frame::CallError { details, .. } | Frame::CallResultError { details, .. } => details,
        _ => return false,
    };
    payload["truncated"] == true
}

/// Replaces the payload of a frame that is too big for the history by a small marker object
/// (`{"truncated": true, "originalBytes": n}`); a CALLERROR keeps its code and a cut description.
fn truncated_frame(frame: &Frame, original_bytes: usize) -> Frame {
    let marker = json!({ "truncated": true, "originalBytes": original_bytes });
    match frame {
        Frame::Call { id, action, .. } => Frame::call(id.clone(), action.clone(), marker),
        Frame::CallResult { id, .. } => Frame::call_result(id.clone(), marker),
        Frame::CallError {
            id,
            code,
            description,
            ..
        } => Frame::CallError {
            id: id.clone(),
            code: code.clone(),
            description: truncate_chars(description, 128),
            details: marker,
        },
        Frame::Send { id, action, .. } => Frame::Send {
            id: id.clone(),
            action: action.clone(),
            payload: marker,
        },
        Frame::CallResultError {
            id,
            code,
            description,
            ..
        } => Frame::CallResultError {
            id: id.clone(),
            code: code.clone(),
            description: truncate_chars(description, 128),
            details: marker,
        },
        other => other.clone(),
    }
}

// ---- handshake helpers --------------------------------------------------------------

/// Longest accepted station id, in bytes after percent-decoding.
pub const MAX_STATION_ID_LEN: usize = 128;

/// The station id of a URL path: the last non-empty segment, percent-decoded. `None` if
/// there is none, it is not valid UTF-8 after decoding, it is longer than 128 bytes, it is `.`
/// or `..` (a station could not use them in a URL) or it contains a control character.
pub fn station_id_from_path(path: &str) -> Option<String> {
    let segment = path.rsplit('/').find(|segment| !segment.is_empty())?;
    let decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .ok()?;
    (!decoded.is_empty()
        && decoded != "."
        && decoded != ".."
        && decoded.len() <= MAX_STATION_ID_LEN
        && !decoded.chars().any(kirby_ocpp_core::text::is_unsafe_char))
    .then(|| decoded.into_owned())
}

/// Longest CALLERROR description the engine generates, in characters.
const MAX_ERROR_DESCRIPTION: usize = 255;

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The subprotocols the client offered, from every `Sec-WebSocket-Protocol` header line.
fn offered_protocols(request: &Request) -> Vec<String> {
    request
        .headers()
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect()
}

/// Longest list of offered subprotocol names in a refusal event, in characters.
const MAX_OFFERED_TEXT: usize = 200;

/// The negotiated subprotocol, or the HTTP 400 for a refused negotiation (after an
/// `AuthFailed` event that names `station`, which passed the id rule and the credentials).
#[allow(clippy::result_large_err)] // `ErrorResponse` is fixed by tungstenite's `Callback`.
fn chosen_subprotocol(
    inner: &Inner,
    peer: SocketAddr,
    request: &Request,
    station: &str,
    selection: Result<Option<String>, &str>,
) -> Result<Option<String>, ErrorResponse> {
    selection.map_err(|reason| {
        // Count an authenticated attempt even when negotiation returns HTTP 400.
        let endpoint = profile::Endpoint::of(request.uri().path());
        let _ = inner
            .lock()
            .profile_attempt(station, None, endpoint, Instant::now());
        inner.emit(CsmsEvent::AuthFailed {
            station: Some(station.to_owned()),
            remote_addr: peer,
            reason: subprotocol_refusal(&offered_protocols(request), &inner.config.subprotocol),
        });
        refusal(reason)
    })
}

/// The `AuthFailed` reason of a refused subprotocol negotiation. The offered names are attacker
/// controlled: unsafe characters are dropped and the list is capped.
fn subprotocol_refusal(offered: &[String], policy: &SubprotocolPolicy) -> String {
    let names: Vec<String> = offered
        .iter()
        .map(|name| {
            name.chars()
                .filter(|c| !kirby_ocpp_core::text::is_unsafe_char(*c))
                .collect()
        })
        .collect();
    let list = if names.is_empty() {
        "none".to_owned()
    } else {
        truncate_chars(&names.join(", "), MAX_OFFERED_TEXT)
    };
    let policy = match policy {
        SubprotocolPolicy::Require(name) => format!("require:{name}"),
        SubprotocolPolicy::RequireAny(names) => format!("require:{}", names.join(",")),
        SubprotocolPolicy::Select(name) => format!("select:{name}"),
        SubprotocolPolicy::Omit => "omit".to_owned(),
        _ => "reject".to_owned(),
    };
    format!("refused: no acceptable subprotocol (offered: {list}; policy: {policy})")
}

/// The CALLERROR code for an action a charge point may not send: OCPP-J says
/// `NotImplemented` for a name nobody knows and `NotSupported` for a known action that a
/// charge point may not send to a central system. A protocol without an action table
/// knows no names.
fn unhandled_code(protocol: Protocol, action: &str) -> ErrorCode {
    match protocol {
        Protocol::V16 if kirby_ocpp_core::ocpp::messages::registry::find(action).is_some() => {
            ErrorCode::NotSupported
        }
        Protocol::V201 | Protocol::V21 => {
            kirby_ocpp_core::ocpp::v2::registry::unhandled_error_code_for(protocol, action)
        }
        _ => ErrorCode::NotImplemented,
    }
}

/// Applies the station id rule of the session's protocol (`None`: the subprotocol selection
/// failed, which is reported later). A refusal is an HTTP 400 and an `AuthFailed` event that
/// names no id, because the id is unusable and attacker controlled.
#[allow(clippy::result_large_err)] // `ErrorResponse` is fixed by tungstenite's `Callback`.
fn check_station_id(
    inner: &Inner,
    peer: SocketAddr,
    protocol: Option<Protocol>,
    id: &str,
) -> Result<(), ErrorResponse> {
    let Some(protocol) =
        protocol.filter(|protocol| ids::check_station_id_for(*protocol, id).is_err())
    else {
        return Ok(());
    };
    inner.emit(CsmsEvent::AuthFailed {
        station: None,
        remote_addr: peer,
        reason: format!(
            "refused: station id is not valid for {protocol} (1 to 48 characters from a-z A-Z 0-9 * - _ = + | @ .)"
        ),
    });
    Err(refusal(&format!("station id is not valid for {protocol}")))
}

/// An HTTP 503 refusal.
fn unavailable(reason: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(reason.to_owned()));
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response
}

/// An HTTP 400 refusal.
fn refusal(reason: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(reason.to_owned()));
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_id_is_last_decoded_segment() {
        assert_eq!(station_id_from_path("/ocpp/CP-1"), Some("CP-1".to_owned()));
        assert_eq!(
            station_id_from_path("/a/b/c/CP%2D2/"),
            Some("CP-2".to_owned())
        );
        assert_eq!(station_id_from_path("/CP%20X"), Some("CP X".to_owned()));
        assert_eq!(station_id_from_path("/"), None);
        assert_eq!(station_id_from_path("/x/%FF"), None);
    }

    #[test]
    fn station_id_rejects_long_and_control_characters() {
        assert!(station_id_from_path(&format!("/{}", "a".repeat(128))).is_some());
        assert_eq!(station_id_from_path(&format!("/{}", "a".repeat(129))), None);
        assert_eq!(station_id_from_path("/CP%0A1"), None);
        // Bidi overrides and line separators are refused like controls.
        for bad in [
            "/CP%E2%80%AE1",
            "/CP%E2%80%A81",
            "/CP%E2%81%A61",
            "/%2E%2E",
            "/x/%2e",
            "/..",
        ] {
            assert_eq!(station_id_from_path(bad), None, "{bad}");
        }
        assert_eq!(station_id_from_path("/CP%001"), None);
        assert_eq!(station_id_from_path("/CP%1B%5B1"), None);
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let text = "é".repeat(300);
        assert_eq!(truncate_chars(&text, 255).chars().count(), 255);
        assert_eq!(truncate_chars("short", 255), "short");
    }

    pub(super) fn register(inner: &Arc<Inner>, subprotocol: &str) -> u64 {
        let (tx, _rx) = mpsc::unbounded_channel();
        inner
            .register(
                "CP",
                Peer::new("127.0.0.1:1".parse().unwrap(), None),
                Some(subprotocol.to_owned()),
                Admission::Open(0),
                tx,
                Arc::new(CallSlots::default()),
            )
            .unwrap_or_else(|_| panic!("registered"))
            .0
    }

    async fn signing_server() -> CsmsHandle {
        let (pem, key) = crate::signing::tests::ca_pem("Signing tests", true);
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.signing_ca = Some(Arc::new(crate::SigningCa::from_pem(&pem, &key).unwrap()));
        timeout(Duration::from_secs(5), CsmsServer::start(config))
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn deferred_batch_is_ready_when_the_signing_frame_is_published() {
        let csms = signing_server().await;
        let generation = register(&csms.inner, "ocpp2.0.1");
        let hold = csms.defer_signing("CP").unwrap();
        let csr = crate::signing::tests::csr_pem("CP", false);
        csms.inner.record_answered_call(
            "CP",
            Some("ocpp2.0.1"),
            generation,
            Protocol::V201,
            &Frame::call("sign", "SignCertificate", json!({"csr":csr})),
            &Reply::Result(json!({"status":"Accepted"})),
        );
        let (session, payloads) = hold.issue(1).unwrap();
        assert_eq!(session.id(), SessionId(generation));
        let cursor = csms.frame_cursor();
        register(&csms.inner, "ocpp2.0.1");
        assert_eq!(csms.frame_session("CP", cursor), Some(session.id()));
        let ts = csms.history("CP").unwrap()[0].ts;
        let (seq, link, _) = csms.received_call("CP", ts, "sign").unwrap();
        assert_eq!((seq, link), (cursor, session.id()));
        assert!(csms.received_call("CP", ts, "different").is_none());
        assert!(!csms.close_session("CP", session.id()));
        assert_eq!(payloads.len(), 1);
        assert!(payloads[0]["certificateChain"].is_string());
    }

    #[tokio::test]
    async fn dropping_or_issuing_an_old_hold_cannot_release_a_replacement() {
        let csms = signing_server().await;
        register(&csms.inner, "ocpp2.0.1");
        let hold = csms.defer_signing("CP").unwrap();
        assert!(csms.defer_signing("CP").is_err());
        drop(hold);
        for issue in [false, true] {
            let stale = csms.defer_signing("CP").unwrap();
            register(&csms.inner, "ocpp2.0.1");
            let current = csms.defer_signing("CP").unwrap();
            if issue {
                assert!(stale.issue(1).unwrap_err().contains("session ended"));
            } else {
                drop(stale);
            }
            assert!(csms.defer_signing("CP").is_err());
            assert!(current.issue(1).unwrap_err().contains("received 0"));
        }
    }

    #[tokio::test]
    async fn reconnect_call_times_out_while_the_session_is_busy() {
        use futures_util::FutureExt;

        let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let register = |admission| {
            let (tx, rx) = mpsc::unbounded_channel();
            let (id, first) = csms
                .inner
                .register(
                    "CP",
                    Peer::new("127.0.0.1:1".parse().unwrap(), None),
                    Some("ocpp2.0.1".to_owned()),
                    admission,
                    tx,
                    Arc::new(CallSlots::default()),
                )
                .unwrap();
            (id, first, rx)
        };
        let (old, _, _commands) = register(Admission::Open(0));
        let guard = Duration::from_secs(5);
        let mut closing = Box::pin(csms.hold_offline("CP", guard));
        assert!(closing.as_mut().now_or_never().is_none());
        csms.inner
            .session_ended("CP", old, DisconnectReason::Closed);
        let hold = closing.await.unwrap();
        let wait = Duration::from_millis(100);
        let mut call = Box::pin(hold.reconnect_call("GetTransactionStatus", json!({}), wait));
        assert!(call.as_mut().now_or_never().is_none());
        // Keep the first CALL alive without running the session's timers, as during a write.
        let (_, first, _commands) = register(Admission::Reconnect(old));
        let request = first.unwrap().request;
        let result = timeout(guard, call).await.expect("the caller has a timer");
        assert!(matches!(
            result,
            Err(CsmsError::Timeout { station, action, timeout })
                if station == "CP" && action == "GetTransactionStatus" && timeout == wait
        ));
        assert!(request.reply.is_closed());
        assert_eq!(csms.state("CP").unwrap().failed_calls, 1);
        csms.shutdown().await;
    }

    async fn test_session(
        csms: &CsmsHandle,
    ) -> (Session<tokio::io::DuplexStream>, tokio::io::DuplexStream) {
        use tokio_tungstenite::tungstenite::protocol::Role;

        let (socket, peer) = tokio::io::duplex(4096);
        let session = Session {
            inner: Arc::clone(&csms.inner),
            link_id: register(&csms.inner, "ocpp2.0.1"),
            protocol: Protocol::V201,
            subprotocol: Some("ocpp2.0.1".to_owned()),
            station: "CP".to_owned(),
            socket: WebSocketStream::from_raw_socket(socket, Role::Server, None).await,
            slots: Arc::default(),
            queue: VecDeque::new(),
            in_flight: None,
            relay: None,
            last_seen: Instant::now(),
            ping_sent: None,
            gate: RegistrationGate::default(),
        };
        (session, peer)
    }

    fn attach_commands(csms: &CsmsHandle) -> mpsc::UnboundedReceiver<SessionCmd> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut state = csms.inner.lock();
        let link = state
            .stations
            .get_mut("CP")
            .unwrap()
            .session
            .as_mut()
            .unwrap();
        link.accepted_boot = true;
        link.tx = tx;
        rx
    }

    #[tokio::test]
    async fn cancelled_rotation_cannot_commit_a_late_acceptance() {
        use futures_util::FutureExt;
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.security.profile = SecurityProfile::BasicAuth;
        let fresh = || uuid::Uuid::new_v4().simple().to_string();
        config.security.default_key = Some(fresh());
        let csms = CsmsServer::start(config).await.unwrap();
        let (mut session, _peer) = test_session(&csms).await;
        let mut rx = attach_commands(&csms);
        let token = csms.connected_session("CP").unwrap();
        let replacement = fresh();
        for _ in 0..2 {
            let mut change =
                Box::pin(csms.rotate_basic_password(&token, &replacement, Duration::from_secs(5)));
            assert!(change.as_mut().now_or_never().is_none());
            let SessionCmd::Call(queued) = rx.try_recv().unwrap() else {
                panic!("no update queued")
            };
            session.queue.push_back(queued);
            assert!(session.pump().await.is_none());
            drop(change);
            let id = session.in_flight.as_ref().unwrap().id.clone();
            let reply = Frame::call_result(
                id,
                json!({"setVariableResult":[{
                    "component":{"name":"SecurityCtrlr"}, "variable":{"name":"BasicAuthPassword"},
                    "attributeStatus":"Accepted"
                }]}),
            );
            assert!(
                session
                    .on_text(reply.to_json_string().into())
                    .await
                    .is_none()
            );
            assert!(csms.inner.lock().rotation.active_for("CP").is_none());
        }
        csms.shutdown().await;
    }

    #[tokio::test]
    async fn timed_reconnect_releases_admission_if_the_upgrade_write_fails() {
        use futures_util::FutureExt;
        use tokio::io::AsyncWriteExt;
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.subprotocol = crate::SubprotocolPolicy::Require("ocpp2.0.1".to_owned());
        let csms = CsmsServer::start(config).await.unwrap();
        let old = register(&csms.inner, "ocpp2.0.1");
        let _rx = attach_commands(&csms);
        let token = csms.connected_session("CP").unwrap();
        let mut probe =
            std::pin::pin!(csms.measure_reconnect(&token, false, Duration::from_secs(5)));
        assert!(probe.as_mut().now_or_never().is_none());
        csms.inner.lock().closing("CP", old);
        csms.inner
            .session_ended("CP", old, DisconnectReason::Closed);
        let (mut peer, stream) = tokio::io::duplex(4096);
        peer.write_all(
            concat!(
                "GET /ocpp/CP HTTP/1.1\r\nHost: localhost\r\n",
                "Upgrade: websocket\r\nConnection: Upgrade\r\n",
                "Sec-WebSocket-Protocol: ocpp2.0.1\r\nSec-WebSocket-Version: 13\r\n",
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(peer);
        assert!(
            timeout(
                Duration::from_secs(2),
                accept_station(
                    stream,
                    "127.0.0.1:1".parse().unwrap(),
                    PeerIdentity::Plain,
                    &csms.inner,
                    WebSocketConfig::default()
                )
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            probe.as_mut().now_or_never(),
            Some(Err(CsmsError::NotConnected { .. }))
        ));
        assert!(matches!(
            csms.inner.lock().admit_upgrade("CP", Some("ocpp2.0.1"), 4),
            Ok(Admission::Open(_))
        ));
        csms.shutdown().await;
    }

    #[tokio::test]
    async fn report_acceptance_precedes_the_next_part_even_before_the_caller_resumes() {
        let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let (mut session, _peer) = test_session(&csms).await;
        let part = |seq| {
            let payload = json!({
                "requestId":7, "generatedAt":"2026-01-01T00:00:00Z", "seqNo":seq, "tbc":seq==0
            });
            Frame::call(format!("part-{seq}"), "NotifyReport", payload)
                .to_json_string()
                .into()
        };
        assert!(session.on_text(part(0)).await.is_none());
        let (reply, mut receiver) = oneshot::channel();
        let wait = Duration::from_secs(5);
        session.queue.push_back(QueuedCall {
            request: CallRequest {
                action: "GetBaseReport".to_owned(),
                replacement: None,
                payload: json!({"requestId":7, "reportBase":"FullInventory"}),
                timeout: wait,
                deadline: Instant::now() + wait,
                reply,
            },
            _slot: session.slots.reserve().unwrap(),
        });
        assert!(session.pump().await.is_none());
        let id = session.in_flight.as_ref().unwrap().id.clone();
        let answer = Frame::call_result(id, json!({"status":"Accepted"}));
        assert!(
            session
                .on_text(answer.to_json_string().into())
                .await
                .is_none()
        );
        assert!(session.on_text(part(1)).await.is_none());
        let report = csms.state("CP").unwrap().v2.unwrap().last_report.unwrap();
        assert!(report.incomplete);
        assert_eq!(report.seq_no, 1);
        assert!(matches!(receiver.try_recv(), Ok(Ok(_))));
        csms.shutdown().await;
    }

    #[tokio::test]
    async fn a_reply_selected_after_its_call_deadline_is_too_late() {
        let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let (mut session, _peer) = test_session(&csms).await;
        let (reply, mut receiver) = oneshot::channel();
        session.in_flight = Some(InFlight {
            id: "1".to_owned(),
            replacement: None,
            action: "Reset".to_owned(),
            report_request_id: None,
            timeout: Duration::from_secs(1),
            deadline: Instant::now(),
            abandoned: false,
            reply,
        });
        // The socket branch won the select before the timer could expire this CALL.
        let answer = Frame::call_result("1", json!({"status":"Accepted"}));
        assert!(
            session
                .on_text(answer.to_json_string().into())
                .await
                .is_none()
        );
        assert!(session.in_flight.is_none());
        assert!(matches!(
            receiver.try_recv(),
            Ok(Err(CsmsError::Timeout { .. }))
        ));
        csms.shutdown().await;
    }

    #[tokio::test]
    async fn offline_admission_cannot_be_reused_to_replace_a_resumed_session() {
        use futures_util::FutureExt;

        let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let inner = &csms.inner;
        let register = |admission| {
            let (tx, rx) = mpsc::unbounded_channel();
            inner
                .register(
                    "CP",
                    Peer::new("127.0.0.1:1".parse().unwrap(), None),
                    Some("ocpp2.0.1".to_owned()),
                    admission,
                    tx,
                    Arc::new(CallSlots::default()),
                )
                .map(|(session, _)| (session, rx))
        };
        let original = Admission::Open(0);
        let (old, _commands) = register(original).unwrap();
        let mut closing = Box::pin(csms.hold_offline("CP", Duration::from_secs(5)));
        assert!(closing.as_mut().now_or_never().is_none());
        assert!(register(original).is_err());
        inner.session_ended("CP", old, DisconnectReason::Closed);
        let hold = closing.await.unwrap();
        let mut resume = Box::pin(hold.reconnect(Duration::from_secs(5)));
        assert!(resume.as_mut().now_or_never().is_none());
        // An upgrade started before the close cannot satisfy this reconnect.
        assert!(register(original).is_err());
        let returning = Admission::Reconnect(old);
        let (new, _commands) = register(returning).unwrap();
        assert_eq!(resume.await.unwrap().generation, new);
        // Both upgrades passed the handshake callback before either could register.
        assert!(register(returning).is_err());
        // An older handshake can also finish after the requested reconnect.
        assert!(register(original).is_err());
        assert_eq!(csms.connected_session("CP").unwrap().generation, new);
        assert!(register(Admission::Open(new)).is_ok());
        csms.shutdown().await;
    }

    #[tokio::test]
    async fn inbound_payload_processing_does_not_hold_engine_lock() {
        use kirby_ocpp_core::recording::{self, RecordOptions, Role};

        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.validate_inbound = true;
        let dir = tempfile::tempdir().unwrap();
        let (sink, guard) = recording::start(
            &dir.path().join("frames.jsonl"),
            "1.6",
            Role::Csms,
            "",
            &RecordOptions::default(),
        )
        .unwrap();
        let csms = timeout(Duration::from_secs(10), CsmsServer::start(config.clone()))
            .await
            .unwrap()
            .unwrap();
        probe_inbound_payload_processing(&csms);
        let csms = timeout(
            Duration::from_secs(10),
            CsmsServer::start_recorded(config, sink),
        )
        .await
        .unwrap()
        .unwrap();
        probe_inbound_payload_processing(&csms);

        // The oversized second frame must seal the recording after the first one.
        let result = guard.finish();
        assert_eq!(result.frames, 1);
        assert_eq!(
            result.incomplete.as_deref(),
            Some("a frame exceeded the recording size limit")
        );
    }

    fn probe_inbound_payload_processing(csms: &CsmsHandle) {
        let _events = csms.subscribe();
        let inner = &csms.inner;
        let session = register(inner, "ocpp1.6");
        BYTES_PROCESSED_UNDER_LOCK.set(0);
        for (action, payload) in [
            (
                "MeterValues",
                json!({
                    "connectorId": 1,
                    "transactionId": 1,
                    "meterValue": [{
                        "timestamp": "2026-01-01T00:00:00Z",
                        "sampledValue": [{"value": "1000"}]
                    }]
                }),
            ),
            (
                "DataTransfer",
                json!({"vendorId": "vendor", "data": "x".repeat(1024 * 1024 - 128)}),
            ),
        ] {
            let reply = inner.decide("CP", Some("ocpp1.6"), Protocol::V16, action, &payload, None);
            assert!(matches!(reply, Reply::Result(_)));
            // The path a session takes for a CALL it answers; `track` alone is the relay's.
            inner.record_answered_call(
                "CP",
                Some("ocpp1.6"),
                session,
                Protocol::V16,
                &Frame::call("id", action, payload.clone()),
                &reply,
            );
            inner.track("CP", session, Protocol::V16, action, &payload, &reply);
        }
        assert_eq!(
            BYTES_PROCESSED_UNDER_LOCK.get(),
            0,
            "payload bytes processed under the engine lock"
        );
    }

    #[tokio::test]
    async fn fault_installed_after_validation_wins_over_rule() {
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.validate_inbound = true;
        let csms = timeout(Duration::from_secs(10), CsmsServer::start(config))
            .await
            .unwrap()
            .unwrap();
        let rule = json!({"currentTime": "2026-01-01T00:00:00Z"});
        AFTER_VALIDATION.set(Some(Box::new({
            let csms = csms.clone();
            let rule = rule.clone();
            move || {
                let scope = Scope::station("CP");
                csms.inject_scoped(Fault::silence("Heartbeat"), scope.clone())
                    .unwrap();
                csms.respond_scoped(&scope, "Heartbeat", rule).unwrap();
            }
        })));
        let decide = || {
            csms.inner.decide(
                "CP",
                Some("ocpp1.6"),
                Protocol::V16,
                "Heartbeat",
                &json!({}),
                None,
            )
        };
        assert_eq!(decide(), Reply::Silence);
        assert_eq!(csms.faults_remaining(), 0);
        assert_eq!(decide(), Reply::Result(rule));
    }

    #[tokio::test]
    async fn subscriber_attaching_before_frame_commit_receives_event() {
        let csms = timeout(
            Duration::from_secs(10),
            CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap())),
        )
        .await
        .unwrap()
        .unwrap();
        let session = register(&csms.inner, "ocpp1.6");
        let (tx, mut rx) = oneshot::channel();
        AFTER_FRAME_PREPARATION.set(Some(Box::new({
            let csms = csms.clone();
            move || {
                let events = csms.subscribe();
                assert_eq!(csms.history("CP"), Some(Vec::new()));
                tx.send(events).unwrap();
            }
        })));
        let frame = Frame::call("id", "Heartbeat", json!({}));
        csms.inner
            .record_frame("CP", Some("ocpp1.6"), session, Direction::In, &frame);
        let mut events = rx.try_recv().unwrap();
        assert_eq!(
            events.try_recv(),
            Ok(CsmsEvent::Frame {
                station: "CP".to_owned(),
                ts: csms.history("CP").unwrap()[0].ts,
                direction: Direction::In,
                frame
            })
        );
    }

    #[tokio::test]
    async fn an_answered_call_is_folded_and_recorded_at_once() {
        let csms = timeout(
            Duration::from_secs(10),
            CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap())),
        )
        .await
        .unwrap()
        .unwrap();
        let session = register(&csms.inner, "ocpp1.6");
        let payload = json!({"chargePointVendor": "V", "chargePointModel": "M"});
        let reply = csms.inner.decide(
            "CP",
            Some("ocpp1.6"),
            Protocol::V16,
            "BootNotification",
            &payload,
            None,
        );
        // Between the frame's preparation and its commit, neither the fold nor the history
        // may show the CALL; a reader that sees `boot` must also see the frame.
        AFTER_FRAME_PREPARATION.set(Some(Box::new({
            let csms = csms.clone();
            move || {
                let booted = csms.inner.lock().stations["CP"].state.boot.is_some();
                assert!(!booted, "the boot is folded before its frame is recorded");
                assert_eq!(csms.history("CP"), Some(Vec::new()));
            }
        })));
        let frame = Frame::call("id", "BootNotification", payload);
        csms.inner.record_answered_call(
            "CP",
            Some("ocpp1.6"),
            session,
            Protocol::V16,
            &frame,
            &reply,
        );
        assert!(csms.inner.lock().stations["CP"].state.boot.is_some());
        assert_eq!(csms.history("CP").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn consuming_last_fault_does_not_serialize_payload_under_engine_lock() {
        let csms = timeout(
            Duration::from_secs(10),
            CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap())),
        )
        .await
        .unwrap()
        .unwrap();
        let payload = json!({"data": "x".repeat(4096)});
        csms.inject(Fault::invalid_payload("Heartbeat", payload.clone()));
        BYTES_PROCESSED_UNDER_LOCK.set(0);
        assert_eq!(
            csms.inner.decide(
                "CP",
                Some("ocpp1.6"),
                Protocol::V16,
                "Heartbeat",
                &json!({}),
                None,
            ),
            Reply::Result(payload)
        );
        assert_eq!(BYTES_PROCESSED_UNDER_LOCK.get(), 0);
    }

    /// A session decides with the protocol it negotiated, whatever the registry says now.
    #[tokio::test]
    async fn a_replaced_or_forgotten_session_decides_with_its_own_protocol() {
        let payload = json!({"connectorId": 1, "errorCode": "NoError", "status": "Available"});
        let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let inner = &csms.inner;
        register(inner, "ocpp1.6");
        register(inner, "ocpp2.0.1");
        csms.inject_scoped(
            Fault::call_error("StatusNotification"),
            Scope::station("CP").protocol("ocpp2.0.1"),
        );
        // The replaced 1.6 session is not in the scope of the fault.
        let old = inner.decide(
            "CP",
            Some("ocpp1.6"),
            Protocol::V16,
            "StatusNotification",
            &payload,
            None,
        );
        assert!(matches!(old, Reply::Result(_)));
        assert_eq!(csms.faults_remaining(), 1);
        // Nor is a forgotten one.
        assert!(csms.forget("CP"));
        let forgotten = inner.decide(
            "CP",
            Some("ocpp1.6"),
            Protocol::V16,
            "StatusNotification",
            &payload,
            None,
        );
        assert!(matches!(forgotten, Reply::Result(_)));
        assert_eq!(csms.faults_remaining(), 1);
        // The 2.0.1 session is.
        let current = inner.decide(
            "CP",
            Some("ocpp2.0.1"),
            Protocol::V201,
            "StatusNotification",
            &payload,
            None,
        );
        assert!(matches!(current, Reply::Error(..)));
        assert_eq!(csms.faults_remaining(), 0);
        csms.shutdown().await;
    }
}
