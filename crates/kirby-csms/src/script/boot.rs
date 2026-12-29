//! Match a BootNotification with its reply and check the interval between boots.

use std::sync::Arc;

use chrono::TimeDelta;
use kirby_csms_core::{Direction, Frame, FrameEntry, Protocol};
use kirby_ocpp_core::ocpp::v2::messages::RegistrationStatus;
use kirby_ocpp_core::ocpp::v2::types::WireEnum;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Runner, WirePosition, redacted, sanitize_call, station_protocol, vars};

type Record = (u64, Arc<FrameEntry>);

const LOST: &str = "BootNotification needs a complete frame history. Increase --history-cap.";
const EARLY: &str = "The station has already sent an OCPP message. Restart the check and wait for boot_ready before turning on the station.";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootCheck {
    response: RegistrationStatus,
    interval: Option<u32>,
    #[serde(default)]
    first: bool,
    retry: Option<RegistrationStatus>,
}

impl BootCheck {
    pub(super) fn validate(&self, station: Option<&str>, calls: &[String]) -> Result<(), String> {
        if station.is_none_or(str::is_empty) || calls != ["BootNotification"] {
            return Err(
                "`boot` requires `station` and only `call = \"BootNotification\"`".to_owned(),
            );
        }
        if self.first && self.retry.is_some() {
            return Err("a boot cannot be both the first boot and a retry".to_owned());
        }
        if self.retry == Some(RegistrationStatus::Accepted) {
            return Err("`boot.retry` must be \"Pending\" or \"Rejected\"".to_owned());
        }
        Ok(())
    }
}

