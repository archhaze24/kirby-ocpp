//! Command tickets: a caller can withdraw a station command that has not started yet.
//!
//! [`StationHandle::send_ticketed`](crate::station::StationHandle::send_ticketed) and
//! [`Station2Handle::send_ticketed`](crate::station2::Station2Handle::send_ticketed) carry a
//! [`CommandTicket`]. A command whose answer waits on a CALL is executed only once the
//! connection's CALL queue is idle, so its CALLs go out right away and in call order. Until
//! then it waits, and dropping the `send_ticketed` future (a timeout, a cancelled `select!`,
//! a dropped task) withdraws it: the station never runs it, changes no state and records
//! nothing. Once the station has started a command, it runs to the end and its answer
//! applies.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;
use serde::Serialize;

use crate::ws::Connection;

const WAITING: u8 = 0;
const STARTED: u8 = 1;
const WITHDRAWN: u8 = 2;

/// Shared state of one ticketed command, between its caller and the station.
#[derive(Clone, Debug, Default)]
pub struct CommandTicket(Arc<AtomicU8>);

/// Where a ticketed command stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandState {
    /// The station has not started the command yet.
    Waiting,
    /// The station started the command; it runs to the end and its answer applies.
    Started,
    /// The caller gave up before the station started the command; it never runs.
    Withdrawn,
}

impl CommandTicket {
    /// A fresh ticket, waiting.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current state.
    pub fn state(&self) -> CommandState {
        decode(self.0.load(Ordering::Acquire))
    }

    /// Marks the command as started. `false` when it was withdrawn (or started) before.
    pub(crate) fn start(&self) -> bool {
        self.0
            .compare_exchange(WAITING, STARTED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Withdraws the command if the station has not started it yet. Returns the final state:
    /// [`CommandState::Withdrawn`], or [`CommandState::Started`] when it is too late.
    pub fn withdraw(&self) -> CommandState {
        match self
            .0
            .compare_exchange(WAITING, WITHDRAWN, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => CommandState::Withdrawn,
            Err(state) => decode(state),
        }
    }
}

fn decode(state: u8) -> CommandState {
    match state {
        WAITING => CommandState::Waiting,
        STARTED => CommandState::Started,
        _ => CommandState::Withdrawn,
    }
}

/// Withdraws the ticket when the future that owns this guard ends or is dropped. A command
/// the station started is not affected, so no ticket is left waiting once its caller is gone.
pub(crate) struct WithdrawOnDrop(pub(crate) CommandTicket);

impl Drop for WithdrawOnDrop {
    fn drop(&mut self) {
        let _ = self.0.withdraw();
    }
}

/// The connection granted (`Some`, with its count of CALLs taken at that moment) or dropped
/// (`None`) the slot of the deferred command `key`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotReady {
    pub(crate) key: u64,
    pub(crate) received: Option<u64>,
}

/// A ticketed command waiting for its slot.
pub(crate) struct Deferred<C, R> {
    pub(crate) command: C,
    pub(crate) reply: R,
    pub(crate) ticket: CommandTicket,
    /// The link generation the slot was queued on.
    pub(crate) generation: u64,
}

/// Commands of one station actor that wait for their slot on the connection, keyed in
/// arrival order. An entry without a slot future (the connection refused the slot) waits
/// for the link generation to change.
pub(crate) struct Deferrals<C, R> {
    entries: BTreeMap<u64, Deferred<C, R>>,
    slots: FuturesUnordered<BoxFuture<'static, SlotReady>>,
    next_key: u64,
}

impl<C, R> Default for Deferrals<C, R> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            slots: FuturesUnordered::new(),
            next_key: 0,
        }
    }
}

impl<C, R> Deferrals<C, R> {
    /// Queues a slot for `deferred` on `connection`. Withdrawn entries are removed first and
    /// returned, so the map holds at most one entry per caller that still waits.
    pub(crate) fn defer(
        &mut self,
        connection: &Connection,
        deferred: Deferred<C, R>,
    ) -> Vec<Deferred<C, R>> {
        let withdrawn = self.take_withdrawn();
        let key = self.next_key;
        self.next_key += 1;
        if let Ok(ready) = connection.enqueue_slot(&deferred.ticket) {
            self.slots.push(Box::pin(async move {
                SlotReady {
                    key,
                    received: ready.await.ok(),
                }
            }));
        }
        self.entries.insert(key, deferred);
        withdrawn
    }

    /// Keeps `deferred` without a slot until the link generation changes.
    pub(crate) fn park(&mut self, deferred: Deferred<C, R>) {
        let key = self.next_key;
        self.next_key += 1;
        self.entries.insert(key, deferred);
    }

    /// Removes the entry of a resolved slot.
    pub(crate) fn take(&mut self, key: u64) -> Option<Deferred<C, R>> {
        self.entries.remove(&key)
    }

    /// Removes, in arrival order, the entries queued on another link generation than
    /// `generation`. Their slots died with that link; a late slot answer finds no entry.
    pub(crate) fn take_stale(&mut self, generation: u64) -> Vec<Deferred<C, R>> {
        if self
            .entries
            .values()
            .all(|entry| entry.generation == generation)
        {
            return Vec::new();
        }
        let (stale, current): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|(_, entry)| entry.generation != generation);
        self.entries = current;
        stale.into_values().collect()
    }

    fn take_withdrawn(&mut self) -> Vec<Deferred<C, R>> {
        if self
            .entries
            .values()
            .all(|entry| entry.ticket.state() != CommandState::Withdrawn)
        {
            return Vec::new();
        }
        let (withdrawn, waiting): (BTreeMap<_, _>, BTreeMap<_, _>) =
            std::mem::take(&mut self.entries)
                .into_iter()
                .partition(|(_, entry)| entry.ticket.state() == CommandState::Withdrawn);
        self.entries = waiting;
        withdrawn.into_values().collect()
    }

    /// The next resolved slot; pending while there is none.
    pub(crate) async fn next(&mut self) -> SlotReady {
        use futures_util::StreamExt;
        match self.slots.next().await {
            Some(ready) => ready,
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_starts_or_is_withdrawn_once() {
        let ticket = CommandTicket::new();
        assert_eq!(ticket.state(), CommandState::Waiting);
        assert!(ticket.start());
        assert!(!ticket.start());
        assert_eq!(ticket.withdraw(), CommandState::Started);
        assert_eq!(ticket.state(), CommandState::Started);

        let ticket = CommandTicket::new();
        let caller = ticket.clone();
        assert_eq!(caller.withdraw(), CommandState::Withdrawn);
        assert!(!ticket.start());
        assert_eq!(ticket.state(), CommandState::Withdrawn);
    }

    #[test]
    fn the_guard_withdraws_only_a_waiting_ticket() {
        let waiting = CommandTicket::new();
        drop(WithdrawOnDrop(waiting.clone()));
        assert_eq!(waiting.state(), CommandState::Withdrawn);

        let started = CommandTicket::new();
        assert!(started.start());
        drop(WithdrawOnDrop(started.clone()));
        assert_eq!(started.state(), CommandState::Started);
    }

    #[test]
    fn states_serialize_in_snake_case() {
        assert_eq!(
            serde_json::to_value(CommandState::Withdrawn).unwrap(),
            serde_json::json!("withdrawn")
        );
        assert_eq!(
            serde_json::to_value(CommandState::Started).unwrap(),
            serde_json::json!("started")
        );
    }
}
