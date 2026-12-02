//! A short hold that prints station events in the order of their time stamps.
//!
//! Frames are stamped by the connection task and reach the event stream after a hop through
//! the station, while log lines are stamped by the station itself. A frame can therefore
//! arrive a little after a log line that was stamped later. Holding each event for a moment
//! and releasing the held events sorted by time stamp puts them back in order.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

/// How long an event is held before it may be printed.
pub const HOLD: Duration = Duration::from_millis(20);

/// Most events held at once; beyond it the oldest are released at once.
const CAP: usize = 256;

/// Events waiting to be printed, sorted by time stamp (stable for equal stamps).
#[derive(Debug)]
pub struct Reorder<T> {
    held: VecDeque<Held<T>>,
    /// The newest time stamp seen, given to items without one.
    newest: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct Held<T> {
    ts: Option<DateTime<Utc>>,
    arrived: Instant,
    item: T,
}

impl<T> Default for Reorder<T> {
    fn default() -> Self {
        Self {
            held: VecDeque::new(),
            newest: None,
        }
    }
}

impl<T> Reorder<T> {
    /// Holds `item`, stamped `ts`; an item without a stamp keeps its place after the items
    /// that arrived before it.
    pub fn push(&mut self, ts: Option<DateTime<Utc>>, item: T, now: Instant) {
        let ts = ts.or(self.newest);
        if let Some(stamp) = ts {
            self.newest = Some(self.newest.map_or(stamp, |newest| newest.max(stamp)));
        }
        let at = match ts {
            Some(stamp) => self
                .held
                .iter()
                .rposition(|held| held.ts.is_none_or(|other| other <= stamp))
                .map_or(0, |index| index + 1),
            None => self.held.len(),
        };
        self.held.insert(
            at,
            Held {
                ts,
                arrived: now,
                item,
            },
        );
    }

    /// The items that may be printed at `now`, oldest stamp first: the front while it was
    /// held long enough, and whatever exceeds the cap.
    pub fn ready(&mut self, now: Instant) -> Vec<T> {
        let mut out = Vec::new();
        while let Some(front) = self.held.front() {
            let due = now.saturating_duration_since(front.arrived) >= HOLD;
            if !due && self.held.len() <= CAP {
                break;
            }
            if let Some(held) = self.held.pop_front() {
                out.push(held.item);
            }
        }
        out
    }

    /// Every held item, oldest stamp first.
    pub fn drain(&mut self) -> Vec<T> {
        self.held.drain(..).map(|held| held.item).collect()
    }

    /// When the front item may be printed; `None` when nothing is held.
    pub fn next_due(&self) -> Option<Instant> {
        self.held.front().map(|front| front.arrived + HOLD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms)
    }

    #[test]
    fn a_late_frame_is_printed_before_the_line_stamped_after_it() {
        let start = Instant::now();
        let mut held = Reorder::default();
        held.push(at(148), "accepted", start);
        held.push(at(147), "<- result", start + Duration::from_millis(1));
        assert_eq!(held.ready(start), Vec::<&str>::new());
        let due = start + HOLD + Duration::from_millis(1);
        assert_eq!(held.next_due(), Some(due));
        assert_eq!(held.ready(due), ["<- result", "accepted"]);
        assert_eq!(held.next_due(), None);
    }

    #[test]
    fn equal_stamps_and_unstamped_items_keep_their_arrival_order() {
        let now = Instant::now();
        let mut held = Reorder::default();
        held.push(at(5), "a", now);
        held.push(None, "changed", now);
        held.push(at(5), "b", now);
        held.push(at(4), "early", now);
        assert_eq!(held.drain(), ["early", "a", "changed", "b"]);
        // Nothing seen yet: an unstamped item goes in arrival order.
        let mut held = Reorder::default();
        held.push(None, "first", now);
        held.push(at(1), "second", now);
        assert_eq!(held.drain(), ["first", "second"]);
    }

    #[test]
    fn the_front_waits_for_its_own_hold_and_the_cap_releases_at_once() {
        let start = Instant::now();
        let mut held = Reorder::default();
        held.push(at(10), "old", start);
        held.push(at(20), "new", start + HOLD);
        assert_eq!(held.ready(start + HOLD), ["old"]);
        assert_eq!(held.ready(start + HOLD * 2), ["new"]);
        let mut held = Reorder::default();
        for n in 0..=CAP {
            held.push(at(i64::try_from(n).unwrap()), n, start);
        }
        assert_eq!(held.ready(start), [0]);
    }
}