impl Runner<'_> {
    /// The listener can accept connections before the script arms its one-time reply.
    pub(super) fn announce_boot(
        &self,
        station: Option<&str>,
        check: &BootCheck,
    ) -> Result<(), String> {
        if !check.first {
            return Ok(());
        }
        let station = station.ok_or("a boot check needs a station")?;
        if self
            .handle
            .station(station)
            .is_some_and(|s| s.received_calls > 0)
            || self
                .handle
                .history_tail(station, 1)
                .is_some_and(|frames| !frames.is_empty())
        {
            return Err(EARLY.to_owned());
        }
        let text = format!("Power on station {} now.", sanitize_call(station));
        if let Some(output) = &self.output {
            output.event(
                &json!({"type": "boot_ready", "station": station, "scenario": self.script_name, "text": text}),
                &format!("boot_ready  {text}"),
            );
        }
        Ok(())
    }

    pub(super) async fn check_boot(
        &mut self,
        station: &str,
        payload: &Value,
        check: &BootCheck,
        end: Instant,
    ) -> Result<(), String> {
        if station_protocol(self.handle, station) != Some(self.protocol) {
            return Err("station and script use different OCPP versions".to_owned());
        }
        let request = self.matched_wire.ok_or(LOST)?;
        loop {
            let page = self.handle.history_since(station, None).ok_or(LOST)?;
            let (before, rest) = page
                .frames
                .split_at(page.frames.partition_point(|(seq, _)| *seq < request.seq));
            let ((seq, call), rest) = rest.split_first().ok_or(LOST)?;
            if *seq != request.seq
                || ((check.first || check.retry.is_some()) && page.dropped_through > 0)
            {
                return Err(LOST.to_owned());
            }
            if check.first && !before.is_empty() {
                return Err(EARLY.to_owned());
            }
            if let Some((seq, answer)) = rest.first() {
                let session = self.handle.frame_session(station, *seq).ok_or(LOST)?;
                if session != request.session {
                    return Err("the boot reply needs the same connection".to_owned());
                }
                self.check_boot_reply(station, call, answer, check.response, check.interval)?;
                if let Some(status) = check.retry {
                    self.check_retry(station, before, request, call, payload, status)?;
                }
                self.matched_at = Some((answer.ts, None));
                // A rejected station may close the socket before its next boot.
                self.matched_wire = (check.response != RegistrationStatus::Rejected)
                    .then_some(WirePosition { seq: *seq, session });
                return Ok(());
            }
            if Instant::now() >= end || self.next_event(end).await.is_err() {
                return Err("no reply to BootNotification before the timeout".to_owned());
            }
        }
    }

    fn check_boot_reply(
        &mut self,
        station: &str,
        request: &FrameEntry,
        reply: &FrameEntry,
        expected: RegistrationStatus,
        interval: Option<u32>,
    ) -> Result<u32, String> {
        let Frame::CallResult { id, payload } = &reply.frame else {
            return Err("expected a CALLRESULT for BootNotification".to_owned());
        };
        if reply.direction != Direction::Out || id != request.frame.id() {
            return Err("the reply does not match the BootNotification".to_owned());
        }
        self.check_response(station, "BootNotification", &Ok(reply.frame.clone()))?;
        let seconds = payload
            .get("interval")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        if payload.get("status").and_then(Value::as_str) == Some(expected.as_str())
            && let Some(seconds) = seconds
            && interval.is_none_or(|n| n == seconds)
        {
            return Ok(seconds);
        }
        let mut wanted = json!({"status": expected});
        if let Some(seconds) = interval {
            wanted["interval"] = json!(seconds);
        }
        let reason = format!("expected BootNotification reply {wanted}");
        self.evidence.expected = Some(wanted);
        self.evidence.actual = Some(vars::clip_json(&redacted(payload)));
        Err(reason)
    }

    fn check_retry(
        &mut self,
        station: &str,
        before: &[Record],
        request: WirePosition,
        call: &FrameEntry,
        payload: &Value,
        status: RegistrationStatus,
    ) -> Result<(), String> {
        let last = before.iter().rposition(|(_, entry)| {
            entry.direction == Direction::In
                && matches!(&entry.frame, Frame::Call { action, .. } if action == "BootNotification")
        }).ok_or("the earlier BootNotification is missing from the frame history")?;
        let [(first_seq, first), (reply_seq, reply), between @ ..] =
            before.get(last..).ok_or(LOST)?
        else {
            return Err(LOST.to_owned());
        };
        let session = self.handle.frame_session(station, *first_seq).ok_or(LOST)?;
        if self.handle.frame_session(station, *reply_seq) != Some(session) {
            return Err("the previous boot and its reply need the same connection".to_owned());
        }
        let seconds = self.check_boot_reply(station, first, reply, status, None)?;
        if seconds == 0 {
            return Err("checking a retry needs a positive boot interval".to_owned());
        }
        let elapsed = call.ts - reply.ts;
        let expected = status.as_str();
        let triggered = if status == RegistrationStatus::Pending {
            if session != request.session {
                return Err("the station changed connections while pending".to_owned());
            }
            pending_traffic(between)?
        } else {
            if let Some((_, entry)) = between.iter().find(|(_, e)| e.direction == Direction::In) {
                let action = sanitize_call(entry.frame.action().unwrap_or("reply"));
                let at = (entry.ts - reply.ts).num_milliseconds();
                self.evidence.expected = Some(json!("no OCPP messages until the boot retry"));
                self.evidence.actual = Some(format!("{action} after {at} ms"));
                return Err(format!("{action} arrived {at} ms after the rejected boot"));
            }
            false
        };
        if triggered
            && self.protocol != Protocol::V16
            && payload.get("reason").and_then(Value::as_str) != Some("Triggered")
        {
            self.evidence.expected = Some(json!({"reason":"Triggered"}));
            self.evidence.actual = Some(vars::clip_json(&redacted(payload)));
            return Err("the requested BootNotification needs reason Triggered".to_owned());
        }
        if !retry_on_time(elapsed, seconds, triggered) {
            let relation = if triggered { "before" } else { "at or after" };
            let actual = elapsed.num_milliseconds();
            self.evidence.expected = Some(json!(format!("{relation} {seconds} s")));
            self.evidence.actual = Some(format!("{actual} ms"));
            return Err(format!(
                "BootNotification arrived {actual} ms after {expected}, expected {relation} {seconds} s"
            ));
        }
        Ok(())
    }
}

