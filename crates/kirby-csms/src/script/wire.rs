//! Locate a CALL or its answer on a specific station connection.

use kirby_csms_core::{ConnectedSession, Direction, Frame, SessionId};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Runner, Want, check_answer, sanitize_call};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WirePosition {
    pub(super) seq: u64,
    pub(super) session: SessionId,
}

impl WirePosition {
    pub(super) fn require_later(self, next: Option<Self>) -> Result<Self, String> {
        let next = next.ok_or("the frame is no longer in the station history")?;
        if next.session != self.session {
            return Err("the next frame arrived on a different connection".to_owned());
        }
        if next.seq <= self.seq {
            return Err("the station sent the CALL before the required reply".to_owned());
        }
        Ok(next)
    }
}

impl Runner<'_> {
    /// The engine has matched this reply to a live, outstanding CALL. Find
    /// that frame, even when another event arrived before the script resumed.
    pub(super) fn mark_response(
        &mut self,
        station: &str,
        cursor: u64,
        frame: &Frame,
    ) -> Result<WirePosition, String> {
        let (seq, entry) = self
            .handle
            .history_since(station, Some(cursor))
            .and_then(|page| {
                page.frames.into_iter().find(|(_, entry)| {
                    entry.direction == Direction::In
                        && entry.frame.id() == frame.id()
                        && matches!(
                            entry.frame,
                            Frame::CallResult { .. } | Frame::CallError { .. }
                        )
                })
            })
            .ok_or("the reply is no longer in the station history")?;
        let session = self
            .handle
            .frame_session(station, seq)
            .ok_or("the reply is no longer in the station history")?;
        let position = WirePosition { seq, session };
        self.matched_at = Some((entry.ts, None));
        self.matched_wire = Some(position);
        Ok(position)
    }

    pub(super) async fn command_reply(
        &mut self,
        session: &ConnectedSession,
        call: &str,
        payload: Value,
        status: Option<&str>,
        end: Instant,
    ) -> Result<(WirePosition, Value), String> {
        let cursor = self.handle.frame_cursor();
        let reply = self
            .handle
            .call_session_timeout(
                session,
                call,
                payload,
                end.saturating_duration_since(Instant::now()),
            )
            .await;
        self.check_response(session.station(), call, &reply)?;
        let frame = reply.as_ref().map_err(ToString::to_string)?;
        let position = self.mark_response(session.station(), cursor, frame)?;
        if position.session != session.id() {
            return Err(format!("{call} reply arrived on a different connection"));
        }
        let response = check_answer(reply, call, status, false, &mut self.evidence)?;
        Ok((position, response))
    }

    pub(super) async fn accepted_command(
        &mut self,
        session: &ConnectedSession,
        call: &str,
        payload: Value,
        end: Instant,
    ) -> Result<WirePosition, String> {
        let (position, response) = self
            .command_reply(session, call, payload, Some("Accepted"), end)
            .await?;
        if matches!(call, "GetBaseReport" | "GetReport")
            && let Some(info) = response.get("statusInfo")
            && info.get("reasonCode").and_then(Value::as_str) != Some("NoError")
        {
            self.evidence.expected = Some(json!({"statusInfo":{"reasonCode":"NoError"}}));
            self.evidence.actual = Some(
                info.get("reasonCode")
                    .and_then(Value::as_str)
                    .map_or_else(|| "missing reasonCode".to_owned(), sanitize_call),
            );
            return Err(format!(
                "{call}: expected no statusInfo or reasonCode NoError"
            ));
        }
        Ok(position)
    }

    pub(super) async fn later_call(
        &mut self,
        station: &str,
        after: WirePosition,
        action: &str,
        pattern: &Value,
        end: Instant,
    ) -> Result<Value, String> {
        let calls = [action.to_owned()];
        let want = Want {
            station: Some(station),
            calls: &calls,
            contains: Some(pattern),
            since: self.matched_at.map(|(at, _)| at),
        };
        let ms = super::millis(end.saturating_duration_since(Instant::now()));
        let payload = self.await_call(&want, end, ms, None).await?;
        after.require_later(self.matched_wire)?;
        Ok(payload)
    }
}
