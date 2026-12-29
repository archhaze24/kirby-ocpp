//! A master pass with a transaction selector (C16.FR.01, C16.FR.07).
//! Keep the token inside the actor. Only the EVSE numbers appear on the display.

use std::time::Duration;

use super::{IdTokenRef, IdTokenType, Outcome2, Reply2, Station2Actor, StationError};
use crate::platform::time::{self, Instant};
use crate::station2::actor::TimerKey2;
use crate::station2::types::TxId2;

const SELECTION_TIME: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub(super) struct Selection {
    // A reply to an earlier Authorize cannot reopen a dismissed selection.
    revision: u64,
    screen: Option<Screen>,
}

#[derive(Debug)]
struct Screen {
    token: IdTokenRef,
    group: String,
    transactions: Vec<(u32, TxId2)>,
    deadline: Instant,
}

fn unavailable(reason: &str) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: reason.to_owned(),
    }
}

impl Station2Actor {
    pub(in crate::station2) fn cancel_master_pass(&mut self) {
        let selection = &mut self.auth.master_pass;
        selection.revision = selection.revision.wrapping_add(1);
        selection.screen = None;
        self.state.master_pass_evses.clear();
        self.timers.cancel(&TimerKey2::MasterPass);
    }

    pub(in crate::station2) fn present_master_pass(
        &mut self,
        id: String,
        kind: IdTokenType,
        reply: Reply2,
    ) {
        self.cancel_master_pass();
        let Some(group) = self.master_pass_group_id() else {
            let _ = reply.send(Err(unavailable("set AuthCtrlr.MasterPassGroupId first")));
            return;
        };
        let transactions = self.master_pass_transactions();
        if transactions.is_empty() {
            let _ = reply.send(Err(unavailable("no running transaction to stop")));
            return;
        }
        let revision = self.auth.master_pass.revision;
        let token = IdTokenRef::new(id, kind);
        self.authorize(token.clone(), move |actor, decision| {
            let result = if revision != actor.auth.master_pass.revision
                || actor.master_pass_group_id().as_ref() != Some(&group)
                || actor.master_pass_transactions() != transactions
            {
                Err(unavailable(
                    "the selection changed. Present the master pass again",
                ))
            } else if !actor.is_master_pass(&token, &decision) {
                Err(unavailable("the token was not accepted as a master pass"))
            } else {
                actor.state.master_pass_evses =
                    transactions.iter().map(|(evse, _)| *evse).collect();
                actor.auth.master_pass.screen = Some(Screen {
                    token,
                    group,
                    transactions,
                    deadline: time::now() + SELECTION_TIME,
                });
                actor.timers.set(TimerKey2::MasterPass, SELECTION_TIME);
                Ok(Outcome2::Done)
            };
            let _ = reply.send(result);
        });
    }

    fn master_pass_transactions(&self) -> Vec<(u32, TxId2)> {
        self.active_tx_evses()
            .into_iter()
            .filter_map(|evse| self.active_tx(evse).map(|tx| (evse, tx.id.clone())))
            .collect()
    }

    /// An EVSE number alone must never authorize a stop of the next driver's transaction.
    pub(in crate::station2) fn refresh_master_pass(&mut self) {
        if let Some(screen) = &self.auth.master_pass.screen
            && (time::now() >= screen.deadline
                || self.master_pass_group_id().as_ref() != Some(&screen.group)
                || self.master_pass_transactions() != screen.transactions)
        {
            self.cancel_master_pass();
        }
    }

    pub(in crate::station2) fn select_master_pass(
        &mut self,
        evse: Option<u32>,
    ) -> Result<(), StationError> {
        let Some(evse) = evse else {
            self.cancel_master_pass();
            return Ok(());
        };
        self.refresh_master_pass();
        if evse != 0
            && !self.state.master_pass_evses.is_empty()
            && !self.state.master_pass_evses.contains(&evse)
        {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} is not on the master pass screen"
            )));
        }
        let screen =
            self.auth.master_pass.screen.take().ok_or_else(|| {
                unavailable("present a master pass before selecting a transaction")
            })?;
        self.cancel_master_pass();
        for (target, _) in screen.transactions {
            if evse == 0 || target == evse {
                self.end_by_master_pass(target, screen.token.clone())?;
            }
        }
        Ok(())
    }
}
