use std::collections::BTreeMap;
use std::net::SocketAddr;

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::Frame;

/// Direction of a frame relative to the central system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Received from the station.
    In,
    /// Sent to the station.
    Out,
}

/// One frame in a station's history.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameEntry {
    pub ts: DateTime<Utc>,
    pub direction: Direction,
    pub frame: Frame,
}

/// Why a station's connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DisconnectReason {
    /// The peer closed the socket, or it failed.
    Closed,
    /// A newer connection with the same station id took over.
    Replaced,
    /// The server shut down.
    Shutdown,
    /// A [`crate::Reply::Close`] fault or responder closed the socket.
    Injected,
    /// The station was removed with [`crate::CsmsHandle::forget`].
    Forgotten,
    /// The station answered no WebSocket ping within [`crate::CsmsConfig::pong_timeout`].
    PingTimeout,
    /// The upstream CSMS connection failed or ended.
    UpstreamClosed,
}

/// What happens on the server. Delivered through a `tokio::sync::broadcast` channel: a
/// subscriber that is too slow gets `RecvError::Lagged(n)` and misses `n` events; resync
/// with [`crate::CsmsHandle::stations`] and [`crate::CsmsHandle::history`] if that matters.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CsmsEvent {
    /// A station connected (also emitted when it replaces an older connection).
    Connected {
        station: String,
        /// Peer address of this connection.
        remote_addr: Option<SocketAddr>,
        /// Negotiated subprotocol of this connection (for example `ocpp1.6`).
        subprotocol: Option<String>,
    },
    /// A station's connection ended.
    Disconnected {
        station: String,
        reason: DisconnectReason,
    },
    /// A frame crossed the wire.
    Frame {
        station: String,
        /// When the frame was recorded; the same instant as the history entry.
        ts: DateTime<Utc>,
        direction: Direction,
        frame: Frame,
    },
    /// Text that is not a valid OCPP-J frame arrived (truncated to 512 characters).
    Malformed { station: String, text: String },
    /// The upstream CSMS connection failed or ended. The URL omits userinfo.
    UpstreamFailed {
        station: String,
        url: String,
        reason: String,
    },
    /// A station was removed from the registry.
    Forgotten { station: String },
    /// The station's [`crate::StationState`] changed: after an inbound CALL was tracked
    /// (before its reply is written), or when a CSMS call to it failed. Read the new state
    /// with [`crate::CsmsHandle::state`].
    StateChanged { station: String },
    /// A connection was refused by the [`crate::SecurityPolicy`], or because the URL holds no
    /// valid station id (`station` is `None` then). `station` is the id from the URL
    /// (attacker controlled: sanitise it before printing). `reason` is one of a few fixed
    /// phrases and never contains key material.
    AuthFailed {
        station: Option<String>,
        remote_addr: SocketAddr,
        reason: String,
    },
    /// The engine answered a `SignCertificate` with `Accepted` but did not sign the CSR with
    /// the [`crate::CsmsConfig::signing_ca`], so no `CertificateSigned` follows. `reason` is a
    /// short phrase that may quote the CSR's Common Name (station data: sanitise it before
    /// printing).
    SigningRefused { station: String, reason: String },
}

/// What the registry knows about one station.
#[derive(Debug, Clone, PartialEq)]
pub struct StationInfo {
    pub id: String,
    pub connected: bool,
    /// When the current (or last) connection was established.
    pub connected_at: Option<DateTime<Utc>>,
    /// When the last connection ended; `None` while connected or never connected.
    pub disconnected_at: Option<DateTime<Utc>>,
    /// Remote address of the current (or last) connection.
    pub remote_addr: Option<SocketAddr>,
    /// Subprotocol negotiated for the current (or last) connection.
    pub subprotocol: Option<String>,
    /// CALLs received from the station over its whole life in the registry.
    pub received_calls: u64,
    /// The same, per action.
    pub received_by_action: BTreeMap<String, u64>,
}
