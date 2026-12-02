//! Headless output: every station [`Event`] as a human line or a JSON line.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use kirby_ocpp_core::control::event_json_at;
use kirby_ocpp_core::fleet::{FleetEvents, FleetItem};
use kirby_ocpp_core::link_view::{LinkSnapshot, StationLike};
use kirby_ocpp_core::station::{Direction, Event};
use kirby_ocpp_core::timefmt::TimeMode;
use kirby_ocpp_tui::stdout_pump::{LinePump, StdoutPump, open_log_file, print_lossy};
use kirby_ocpp_tui::text::{escape_json_unsafe, sanitize};
use serde_json::json;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::reorder::Reorder;

/// How long the process waits at exit for queued stdout lines to be written.
const STDOUT_FLUSH: Duration = Duration::from_secs(2);

/// How long the process waits at exit for queued log file lines to be written.
const FILE_FLUSH: Duration = Duration::from_secs(5);

static STDOUT: OnceLock<StdoutPump> = OnceLock::new();

/// Set once the stdout queue was closed by [`flush_stdout`].
static STDOUT_CLOSED: AtomicBool = AtomicBool::new(false);

/// A queue entry that is not printed: the writer thread reports it as reached, which tells
/// [`drain_stdout`] that every line queued before it was written.
const BARRIER_MARK: &str = "\u{0}kirby-ocpp-barrier:";
static BARRIER_NEXT: AtomicU64 = AtomicU64::new(0);
static BARRIER_SEEN: Mutex<u64> = Mutex::new(0);
static BARRIER_REACHED: Condvar = Condvar::new();

/// The stdout side of the queue: prints lines, answers barriers.
struct StdoutWriter;

impl io::Write for StdoutWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        if let Some(number) = text.trim_end().strip_prefix(BARRIER_MARK) {
            if let Ok(number) = number.parse::<u64>() {
                let mut seen = BARRIER_SEEN.lock().unwrap_or_else(PoisonError::into_inner);
                *seen = (*seen).max(number);
                BARRIER_REACHED.notify_all();
            }
        } else {
            print_lossy(&text);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn new_stdout_pump(json: bool) -> StdoutPump {
    LinePump::to_writer(json, StdoutWriter)
}

/// Waits (bounded) until the stdout lines queued so far are written, so a line written to
/// stderr next cannot overtake them or be torn into them when both share a pipe.
fn drain_stdout() {
    if STDOUT_CLOSED.load(Ordering::Relaxed) {
        return;
    }
    let Some(pump) = STDOUT.get() else { return };
    let number = BARRIER_NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    pump.send(&format!("{BARRIER_MARK}{number}"));
    let seen = BARRIER_SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = BARRIER_REACHED.wait_timeout_while(seen, BARRIER_WAIT, |seen| *seen < number);
}

/// How long a stderr line waits for the queued stdout lines (a stalled reader must not hold
/// the process back).
const BARRIER_WAIT: Duration = Duration::from_millis(500);

/// How much `run` and `suite` print (`-q`, default, `-v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Errors and the final verdict line only.
    Quiet,
    /// The report only.
    Normal,
    /// The report and every event and frame line.
    Verbose,
}

/// Process-wide output settings, fixed at startup.
#[derive(Debug, Clone, Copy)]
struct Style {
    level: Level,
    color: bool,
}

static STYLE: OnceLock<Style> = OnceLock::new();

/// Fixes the verbosity and the colour switch (call once, before any output).
pub fn init_style(level: Level, color: bool) {
    let _ = STYLE.set(Style { level, color });
}

static TIME: OnceLock<TimeMode> = OnceLock::new();
static MONOCHROME: OnceLock<bool> = OnceLock::new();

/// Fixes the clock of event lines and whether the terminal UI draws without color (call
/// once, before any output).
pub fn init_display(time: TimeMode, monochrome: bool) {
    let _ = TIME.set(time);
    let _ = MONOCHROME.set(monochrome);
}

/// The clock of event lines (UTC before [`init_display`]).
pub fn time_mode() -> TimeMode {
    TIME.get().copied().unwrap_or_default()
}

