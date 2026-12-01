//! A bounded ring of rendered events, with shared IDs and replay for reconnecting streams.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use super::escape_json_unsafe;

/// Events the ring holds at most.
const RING_EVENTS: usize = 1024;
/// Bytes of event text the ring holds at most (an event larger than that is still kept alone).
const RING_BYTES: usize = 8 * 1024 * 1024;

/// One event of the log, as sent to a client.
pub struct Entry {
    /// The event's ID, shared by all readers.
    pub id: u64,
    /// The SSE `event:` name, the `type` of the JSON in `data`.
    pub event: String,
    /// Serialized JSON sent in the SSE `data:` line.
    pub data: String,
    /// The station the event is about; `None` for an event without one.
    pub station: Option<String>,
    /// Sent to every stream, whatever its station filter (a note about lost events).
    pub global: bool,
}

#[derive(Debug)]
struct Ring {
    entries: VecDeque<Arc<Entry>>,
    bytes: usize,
    /// The id of the newest entry (the seed while the ring is empty). Ids of the entries are
    /// consecutive, so the entry with id `i` sits at index `i - (head + 1 - len)`.
    head: u64,
    /// The producer ended: no entry will be added.
    closed: bool,
}

impl Ring {
    fn oldest(&self) -> u64 {
        self.head + 1 - self.entries.len() as u64
    }
}

/// The log: the ring and the signal that wakes the streams.
#[derive(Debug)]
pub struct EventLog {
    ring: Mutex<Ring>,
    signal: watch::Sender<()>,
    max_events: usize,
    max_bytes: usize,
}

/// What a client asks for when it opens a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// Nothing: events from now on.
    Fresh,
    /// The events after this id, which the client saw last.
    From(u64),
    /// A `Last-Event-ID` that is no id.
    Unusable,
}

/// How a stream starts.
#[derive(Debug, PartialEq, Eq)]
pub struct Start {
    /// The id of the first entry the stream reads.
    pub next: u64,
    /// The id of the newest entry when the requested id could not be resumed.
    pub resync: Option<u64>,
}

