//! Shared HTTP control API plumbing for listeners, authentication, and event streams, and the
//! client side of the `ctl` commands (HTTP client, event-stream reader, MCP server).

/// Stderr lines are written whole, with one write each, and a closed stderr is ignored. The
/// std macro issues several small writes per line and panics when stderr is gone. Declared
/// before the modules so they all use it.
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::stderr_line(&format!($($arg)*))
    };
}

pub mod auth;
pub mod ctl;
pub mod error;
pub mod event_log;
pub mod json;
pub mod key_file;
pub mod limits;
pub mod meta;
pub mod server;
pub mod sse;
#[cfg(test)]
mod tests;
pub mod web;

use std::fmt::{self, Write as _};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kirby_ocpp_core::text::is_unsafe_char;
use tokio::sync::Semaphore;

use self::event_log::EventLog;
use self::limits::{Limits, MAX_STREAMS};
use self::web::WebAssets;

/// Shared listener state used by the HTTP middleware and handlers.
#[derive(Clone)]
pub struct HttpCore {
    token: Option<Arc<str>>,
    bound: IpAddr,
    web: Option<WebAssets>,
    https: bool,
    streams: Arc<Semaphore>,
    body_reads: Arc<Semaphore>,
    stream_max_age: Duration,
    log: Arc<EventLog>,
}

impl HttpCore {
    /// Builds state for a bound listener and seeds its event IDs from the current time.
    /// Without a bearer token, the caller must bind the listener to a loopback address.
    pub fn new(
        bound: IpAddr,
        token: Option<String>,
        web: Option<WebAssets>,
        https: bool,
        limits: Limits,
    ) -> Self {
        Self {
            token: token.map(Arc::from),
            bound,
            web,
            https,
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
            body_reads: Arc::new(Semaphore::new(limits.body_read_budget)),
            stream_max_age: limits.stream_max_age,
            log: EventLog::new(unix_micros()),
        }
    }

    /// The shared ring of events published to the API's streams.
    pub fn event_log(&self) -> &Arc<EventLog> {
        &self.log
    }

    /// The number of streams holding a slot.
    pub fn open_streams(&self) -> usize {
        MAX_STREAMS.saturating_sub(self.streams.available_permits())
    }

    /// The enabled web asset bundle, if any.
    pub fn web_assets(&self) -> Option<WebAssets> {
        self.web
    }
}

impl fmt::Debug for HttpCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpCore")
            .field("bound", &self.bound)
            .field("https", &self.https)
            .finish_non_exhaustive()
    }
}

/// Writes one line to stderr with a single write (see the `eprintln!` macro above), ignoring
/// errors such as a closed stderr.
fn stderr_line(line: &str) {
    use std::io::Write as _;
    let mut text = String::with_capacity(line.len() + 1);
    text.push_str(line);
    text.push('\n');
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// The time in microseconds since the Unix epoch: the seed of the event ids, so that an id
/// from an earlier run is smaller than every id of this one.
fn unix_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_micros()).unwrap_or(0))
}

/// Escapes unsafe characters in serialized JSON while preserving its parsed value.
fn escape_json_unsafe(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if is_unsafe_char(c) {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}