/// Options of the terminal UI that come from the output flags.
pub fn tui_options() -> kirby_ocpp_tui::TuiOptions {
    kirby_ocpp_tui::TuiOptions {
        monochrome: MONOCHROME.get().copied().unwrap_or(false),
        time: time_mode(),
        ..kirby_ocpp_tui::TuiOptions::default()
    }
}

/// The verbosity of this process (`Normal` before [`init_style`]).
pub fn level() -> Level {
    STYLE.get().map_or(Level::Normal, |style| style.level)
}

/// Does `run`/`suite` show event and frame lines on stdout? Always with `--json` (as before).
pub fn events_on_stdout(json: bool) -> bool {
    json && level() != Level::Quiet || level() == Level::Verbose
}

/// Colour on or off: `always` and `never` are explicit; `auto` means a terminal and no
/// (non-empty) `NO_COLOR`.
pub fn resolve_color(choice: crate::cli::ColorChoice, is_terminal: bool, no_color: bool) -> bool {
    use crate::cli::ColorChoice;
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => is_terminal && !no_color,
    }
}

const GREEN: &str = "32";
const RED: &str = "31";
const YELLOW: &str = "33";

/// Wraps the status word of a human line (`PASS`, `FAIL`, `SKIP`, `PASSED`, `FAILED`, `WARN`,
/// or the `[Error]`/`[Warn]`/`[Success]` level of a log line) in an ANSI colour. The line is
/// already sanitized, so no control character of station text reaches the terminal.
fn colorize(line: &str) -> String {
    // A word and the rest of the line, the separating space included.
    fn word(text: &str) -> (&str, &str) {
        text.split_at(text.find(' ').unwrap_or(text.len()))
    }
    let body = line.trim_start();
    let indent = &line[..line.len() - body.len()];
    // Fleet tag `[id] ` in front.
    let after_tag = match body
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
    {
        Some((_, rest)) if !rest.trim_start().is_empty() => rest.trim_start(),
        _ => body,
    };
    let tag_len = body.len() - after_tag.len();
    let (first, rest) = word(after_tag);
    // Event lines start with a timestamp: the level is the next word.
    let (skip, level, tail) = if first.starts_with(|c: char| c.is_ascii_digit()) {
        let after_space = rest.strip_prefix(' ').unwrap_or(rest);
        let (second, tail) = word(after_space);
        (after_tag.len() - after_space.len(), second, tail)
    } else {
        (0, first, rest)
    };
    let color = match level {
        "PASS" | "PASSED" | "[Success]" => GREEN,
        "FAIL" | "FAILED" | "ERROR" | "[Error]" => RED,
        "WARN" | "SKIP" | "ACTION" | "[Warn]" => YELLOW,
        _ => return line.to_owned(),
    };
    let head = &body[..tag_len + skip];
    format!("{indent}{head}\x1b[{color}m{level}\x1b[0m{tail}")
}

/// What the connection hints need to know about the configuration.
#[derive(Debug, Clone)]
struct ConnectContext {
    /// The URL is `wss://`.
    secure: bool,
    /// The WebSocket subprotocol the station offers.
    subprotocol: String,
}

static CONNECT: OnceLock<ConnectContext> = OnceLock::new();

/// Remembers the URL scheme and the offered subprotocol for [`hint_for`] (call once).
pub fn init_connect_context(url: &str, subprotocol: &str) {
    let _ = CONNECT.set(ConnectContext {
        secure: url.to_ascii_lowercase().starts_with("wss://"),
        subprotocol: subprotocol.to_owned(),
    });
}

/// One line telling what to check for a connection error, by error class; `None` for errors
/// without a known fix. Version-neutral: the subprotocol comes from the configuration.
pub fn hint_for(error: &str) -> Option<String> {
    let context = CONNECT.get_or_init(|| ConnectContext {
        secure: false,
        subprotocol: String::new(),
    });
    hint_with(error, context)
}