/// One read of the ring.
#[derive(Debug)]
pub struct Batch {
    /// Matching entries in log order.
    pub entries: Vec<Arc<Entry>>,
    /// The id of the first entry not read yet.
    pub next: u64,
    /// Entries the reader lost because it fell behind the ring, and the id the read resumed at.
    pub lagged: Option<(u64, u64)>,
    /// The log ended and the reader has read all of it.
    pub done: bool,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl EventLog {
    /// An empty log whose first entry gets the id `seed + 1`. Ids from an earlier run of the
    /// server are smaller than the seed of this one when the seed is the start time.
    pub fn new(seed: u64) -> Arc<Self> {
        Self::with_caps(seed, RING_EVENTS, RING_BYTES)
    }

    fn with_caps(seed: u64, max_events: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            ring: Mutex::new(Ring {
                entries: VecDeque::new(),
                bytes: 0,
                head: seed,
                closed: false,
            }),
            signal: watch::channel(()).0,
            max_events: max_events.max(1),
            max_bytes,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A receiver that is woken by every new entry and by the end of the log.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.signal.subscribe()
    }

    /// Appends serialized JSON with its SSE event name and optional station ID.
    /// The oldest entries are evicted when the ring exceeds its caps.
    /// Use a fixed event name without line breaks.
    pub fn push(&self, station: Option<String>, event: &str, data: &str) {
        self.append(station, false, event, data);
    }

    /// Appends an event visible to every stream, including those with a station filter.
    /// Use a fixed event name without line breaks.
    pub fn push_global(&self, event: &str, data: &str) {
        self.append(None, true, event, data);
    }

    fn append(&self, station: Option<String>, global: bool, event: &str, data: &str) {
        let event = event.to_owned();
        let data = escape_json_unsafe(data);
        {
            let mut ring = self.lock();
            ring.head += 1;
            let entry = Entry {
                id: ring.head,
                event,
                data,
                station,
                global,
            };
            ring.bytes += entry.data.len();
            ring.entries.push_back(Arc::new(entry));
            while ring.entries.len() > 1
                && (ring.entries.len() > self.max_events || ring.bytes > self.max_bytes)
            {
                if let Some(old) = ring.entries.pop_front() {
                    ring.bytes = ring.bytes.saturating_sub(old.data.len());
                }
            }
        }
        self.signal.send_replace(());
    }

    /// Ends the log: streams read what is left and finish.
    pub fn close(&self) {
        self.lock().closed = true;
        self.signal.send_replace(());
    }

    /// Where a new stream starts. A client that names the id it saw last resumes right after
    /// it when the entry after it is still held; otherwise the stream starts at the head and
    /// says so. Decided under the same lock as the later reads, so nothing is lost or
    /// repeated in between.
    pub fn start(&self, resume: Resume) -> Start {
        let ring = self.lock();
        let fresh = Start {
            next: ring.head + 1,
            resync: None,
        };
        match resume {
            Resume::Fresh => fresh,
            Resume::From(id) if id <= ring.head && id + 1 >= ring.oldest() => Start {
                next: id + 1,
                resync: None,
            },
            Resume::From(_) | Resume::Unusable => Start {
                resync: Some(ring.head),
                ..fresh
            },
        }
    }

    /// Reads up to `max` entries from `next` on that pass `filter` (a station id; entries
    /// that are `global` always pass). The read covers every entry up to `Batch::next`,
    /// whether it passed or not.
    pub fn read(&self, next: u64, filter: Option<&str>, max: usize) -> Batch {
        self.lock().read(next, filter, max)
    }

    /// The id after which only entries newer than now follow: the newest held entry that
    /// passes `filter` (as in [`EventLog::read`]), or the newest entry of all (the seed while
    /// the ring is empty) when none passes. As a `since` or a resume id it misses nothing of
    /// `filter`.
    pub fn latest(&self, filter: Option<&str>) -> u64 {
        self.lock().latest(filter)
    }

    /// [`EventLog::read`] and [`EventLog::latest`] under one lock, so `latest` is never older
    /// than the last entry of the page.
    pub fn read_with_latest(&self, next: u64, filter: Option<&str>, max: usize) -> (Batch, u64) {
        let ring = self.lock();
        (ring.read(next, filter, max), ring.latest(filter))
    }

    /// The id of the newest entry.
    #[cfg(test)]
    fn head(&self) -> u64 {
        self.lock().head
    }
}

impl Ring {
    fn read(&self, next: u64, filter: Option<&str>, max: usize) -> Batch {
        let oldest = self.oldest();
        let mut next = next;
        let mut lagged = None;
        if next < oldest {
            lagged = Some((oldest - next, oldest));
            next = oldest;
        }
        let mut entries = Vec::new();
        let mut index = usize::try_from(next - oldest).unwrap_or(usize::MAX);
        while entries.len() < max {
            let Some(entry) = self.entries.get(index) else {
                break;
            };
            if passes(entry, filter) {
                entries.push(Arc::clone(entry));
            }
            index += 1;
        }
        let next = oldest + index as u64;
        Batch {
            entries,
            next,
            lagged,
            done: self.closed && next > self.head,
        }
    }