fn retry_on_time(elapsed: TimeDelta, seconds: u32, triggered: bool) -> bool {
    let interval = TimeDelta::seconds(i64::from(seconds));
    if triggered {
        elapsed >= TimeDelta::zero() && elapsed < interval
    } else {
        elapsed >= interval
    }
}

/// During registration the station can answer commands and send an inventory
/// the CSMS requested. An accepted boot trigger permits an early retry.
fn pending_traffic(between: &[Record]) -> Result<bool, String> {
    let mut command = None;
    let mut report = None;
    let mut triggered = false;
    for (_, entry) in between {
        match (entry.direction, &entry.frame) {
            (
                Direction::Out,
                Frame::Call {
                    id,
                    action,
                    payload,
                },
            ) => {
                if report.is_some() && matches!(action.as_str(), "GetBaseReport" | "GetReport") {
                    return Err("the previous inventory is incomplete".to_owned());
                }
                command = Some((id, action, payload));
            }
            (Direction::Out, _) => {}
            (Direction::In, Frame::CallResult { id, payload }) => {
                let (_, action, request) = command
                    .take()
                    .filter(|(sent, ..)| *sent == id)
                    .ok_or("unexpected CALLRESULT while pending")?;
                if payload.get("status").is_some_and(|s| s == "Accepted") {
                    match action.as_str() {
                        "GetBaseReport" | "GetReport" => {
                            let id = request
                                .get("requestId")
                                .and_then(Value::as_i64)
                                .ok_or("missing report requestId")?;
                            report = Some((id, 0_u64));
                        }
                        "TriggerMessage"
                            if request
                                .get("requestedMessage")
                                .is_some_and(|m| m == "BootNotification") =>
                        {
                            triggered = true;
                        }
                        _ => {}
                    }
                }
            }
            (
                Direction::In,
                Frame::Call {
                    action, payload, ..
                },
            ) if action == "NotifyReport" => {
                let (id, seq) = report.ok_or("unexpected NotifyReport while pending")?;
                if payload.get("requestId").and_then(Value::as_i64) != Some(id)
                    || payload.get("seqNo").and_then(Value::as_u64) != Some(seq)
                {
                    return Err(format!(
                        "expected NotifyReport requestId {id} and seqNo {seq}"
                    ));
                }
                report = (payload.get("tbc").and_then(Value::as_bool) == Some(true))
                    .then_some((id, seq + 1));
            }
            (Direction::In, frame) => {
                let action = sanitize_call(frame.action().unwrap_or("reply"));
                return Err(format!("unexpected {action} while pending"));
            }
        }
    }
    if report.is_some() {
        return Err("the station retried before completing its report".to_owned());
    }
    Ok(triggered)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use chrono::Utc;
    use kirby_csms_core::{CsmsConfig, CsmsServer, SubprotocolPolicy};
    use kirby_ocpp_core::{Snapshot2, Station2, StationConfig, SystemClock};

    use super::super::{Script, StepStatus, run};
    use super::*;

    const SCRIPT: &str = r#"
name = "boot"
ocpp_version = "2.0.1"
[[steps]]
action = "wait_call"
station = "CP-1"
call = "BootNotification"
boot = { response = "Rejected", first = true }
"#;

    #[test]
    fn boot_options_require_one_station_and_a_consistent_expectation() {
        Script::from_toml(SCRIPT).unwrap();
        for invalid in [
            SCRIPT.replace("station = \"CP-1\"", ""),
            SCRIPT.replace("BootNotification", "Heartbeat"),
            SCRIPT.replace("Rejected", "Unknown"),
            SCRIPT.replace("first = true", "retry = 'Accepted'"),
            SCRIPT.replace("first = true", "first = true, retry = 'Pending'"),
            SCRIPT.replace("first = true", "interval = -1"),
            SCRIPT.replace("first", "frist"),
        ] {
            assert!(Script::from_toml(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn only_a_triggered_boot_precedes_the_retry_boundary() {
        let boundary = TimeDelta::seconds(2);
        let before = boundary - TimeDelta::milliseconds(1);
        assert!(retry_on_time(before, 2, true));
        assert!(!retry_on_time(boundary, 2, true));
        assert!(!retry_on_time(before, 2, false));
        assert!(retry_on_time(boundary, 2, false));
    }

    fn record(direction: Direction, frame: Frame) -> Record {
        (
            0,
            Arc::new(FrameEntry {
                ts: Utc::now(),
                direction,
                frame,
            }),
        )
    }

    #[test]
    fn pending_needs_the_requested_inventory_in_sequence() {
        let part = |seq, tbc| {
            record(
                Direction::In,
                Frame::call(
                    "n",
                    "NotifyReport",
                    json!({
                        "requestId":7, "seqNo":seq, "tbc":tbc,
                    }),
                ),
            )
        };
        let mut frames = vec![
            record(
                Direction::Out,
                Frame::call("c", "GetBaseReport", json!({"requestId":7})),
            ),
            record(
                Direction::In,
                Frame::call_result("c", json!({"status":"Accepted"})),
            ),
            part(0, true),
        ];
        assert!(pending_traffic(&frames).is_err());
        frames.push(part(2, false));
        assert!(pending_traffic(&frames).unwrap_err().contains("seqNo 1"));
        frames.pop();
        frames.push(part(1, false));
        assert!(!pending_traffic(&frames).unwrap());
        frames.push(record(
            Direction::In,
            Frame::call("early", "Heartbeat", json!({})),
        ));
        assert!(pending_traffic(&frames).unwrap_err().contains("Heartbeat"));
    }

    #[test]
    fn an_unsupported_trigger_keeps_the_retry_interval() {
        for (status, triggered) in [("Accepted", true), ("NotImplemented", false)] {
            let frames = [
                record(
                    Direction::Out,
                    Frame::call(
                        "t",
                        "TriggerMessage",
                        json!({"requestedMessage":"BootNotification"}),
                    ),
                ),
                record(
                    Direction::In,
                    Frame::call_result("t", json!({"status":status})),
                ),
            ];
            assert_eq!(pending_traffic(&frames).unwrap(), triggered);
        }
    }

    #[tokio::test]
    async fn an_accepted_boot_cannot_count_as_a_rejection_or_a_new_start() {
        let bound = Duration::from_secs(30);
        tokio::time::timeout(bound, async {
            let mut listener = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
            listener.subprotocol = SubprotocolPolicy::Require(Protocol::V201.token().to_owned());
            let csms = CsmsServer::start(listener).await.unwrap();
            let events = csms.subscribe();
            let mut config = StationConfig::new(csms.url())
                .with_charge_point_id("CP-1")
                .without_persistence();
            config.protocol = Protocol::V201;
            config
                .protocol
                .token()
                .clone_into(&mut config.ws_subprotocol);
            let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
            station.connect().await.unwrap();
            station
                .watch_snapshot()
                .wait_for(Snapshot2::booted)
                .await
                .unwrap();

            let check =
                Script::from_toml(&SCRIPT.replace("first = true", "first = false")).unwrap();
            let failed = run(&check, &csms, events, Instant::now() + bound).await;
            assert!(!failed.passed);
            let step = &failed.steps[0];
            assert_eq!(step.detail.expected, Some(json!({"status":"Rejected"})));
            assert!(step.detail.actual.as_deref().unwrap().contains("Accepted"));

            let check = Script::from_toml(SCRIPT).unwrap();
            let early = run(&check, &csms, csms.subscribe(), Instant::now() + bound).await;
            assert_eq!(early.steps[0].status, StepStatus::Failed(EARLY.to_owned()));
            station.shutdown().await.unwrap();
            task.await.unwrap();
            csms.shutdown().await;
        })
        .await
        .unwrap();
    }
}