fn hint_with(error: &str, context: &ConnectContext) -> Option<String> {
    let text = error.to_ascii_lowercase();
    let offered = &context.subprotocol;
    if text.contains("unknownissuer")
        || text.contains("unknown issuer")
        || text.contains("unknown ca")
        || text.contains("unknownca")
        || text.contains("unknown certificate authority")
    {
        return Some("use --tls-ca or --tls-skip-verify".to_owned());
    }
    if context.secure
        && text.contains("tls handshake failed")
        && (text.contains("eof") || text.contains("corrupt") || text.contains("invalid message"))
    {
        return Some("the server may speak plain ws://".to_owned());
    }
    if !context.secure && text.contains("closed before the upgrade response") {
        return Some("the server may require TLS: try a wss:// URL".to_owned());
    }
    if text.contains("cannot reach the central system") && text.contains("refused") {
        return Some("check the host and port and that the CSMS is running".to_owned());
    }
    if text.contains("certificate required")
        || text.contains("certificaterequired")
        || text.contains("bad certificate")
        || text.contains("badcertificate")
    {
        return Some(
            "the server wants a client certificate: check --tls-cert and --tls-key".to_owned(),
        );
    }
    if text.contains("notvalidforname") || text.contains("not valid for name") {
        return Some(
            "the certificate does not match the host name: use --tls-server-name".to_owned(),
        );
    }
    if let Some(status) = http_status(&text)
        && matches!(status, 401 | 403)
    {
        return Some(format!(
            "HTTP status {status}: check the credentials (AuthorizationKey, URL user:password) and the security profile"
        ));
    }
    if let Some(status) = http_status(&text)
        && matches!(status, 400 | 404)
    {
        return Some(format!(
            "HTTP status {status}, offered subprotocol `{offered}`: check the URL path and --ws-subprotocol"
        ));
    }
    if text.contains("did not negotiate required websocket subprotocol") {
        return Some(format!(
            "offered subprotocol `{offered}`: check the URL path and --ws-subprotocol"
        ));
    }
    None
}

/// The status code of "answered `HTTP/1.1 404 Not Found`" in a lowercased handshake error.
fn http_status(text: &str) -> Option<u16> {
    let (_, after) = text.split_once("answered `http/")?;
    let (_, code) = after.split_once(' ')?;
    code.get(..3)?.parse().ok()
}

/// `error` plus its hint, as one line: `error. Hint: ...`.
pub fn with_hint(error: &str) -> String {
    match hint_for(error) {
        Some(hint) => format!("{error}. Hint: {hint}"),
        None => error.to_owned(),
    }
}

/// Watches a station for the end of the reconnect loop, so a headless run can fail instead of
/// idling forever. The end is read from the snapshot (`reconnect_stopped`), which a lagging
/// event stream cannot lose; the log only supplies the last connection error for messages.
#[derive(Debug)]
pub struct LinkWatch<S> {
    rx: broadcast::Receiver<Event>,
    state: watch::Receiver<S>,
    last_error: Option<String>,
}

/// What one wait of [`LinkWatch::dead`] saw.
enum Step {
    /// The snapshot flag is set (`None`: the station is gone).
    Stopped(Option<String>),
    Event(Result<Event, broadcast::error::RecvError>),
}

impl<S: LinkSnapshot + Clone + Send + Sync + 'static> LinkWatch<S> {
    /// Subscribes now: create it before the station connects, or the first failure is missed.
    pub fn new<H: StationLike<Snap = S>>(handle: &H) -> Self {
        Self::from_parts(handle.subscribe(), handle.watch_snapshot())
    }

    fn from_parts(rx: broadcast::Receiver<Event>, state: watch::Receiver<S>) -> Self {
        Self {
            rx,
            state,
            last_error: None,
        }
    }

    fn note(&mut self, event: &Event) {
        if let Event::Log(record) = event {
            if let Some(error) = record.text.strip_prefix("connection failed: ") {
                self.last_error = Some(error.to_owned());
            } else if record.text.starts_with("disconnected") {
                self.last_error = Some(record.text.clone());
            }
        }
    }

    /// Notes every event that is already queued. A lagged receiver reports the loss once and
    /// then yields the newest events: keep reading until the queue is empty or closed.
    fn catch_up(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(event) => self.note(&event),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(
                    broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed,
                ) => break,
            }
        }
    }

    /// The last connection failure or disconnect logged so far, with its hint. Events still
    /// queued are read first, so a failure logged just before the call is included.
    pub fn last_error(&mut self) -> Option<String> {
        self.catch_up();
        self.last_error.as_deref().map(with_hint)
    }

    /// Resolves with a description when the station gives up reconnecting (`--no-reconnect` or
    /// `--reconnect-max-attempts` used up), or when the station ends.
    pub async fn dead(&mut self) -> String {
        let mut events_open = true;
        loop {
            let step = tokio::select! {
                biased;
                state = self.state.wait_for(|s| s.reconnect_stopped().is_some()) => {
                    Step::Stopped(state.ok().and_then(|s| s.reconnect_stopped().map(str::to_owned)))
                }
                event = self.rx.recv(), if events_open => Step::Event(event),
            };
            match step {
                Step::Stopped(None) => return "the station stopped".to_owned(),
                // The failure log precedes the snapshot change: `describe` picks up what is
                // queued.
                Step::Stopped(Some(reason)) => return self.describe(&reason),
                Step::Event(Ok(event)) => self.note(&event),
                Step::Event(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Step::Event(Err(broadcast::error::RecvError::Closed)) => events_open = false,
            }
        }
    }

    fn describe(&mut self, reason: &str) -> String {
        match self.last_error() {
            Some(last) => format!("reconnect stopped ({reason}); last error: {last}"),
            None => format!("reconnect stopped ({reason})"),
        }
    }
}