    fn latest(&self, filter: Option<&str>) -> u64 {
        self.entries
            .iter()
            .rev()
            .find(|entry| passes(entry, filter))
            .map_or(self.head, |entry| entry.id)
    }
}

/// Whether `entry` passes the station `filter`; a `global` entry always does.
fn passes(entry: &Entry, filter: Option<&str>) -> bool {
    entry.global || filter.is_none_or(|wanted| entry.station.as_deref() == Some(wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(log: &EventLog, station: &str) {
        log.push(
            Some(station.to_owned()),
            "frame",
            r#"{"n":1,"type":"frame"}"#,
        );
    }

    fn ids(batch: &Batch) -> Vec<u64> {
        batch.entries.iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn ids_are_consecutive_after_the_seed() {
        let log = EventLog::new(100);
        push(&log, "A");
        push(&log, "B");
        let batch = log.read(101, None, 10);
        assert_eq!(ids(&batch), [101, 102]);
        assert_eq!(batch.next, 103);
        assert_eq!(batch.lagged, None);
        assert!(!batch.done);
        assert_eq!(batch.entries[0].event, "frame");
        assert_eq!(log.head(), 102);
    }

    #[test]
    fn the_ring_drops_the_oldest_by_count_and_by_bytes() {
        let log = EventLog::with_caps(0, 3, usize::MAX);
        for _ in 0..5 {
            push(&log, "A");
        }
        let batch = log.read(1, None, 10);
        assert_eq!(batch.lagged, Some((2, 3)));
        assert_eq!(ids(&batch), [3, 4, 5]);

        let one = log.read(5, None, 10).entries[0].data.len();
        let log = EventLog::with_caps(0, 100, one * 2);
        for _ in 0..5 {
            push(&log, "A");
        }
        assert_eq!(ids(&log.read(1, None, 10)), [4, 5]);
        // One entry bigger than the byte cap is still kept.
        let log = EventLog::with_caps(0, 100, 1);
        push(&log, "A");
        assert_eq!(ids(&log.read(1, None, 10)), [1]);
    }

    #[test]
    fn start_resumes_in_range_and_resyncs_out_of_range() {
        let log = EventLog::with_caps(1000, 3, usize::MAX);
        // Empty log: the head is the seed, only the seed itself resumes.
        let at = |next, resync| Start { next, resync };
        assert_eq!(log.start(Resume::Fresh), at(1001, None));
        assert_eq!(log.start(Resume::From(1000)), at(1001, None));
        assert_eq!(log.start(Resume::From(999)).resync, Some(1000));
        for _ in 0..5 {
            push(&log, "A");
        }
        // Entries 1003..=1005 are held.
        assert_eq!(log.start(Resume::Fresh), at(1006, None));
        assert_eq!(log.start(Resume::From(1005)), at(1006, None));
        assert_eq!(log.start(Resume::From(1003)), at(1004, None));
        // The entry after 1002 is held, so 1002 resumes; 1001 does not.
        assert_eq!(log.start(Resume::From(1002)), at(1003, None));
        assert_eq!(log.start(Resume::From(1001)), at(1006, Some(1005)));
        // An id from the future, or text that is no id: resync at the head.
        assert_eq!(log.start(Resume::From(9999)), at(1006, Some(1005)));
        assert_eq!(log.start(Resume::Unusable), at(1006, Some(1005)));
        // An id from an earlier run (smaller than the seed) never resumes.
        assert_eq!(log.start(Resume::From(7)).resync, Some(1005));
    }

    #[test]
    fn reads_filter_by_station_and_still_advance() {
        let log = EventLog::new(0);
        push(&log, "A");
        push(&log, "B");
        log.push_global("note", r#"{"text":"x","type":"note"}"#);
        push(&log, "A");
        let batch = log.read(1, Some("B"), 10);
        assert_eq!(ids(&batch), [2, 3]);
        assert_eq!(batch.next, 5);
        let batch = log.read(1, Some("GHOST"), 10);
        assert_eq!(ids(&batch), [3]);
        // `max` stops the read; `next` is the first entry not read.
        let batch = log.read(1, None, 2);
        assert_eq!(ids(&batch), [1, 2]);
        assert_eq!(batch.next, 3);
        let batch = log.read(5, None, 2);
        assert!(batch.entries.is_empty());
        assert_eq!(batch.next, 5);
    }

    #[test]
    fn latest_is_the_newest_held_entry_of_the_filter_or_the_head() {
        let log = EventLog::with_caps(10, 3, usize::MAX);
        // Empty ring: the seed, which resumes a stream and is a valid `since`.
        assert_eq!(log.latest(None), 10);
        assert_eq!(log.start(Resume::From(log.latest(None))).resync, None);
        push(&log, "A");
        push(&log, "B");
        assert_eq!(log.latest(None), 12);
        assert_eq!(log.latest(Some("A")), 11);
        // A station with no held entry: the newest entry of all, so a later read or stream
        // from it misses nothing of that station.
        assert_eq!(log.latest(Some("GHOST")), 12);
        log.push_global("note", r#"{"text":"x","type":"note"}"#);
        assert_eq!(log.latest(Some("GHOST")), 13);
        // Entry 11 of A is evicted: A holds nothing any more but the global note.
        push(&log, "B");
        assert_eq!(log.latest(Some("A")), 13);
        push(&log, "B");
        push(&log, "B");
        let since = log.latest(Some("A"));
        assert_eq!(since, 16);
        assert_eq!(log.start(Resume::From(since)).resync, None);
        push(&log, "A");
        assert_eq!(ids(&log.read(since + 1, Some("A"), 10)), [17]);
    }

    #[test]
    fn a_page_and_its_latest_come_from_one_read() {
        let log = EventLog::new(0);
        push(&log, "A");
        push(&log, "B");
        push(&log, "A");
        push(&log, "B");
        let (batch, latest) = log.read_with_latest(1, Some("A"), 1);
        assert_eq!(ids(&batch), [1]);
        assert_eq!(latest, 3);
        let (batch, latest) = log.read_with_latest(1, Some("A"), 10);
        assert_eq!(ids(&batch), [1, 3]);
        assert_eq!(latest, 3);
    }

    #[test]
    fn a_closed_log_is_done_once_it_is_read() {
        let log = EventLog::new(0);
        push(&log, "A");
        log.close();
        let batch = log.read(1, None, 10);
        assert!(batch.done);
        assert!(!log.read(1, None, 0).done);
    }
}
