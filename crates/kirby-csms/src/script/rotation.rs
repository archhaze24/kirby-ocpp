//! Accept a disposable station's new key only for its configured ID.

use kirby_csms_core::{CsmsHandle, Direction, Frame, PasswordChange, SessionId};
use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};
use tokio::time::Instant;

use super::{Authentication, Runner};

impl Runner<'_> {
    pub(super) async fn rotate_basic_password(
        &mut self,
        station: &str,
        end: Instant,
    ) -> Result<(), String> {
        self.check_authentication(station, Authentication::Basic)?;
        if !matches!(self.protocol, Protocol::V201 | Protocol::V21) {
            return Err("rotate_basic_password requires OCPP 2.0.1 or 2.1".to_owned());
        }
        let session = self
            .handle
            .connected_session(station)
            .filter(|s| s.protocol_kind() == Some(self.protocol))
            .ok_or("the station needs a connection using the script's OCPP version")?;
        let cursor = self.handle.frame_cursor();
        // Keep the new password out of scripts, variables and failure reports.
        let status = {
            let pair = std::env::var("KIRBY_CSMS_NEXT_AUTH_KEY")
                .map_err(|_| "set KIRBY_CSMS_NEXT_AUTH_KEY to ID=KEY for this test")?;
            let (_, key) = pair
                .split_once('=')
                .filter(|(id, _)| *id == station)
                .ok_or("KIRBY_CSMS_NEXT_AUTH_KEY needs ID=KEY for the selected station")?;
            let budget = end.saturating_duration_since(Instant::now());
            self.handle
                .rotate_basic_password(&session, key, budget)
                .await?
        };
        let mut reconnected = false;
        loop {
            if let Some(new) = self
                .handle
                .connected_session(station)
                .filter(|s| s.id() != session.id() && s.protocol_kind() == Some(self.protocol))
            {
                reconnected = true;
                if status == PasswordChange::Accepted
                    || boot_and_status(self.handle, self.protocol, station, new.id(), cursor)?
                {
                    return Ok(());
                }
            }
            if self.next_event(end).await.is_err() {
                let reason = if reconnected {
                    "RebootRequired needs an accepted boot and an acknowledged status for connector 1/1"
                } else {
                    "the station did not reconnect with the new password"
                };
                return Err(reason.to_owned());
            }
        }
    }
}

/// RebootRequired needs the latest accepted boot and an acknowledged status on
/// the same connection. Use wire order even if the system clock changes.
pub(super) fn boot_and_status(
    handle: &CsmsHandle,
    protocol: Protocol,
    station: &str,
    session: SessionId,
    cursor: u64,
) -> Result<bool, String> {
    if handle
        .accepted_boot(station, protocol)
        .is_none_or(|(id, _)| id != session)
    {
        return Ok(false);
    }
    let page = handle
        .history_since(station, Some(cursor))
        .ok_or("station history unavailable")?;
    let Some((boot_seq, boot)) = page.frames.iter().rev().find(|(seq, entry)| {
        entry.direction == Direction::In
            && matches!(&entry.frame, Frame::Call { action, .. } if action == "BootNotification")
            && handle.frame_session(station, *seq) == Some(session)
    }) else {
        return Ok(false);
    };
    let schemas =
        SchemaRegistry::for_protocol(protocol).map_err(|_| "no schema for this protocol")?;
    let mut booted = false;
    let mut request = None;
    for (seq, event) in page.frames.iter().filter(|(seq, _)| seq > boot_seq) {
        if handle.frame_session(station, *seq) != Some(session) {
            continue;
        }
        match (&event.direction, &event.frame) {
            (Direction::Out, Frame::CallResult { payload, .. })
                if !booted && event.frame.id() == boot.frame.id() =>
            {
                booted = payload["status"] == "Accepted"
                    && schemas
                        .validate_response("BootNotification", payload)
                        .is_ok();
            }
            (
                Direction::In,
                Frame::Call {
                    action, payload, ..
                },
            ) if booted
                && action == "StatusNotification"
                && payload["evseId"] == 1
                && payload["connectorId"] == 1 =>
            {
                schemas
                    .validate_request(action, payload)
                    .map_err(|_| "invalid StatusNotification after reconnect")?;
                request = Some(event.frame.id());
            }
            (Direction::Out, Frame::CallResult { payload, .. })
                if request == Some(event.frame.id()) =>
            {
                return schemas
                    .validate_response("StatusNotification", payload)
                    .map(|()| true)
                    .map_err(|_| "invalid status acknowledgment after reconnect".to_owned());
            }
            (Direction::Out, Frame::CallError { .. }) if request == Some(event.frame.id()) => {
                return Err("the CSMS rejected the status after reconnect".to_owned());
            }
            _ => {}
        }
    }
    Ok(false)
}