/// Sets up the stdout queue; `json` picks the form of its "lines dropped" note.
pub fn init_stdout(json: bool) {
    let _ = STDOUT.set(new_stdout_pump(json));
}

/// Queues one stdout line, made safe for a terminal: control characters, line separators and
/// bidi overrides are replaced (human) or escaped (`json`). Never blocks, never panics.
pub fn stdout_line(line: &str, json: bool) {
    let line = if json {
        escape_json_unsafe(line)
    } else if STYLE.get().is_some_and(|style| style.color) {
        colorize(&sanitize(line))
    } else {
        sanitize(line)
    };
    STDOUT.get_or_init(|| new_stdout_pump(json)).send(&line);
}

/// Writes one line to stderr with a single `write` call (see the `eprintln!` macro of
/// `main.rs`), ignoring errors such as a closed stderr.
pub fn stderr_line(line: &str) {
    use std::io::Write as _;
    // Queued stdout events come first: the final error must not overtake them.
    drain_stdout();
    let mut text = String::with_capacity(line.len() + 1);
    text.push_str(line);
    text.push('\n');
    let _ = io::stderr().lock().write_all(text.as_bytes());
}

/// Writes out the queued stdout lines (bounded wait); call before the process exits.
pub fn flush_stdout() {
    if let Some(pump) = STDOUT.get() {
        STDOUT_CLOSED.store(true, Ordering::Relaxed);
        pump.finish(STDOUT_FLUSH);
    }
}

/// One event as a log line; `None` for events that are not worth a line.
pub fn event_human(event: &Event) -> Option<String> {
    match event {
        Event::Frame(record) => {
            let arrow = match record.direction {
                Direction::In => "<-",
                Direction::Out => "->",
            };
            Some(format!(
                "{}{arrow} {}",
                time_mode().prefix(record.ts),
                record.frame
            ))
        }
        Event::Log(record) => Some(format!(
            "{}[{:?}] {}",
            time_mode().prefix(record.ts),
            record.level,
            record.text
        )),
        Event::StateChanged => None,
    }
}

/// One line for `event`; with `station` (fleet mode) the line says which station it is from:
/// `[id] ` in front of the human form, a `"station"` field in the JSON form. `received` is the
/// `ts` of a `state_changed` event.
fn format_event(
    event: &Event,
    json: bool,
    station: Option<&str>,
    received: DateTime<Utc>,
) -> Option<String> {
    if json {
        let mut value = event_json_at(event, received);
        if let (Some(station), Some(object)) = (station, value.as_object_mut()) {
            object.insert("station".to_owned(), station.into());
        }
        Some(value.to_string())
    } else {
        let line = event_human(event)?;
        Some(tagged(&line, station))
    }
}

/// `line` with the human fleet tag in front, if there is a station.
pub fn tagged(line: &str, station: Option<&str>) -> String {
    match station {
        Some(station) => format!("[{station}] {line}"),
        None => line.to_owned(),
    }
}

/// Background task printing events to stdout (and a log file) until [`Sink::finish`].
#[derive(Debug)]
pub struct Sink {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    stdout: Arc<AtomicBool>,
}

impl Sink {
    /// Subscribes to the station now (so nothing after this call is missed).
    pub fn spawn<H: StationLike>(
        handle: &H,
        json: bool,
        log_file: Option<&Path>,
        stdout: bool,
    ) -> io::Result<Self> {
        let file = log_file
            .map(open_log_file)
            .transpose()?
            .map(|file| LinePump::to_writer(json, file));
        let stdout_on = Arc::new(AtomicBool::new(stdout));
        let mut rx = handle.subscribe();
        let (stop, mut stopped) = oneshot::channel();
        let flag = Arc::clone(&stdout_on);
        let task = tokio::spawn(async move {
            let mut out = Output {
                json,
                file,
                stdout: flag,
            };
            let mut held = Reorder::default();
            loop {
                let due = held.next_due();
                tokio::select! {
                    event = rx.recv() => match event {
                        Ok(event) => {
                            let (ts, line) = held_event(event, Utc::now());
                            held.push(ts, line, Instant::now());
                        }
                        Err(broadcast::error::RecvError::Lagged(missed)) => held.push(
                            None,
                            Line::Note(format!("{missed} events were dropped")),
                            Instant::now(),
                        ),
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    () = sleep_until(due), if due.is_some() => {}
                    _ = &mut stopped => break,
                }
                for line in held.ready(Instant::now()) {
                    out.write_line(&line);
                }
            }
            // Whatever is still queued (the closing frames of a shutdown).
            while let Ok(event) = rx.try_recv() {
                let (ts, line) = held_event(event, Utc::now());
                held.push(ts, line, Instant::now());
            }
            for line in held.drain() {
                out.write_line(&line);
            }
            out.finish_file().await;
        });
        Ok(Self {
            stop,
            task,
            stdout: stdout_on,
        })
    }

    /// Like [`Sink::spawn`] for a whole fleet: every line is tagged with its station id.
    pub fn spawn_fleet(
        mut events: FleetEvents,
        json: bool,
        log_file: Option<&Path>,
        stdout: bool,
    ) -> io::Result<Self> {
        let file = log_file
            .map(open_log_file)
            .transpose()?
            .map(|file| LinePump::to_writer(json, file));
        let stdout_on = Arc::new(AtomicBool::new(stdout));
        let (stop, mut stopped) = oneshot::channel();
        let flag = Arc::clone(&stdout_on);
        let task = tokio::spawn(async move {
            let mut out = Output {
                json,
                file,
                stdout: flag,
            };
            let mut held = Reorder::default();
            loop {
                let due = held.next_due();
                tokio::select! {
                    item = events.recv() => match item {
                        Some(item) => {
                            let received = Utc::now();
                            held.push(item_ts(&item, received), (item, received), Instant::now());
                        }
                        None => break,
                    },
                    () = sleep_until(due), if due.is_some() => {}
                    _ = &mut stopped => break,
                }
                for (item, received) in held.ready(Instant::now()) {
                    out.write_item(&item, received);
                }
            }
            // Whatever is still queued (the closing frames of a shutdown).
            events.stop();
            while let Some(item) = events.recv().await {
                let received = Utc::now();
                held.push(item_ts(&item, received), (item, received), Instant::now());
            }
            for (item, received) in held.drain() {
                out.write_item(&item, received);
            }
            out.finish_file().await;
        });
        Ok(Self {
            stop,
            task,
            stdout: stdout_on,
        })
    }

    /// Starts printing to stdout too (the terminal UI could not be set up).
    pub fn enable_stdout(&self) {
        self.stdout.store(true, Ordering::Relaxed);
    }

    /// Writes everything that is queued, then ends the task.
    pub async fn finish(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// One line of a single station's output, held for [`Reorder`]: an event with the time the
/// sink received it.
enum Line {
    Event(Event, DateTime<Utc>),
    Note(String),
}

/// The line of an event received at `received`, with the stamp it is ordered by: its own,
/// or for `state_changed` (which has none) the time it was received, which is also the `ts`
/// it is printed with.
fn held_event(event: Event, received: DateTime<Utc>) -> (Option<DateTime<Utc>>, Line) {
    (
        Some(event_ts(&event, received)),
        Line::Event(event, received),
    )
}

/// The time stamp of an event; `received` for `state_changed`, which has none.
fn event_ts(event: &Event, received: DateTime<Utc>) -> DateTime<Utc> {
    match event {
        Event::Frame(record) => record.ts,
        Event::Log(record) => record.ts,
        Event::StateChanged => received,
    }
}

fn item_ts(item: &FleetItem, received: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match item {
        FleetItem::Event(event) => Some(event_ts(&event.event, received)),
        FleetItem::Lagged { .. } => None,
    }
}

/// Sleeps until `due`, forever without one (the branch is disabled then).
async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}

struct Output {
    json: bool,
    /// Written by a helper thread: a stalled file cannot block the runtime.
    file: Option<LinePump>,
    stdout: Arc<AtomicBool>,
}

impl Output {
    /// Waits (off the runtime threads, bounded) until the file thread has written every line.
    async fn finish_file(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = tokio::task::spawn_blocking(move || file.finish(FILE_FLUSH)).await;
        }
    }

    fn write(&mut self, event: &Event, station: Option<&str>, received: DateTime<Utc>) {
        if let Some(line) = format_event(event, self.json, station, received) {
            self.line(&line);
        }
    }

    fn write_line(&mut self, line: &Line) {
        match line {
            Line::Event(event, received) => self.write(event, None, *received),
            Line::Note(text) => self.write_note(text, None),
        }
    }

    fn write_item(&mut self, item: &FleetItem, received: DateTime<Utc>) {
        match item {
            FleetItem::Event(event) => self.write(&event.event, Some(&event.station_id), received),
            FleetItem::Lagged { station_id, missed } => {
                self.write_note(&format!("{missed} events were dropped"), Some(station_id));
            }
        }
    }

    fn write_note(&mut self, text: &str, station: Option<&str>) {
        let line = if self.json {
            let mut value = json!({"type": "note", "text": text});
            if let (Some(station), Some(object)) = (station, value.as_object_mut()) {
                object.insert("station".to_owned(), station.into());
            }
            value.to_string()
        } else {
            tagged(&format!("note: {text}"), station)
        };
        self.line(&line);
    }

    fn line(&mut self, line: &str) {
        // Station-supplied text must not forge lines or drive the terminal, on stdout or in
        // the file. The file goes first and stdout never blocks it: a closed or unread pipe
        // costs stdout lines only.
        let line = if self.json {
            escape_json_unsafe(line)
        } else {
            sanitize(line)
        };
        if let Some(file) = &self.file {
            file.send(&line);
        }
        if self.stdout.load(Ordering::Relaxed) {
            stdout_line(&line, self.json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ColorChoice;

    #[test]
    fn colorize_marks_status_words_only() {
        let green = "\x1b[32m";
        let reset = "\x1b[0m";
        assert_eq!(
            colorize("  PASS  1 hello (3 ms)"),
            format!("  {green}PASS{reset}  1 hello (3 ms)")
        );
        assert_eq!(
            colorize("[CP-1]   FAIL  2 x (1 ms): boom"),
            format!("[CP-1]   \x1b[31mFAIL{reset}  2 x (1 ms): boom")
        );
        assert_eq!(
            colorize("PASSED in 5 ms"),
            format!("{green}PASSED{reset} in 5 ms")
        );
        assert_eq!(
            colorize("ACTION TC_B_20_CSMS [CP-1]: Reset it."),
            format!("\x1b[33mACTION{reset} TC_B_20_CSMS [CP-1]: Reset it.")
        );
        assert_eq!(
            colorize("12:00:01.300 [Warn] slow"),
            format!("12:00:01.300 \x1b[33m[Warn]{reset} slow")
        );
        assert_eq!(
            colorize("[CP-1] 12:00:01.300 [Error]"),
            format!("[CP-1] 12:00:01.300 \x1b[31m[Error]{reset}")
        );
        // Frames, ordinary words and a status word later in the line stay plain.
        for plain in [
            "12:00:01.234 -> [2,\"1\",\"Heartbeat\",{}]",
            "12:00:01.234 [Info] FAIL inside text",
            "suite: 1/2 scenarios passed, FAILED: x",
            "scenario charge-session",
            "",
        ] {
            assert_eq!(colorize(plain), plain);
        }
    }

    #[test]
    fn a_held_state_change_keeps_the_time_it_was_received() {
        use kirby_ocpp_core::station::{FrameRecord, LogLevel, LogRecord};
        let base = DateTime::from_timestamp_millis(1_800_000_000_000).unwrap();
        let ms = chrono::Duration::milliseconds;
        let frame = Event::Frame(FrameRecord {
            ts: base,
            direction: Direction::In,
            msg_id: Some("1".to_owned()),
            action: None,
            frame: json!([3, "1", {}]),
        });
        let log = Event::Log(LogRecord {
            ts: base + ms(5),
            level: LogLevel::Info,
            text: "accepted".to_owned(),
        });
        // The frame arrives late, after the state change that the station published.
        let now = Instant::now();
        let mut held = Reorder::default();
        for (event, received) in [
            (Event::StateChanged, base + ms(1)),
            (frame, base + ms(2)),
            (log, base + ms(6)),
        ] {
            let (ts, line) = held_event(event, received);
            held.push(ts, line, now);
        }
        let stamps: Vec<DateTime<Utc>> = held
            .drain()
            .iter()
            .map(|line| {
                let Line::Event(event, received) = line else {
                    panic!("an event");
                };
                let text = format_event(event, true, None, *received).unwrap();
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                value["ts"].as_str().unwrap().parse().unwrap()
            })
            .collect();
        assert_eq!(stamps, [base, base + ms(1), base + ms(5)]);
    }

    #[test]
    fn color_choice_resolution() {
        assert!(resolve_color(ColorChoice::Auto, true, false));
        assert!(!resolve_color(ColorChoice::Auto, true, true));
        assert!(!resolve_color(ColorChoice::Auto, false, false));
        assert!(resolve_color(ColorChoice::Always, false, true));
        assert!(!resolve_color(ColorChoice::Never, true, false));
    }

    #[test]
    fn hints_by_error_class() {
        let plain = ConnectContext {
            secure: false,
            subprotocol: "ocpp1.6".to_owned(),
        };
        let secure = ConnectContext {
            secure: true,
            ..plain.clone()
        };
        let hint = |error: &str, context: &ConnectContext| hint_with(error, context);
        assert!(
            hint(
                "cannot reach the central system: 127.0.0.1:1: Connection refused (os error 111)",
                &plain
            )
            .unwrap()
            .contains("check the host and port")
        );
        assert!(
            hint("TLS handshake failed: peer closed connection without sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof (eof)", &secure)
                .unwrap()
                .contains("plain ws://")
        );
        // A plain ws:// URL whose peer closes before answering the upgrade: try wss://.
        let closed =
            "WebSocket handshake failed: the connection closed before the upgrade response";
        assert!(hint(closed, &plain).unwrap().contains("wss://"));
        assert_eq!(hint(closed, &secure), None);
        // Not a TLS URL: no plain-ws advice.
        assert_eq!(hint("TLS handshake failed: unexpected eof", &plain), None);
        assert_eq!(
            hint(
                "TLS handshake failed: invalid peer certificate: UnknownIssuer",
                &secure
            )
            .unwrap(),
            "use --tls-ca or --tls-skip-verify"
        );
        let status = hint(
            "WebSocket handshake failed: the central system answered `HTTP/1.1 404 Not Found` instead of 101 Switching Protocols",
            &plain,
        )
        .unwrap();
        assert!(
            status.contains("404")
                && status.contains("`ocpp1.6`")
                && status.contains("--ws-subprotocol"),
            "{status}"
        );
        assert!(
            hint(
                "central system did not negotiate required WebSocket subprotocol ocpp1.6",
                &plain
            )
            .unwrap()
            .contains("--ws-subprotocol")
        );
        let denied = hint(
            "WebSocket handshake failed: the central system answered `HTTP/1.1 401 Unauthorized` instead of 101",
            &plain,
        )
        .unwrap();
        assert!(
            denied.contains("credentials") && !denied.contains("subprotocol"),
            "{denied}"
        );
        assert!(
            hint(
                "TLS handshake failed: received fatal alert: CertificateRequired",
                &secure
            )
            .unwrap()
            .contains("--tls-cert")
        );
        assert!(
            hint(
                "TLS handshake failed: invalid peer certificate: NotValidForName",
                &secure
            )
            .unwrap()
            .contains("--tls-server-name")
        );
        // Other statuses and unknown errors get no hint.
        assert_eq!(
            hint(
                "WebSocket handshake failed: the central system answered `HTTP/1.1 500 Oops` instead of 101",
                &plain
            ),
            None
        );
        assert_eq!(hint("connection attempt timed out", &plain), None);
    }

    use kirby_ocpp_core::station::Snapshot;

    fn log_event(text: &str) -> Event {
        Event::Log(kirby_ocpp_core::station::LogRecord {
            ts: chrono::Utc::now(),
            level: kirby_ocpp_core::station::LogLevel::Info,
            text: text.to_owned(),
        })
    }

    const WAIT: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn link_watch_ends_on_the_snapshot_flag_after_lost_events() {
        let config = kirby_ocpp_core::config::StationConfig::new("ws://h/p");
        let (state_tx, state_rx) = watch::channel(Snapshot::initial(&config));
        // A one-slot channel that overflowed: the receiver has lost events, including any
        // "reconnect stopped" line.
        let (event_tx, event_rx) = broadcast::channel(1);
        for _ in 0..3 {
            event_tx.send(log_event("noise")).unwrap();
        }
        let mut watch = LinkWatch::from_parts(event_rx, state_rx);
        // Down without the flag (a deliberate disconnect) is not a give-up, however long.
        let early = tokio::time::timeout(Duration::from_millis(300), watch.dead()).await;
        assert!(early.is_err(), "reported a give-up without the flag");
        event_tx
            .send(log_event("connection failed: refused"))
            .unwrap();
        state_tx.send_modify(|s| s.reconnect_stopped = Some("after 2 failed attempt(s)".into()));
        let text = tokio::time::timeout(WAIT, watch.dead()).await.unwrap();
        assert!(
            text.contains("reconnect stopped (after 2 failed attempt(s))"),
            "{text}"
        );
        assert!(text.contains("last error: refused"), "{text}");
    }

    #[tokio::test]
    async fn link_watch_keeps_the_last_error_when_the_drain_lags() {
        let config = kirby_ocpp_core::config::StationConfig::new("ws://h/p");
        let (state_tx, state_rx) = watch::channel(Snapshot::initial(&config));
        let (event_tx, event_rx) = broadcast::channel(1);
        // The receiver is already behind when the flag is set: the drain meets `Lagged`
        // first and must still reach the newest event.
        for _ in 0..3 {
            event_tx.send(log_event("noise")).unwrap();
        }
        event_tx
            .send(log_event("connection failed: refused"))
            .unwrap();
        state_tx.send_modify(|s| s.reconnect_stopped = Some("after 1 failed attempt(s)".into()));
        let mut watch = LinkWatch::from_parts(event_rx, state_rx);
        let text = tokio::time::timeout(WAIT, watch.dead()).await.unwrap();
        assert!(text.contains("last error: refused"), "{text}");
    }

    #[test]
    fn last_error_includes_a_failure_that_is_still_queued() {
        // The boot-wait timeout asks for the last error without `dead` running: a failure
        // logged just before must still be named.
        let config = kirby_ocpp_core::config::StationConfig::new("ws://h/p");
        let (_state_tx, state_rx) = watch::channel(Snapshot::initial(&config));
        let (event_tx, event_rx) = broadcast::channel(4);
        let mut watch = LinkWatch::from_parts(event_rx, state_rx);
        event_tx
            .send(log_event("connection failed: refused"))
            .unwrap();
        assert_eq!(
            watch.last_error().as_deref(),
            Some(with_hint("refused").as_str())
        );
    }

    #[tokio::test]
    async fn link_watch_reports_a_stopped_station() {
        let config = kirby_ocpp_core::config::StationConfig::new("ws://h/p");
        let (state_tx, state_rx) = watch::channel(Snapshot::initial(&config));
        let (_event_tx, event_rx) = broadcast::channel(4);
        let mut watch = LinkWatch::from_parts(event_rx, state_rx);
        drop(state_tx);
        let text = tokio::time::timeout(WAIT, watch.dead()).await.unwrap();
        assert_eq!(text, "the station stopped");
    }
}
