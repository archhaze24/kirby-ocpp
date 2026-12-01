//! Sends the CSMS CALLs of a recording to the live stations.
//!
//! Every CALL goes out through [`CsmsHandle::call_session_timeout`] with the token of the
//! live connection, so a replacement connection can never receive it. The recorded
//! transaction id in a mapped CALL is replaced with the id from the corresponding live
//! start. The engine's [`Observer`] is attached before the first connection.
//! The observer is drained during every wait, so the feed cannot overflow while the runner
//! sleeps or waits for an answer.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::FutureExt as _;
use kirby_csms_core::{
    ConnectedSession, CsmsHandle, Frame, Observation, ObservedIdToken, Observer, Protocol,
};
use serde_json::Value;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::plan::{MAX_LIVE_STARTS, Plan, RecordedStart, Step, TransactionId};
use crate::headless::sanitize;

struct LiveStart {
    connector: Option<u32>,
    id_tag: Option<String>,
    transaction_id: Option<TransactionId>,
    seq_no: Option<u32>,
}

struct Live {
    token: ConnectedSession,
    booted: bool,
    starts: Vec<LiveStart>,
    /// Live transaction id to the position of its start; removed when it ends.
    active: HashMap<TransactionId, usize>,
    /// A CALL was sent on this connection: losing it fails the run.
    used: bool,
}

impl Live {
    fn record_start(&mut self, station: &str, start: LiveStart) -> Result<(), String> {
        let position = self.starts.len();
        if position >= MAX_LIVE_STARTS {
            return Err(format!(
                "station {} started more than {MAX_LIVE_STARTS} transactions",
                sanitize(station)
            ));
        }
        if let Some(id) = &start.transaction_id
            && self.active.insert(id.clone(), position).is_some()
        {
            let id = match id {
                TransactionId::Number(id) => id.to_string(),
                TransactionId::Text(id) => sanitize(id),
            };
            return Err(format!(
                "station {} was given the transaction id {id} while it is still active",
                sanitize(station)
            ));
        }
        self.starts.push(start);
        Ok(())
    }

    fn record_v2_start(
        &mut self,
        station: &str,
        recorded: &[RecordedStart],
        evse: Option<u32>,
        id_token: &ObservedIdToken,
        transaction_id: String,
        seq_no: Option<u32>,
    ) -> Result<(), String> {
        let id = TransactionId::Text(transaction_id);
        if let Some(first) = self
            .active
            .get(&id)
            .and_then(|index| self.starts.get(*index))
        {
            if seq_no.is_some() && first.seq_no == seq_no {
                return Ok(());
            }
            return Err(format!(
                "station {} sent TransactionEvent Started again for an active transaction with another seqNo",
                sanitize(station)
            ));
        }
        let position = self.starts.len();
        if matches!(id_token, ObservedIdToken::Invalid)
            || !matches!(recorded.get(position), Some(RecordedStart::V2 { evse: expected_evse, id_token: expected_token, .. })
                if *expected_evse == evse && expected_token == id_token)
        {
            return Err(format!(
                "TransactionEvent Started number {} of station {} differs from the recording (EVSE or idToken)",
                position + 1,
                sanitize(station)
            ));
        }
        self.record_start(
            station,
            LiveStart {
                connector: None,
                id_tag: None,
                transaction_id: Some(id),
                seq_no,
            },
        )
    }
}

struct Tracker<'a> {
    plan: &'a Plan,
    observer: &'a mut Observer,
    live: HashMap<String, Live>,
    /// CALLs answered so far.
    completed: usize,
}

impl Tracker<'_> {
    /// Whether the plan has no CALL left for `station`; its connection may end then.
    fn finished(&self, station: &str) -> bool {
        self.plan
            .steps
            .iter()
            .skip(self.completed)
            .all(|step| step.station != station)
    }

    /// Takes the next observation and applies it.
    async fn pump(&mut self) -> Result<(), String> {
        let observation = self
            .observer
            .recv()
            .await
            .map_err(|error| format!("cannot follow the stations: {error}"))?;
        self.absorb(observation)
    }

    fn connect(&mut self, token: ConnectedSession) -> Result<(), String> {
        let station = token.station();
        let Some(planned) = self.plan.stations.get(station) else {
            return Ok(());
        };
        let protocol = token.protocol().unwrap_or(Protocol::V16.token());
        if protocol != planned.protocol.token() {
            return Err(format!(
                "station {} negotiated {}; the recording has {} for it",
                sanitize(station),
                sanitize(protocol),
                planned.protocol
            ));
        }
        if self.live.get(station).is_some_and(|live| live.used) && !self.finished(station) {
            return Err(format!(
                "station {} was replaced during the replay",
                sanitize(station)
            ));
        }
        self.live.insert(
            station.to_owned(),
            Live {
                token,
                booted: false,
                starts: Vec::new(),
                active: HashMap::new(),
                used: false,
            },
        );
        Ok(())
    }

    fn absorb(&mut self, observation: Observation) -> Result<(), String> {
        match observation {
            Observation::Connected(token) => self.connect(token)?,
            Observation::Ended { station, session } => {
                let Some(live) = self.live.get(&station) else {
                    return Ok(());
                };
                if live.token.id() != session {
                    return Ok(());
                }
                if live.used && !self.finished(&station) {
                    return Err(format!(
                        "the connection of station {} ended during the replay",
                        sanitize(&station)
                    ));
                }
                self.live.remove(&station);
            }
            Observation::Boot {
                station,
                session,
                accepted,
            } => {
                if let Some(live) = self.current(&station, session)
                    && accepted
                {
                    live.booted = true;
                }
            }
            Observation::Start {
                station,
                session,
                connector,
                id_tag,
                transaction_id,
            } => {
                if let Some(live) = self.current(&station, session) {
                    live.record_start(
                        &station,
                        LiveStart {
                            connector,
                            id_tag,
                            transaction_id: transaction_id.map(TransactionId::Number),
                            seq_no: None,
                        },
                    )?;
                }
            }
            Observation::Stop {
                station,
                session,
                transaction_id,
            } => {
                if let (Some(live), Some(id)) = (self.current(&station, session), transaction_id) {
                    live.active.remove(&TransactionId::Number(id));
                }
            }
            Observation::TransactionStarted {
                station,
                session,
                evse,
                id_token,
                transaction_id,
                seq_no,
            } => {
                let plan = self.plan;
                if let Some(live) = self.current(&station, session) {
                    live.record_v2_start(
                        &station,
                        &plan.stations[&station].starts,
                        evse,
                        &id_token,
                        transaction_id,
                        seq_no,
                    )?;
                }
            }
            Observation::TransactionEnded {
                station,
                session,
                transaction_id,
            } => {
                if let Some(live) = self.current(&station, session) {
                    live.active.remove(&TransactionId::Text(transaction_id));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn current(&mut self, station: &str, session: kirby_csms_core::SessionId) -> Option<&mut Live> {
        self.live
            .get_mut(station)
            .filter(|live| live.token.id() == session)
    }

    /// Sleeps until `at` while applying observations.
    async fn sleep_until(&mut self, at: Instant) -> Result<(), String> {
        loop {
            tokio::select! {
                () = sleep_until(at) => return Ok(()),
                result = self.pump() => result?,
            }
        }
    }

    /// Applies a full buffer of pending facts without waiting for any to arrive.
    fn drain_observations(&mut self) -> Result<(), String> {
        for _ in 0..super::OBSERVER_CAPACITY {
            let Some(result) = tokio::task::unconstrained(self.pump()).now_or_never() else {
                break;
            };
            result?;
        }
        Ok(())
    }

    async fn prepare_payload(
        &mut self,
        step: &Step,
        call_timeout: Duration,
    ) -> Result<Value, String> {
        let limit = Instant::now() + call_timeout;
        let v2_mapping = step
            .transaction
            .filter(|_| self.plan.stations[&step.station].protocol != Protocol::V16);
        let ready = loop {
            if v2_mapping.is_some() {
                self.drain_observations()?;
            }
            if self.live.get(&step.station).is_some_and(|live| {
                (!step.needs_boot || live.booted)
                    && step
                        .transaction
                        .is_none_or(|mapping| live.starts.len() > mapping.start)
            }) {
                break true;
            }
            if v2_mapping.is_some() && Instant::now() >= limit {
                break false;
            }
            let Ok(result) = timeout_at(limit, self.pump()).await else {
                break false;
            };
            result?;
        };
        if !ready {
            let station = sanitize(&step.station);
            if let Some(mapping) = v2_mapping
                && self
                    .live
                    .get(&step.station)
                    .is_none_or(|live| live.starts.len() <= mapping.start)
            {
                let number = mapping.start + 1;
                return Err(format!(
                    "station {station} has not made TransactionEvent Started number {number}"
                ));
            }
            return Err(format!(
                "timed out waiting for station {station} before {}",
                sanitize(&step.action)
            ));
        }
        let mut payload = step.payload.clone();
        if let Some(mapping) = step.transaction {
            let id = self.live_transaction(step, mapping.start)?;
            *payload
                .pointer_mut(mapping.pointer)
                .expect("validated transaction pointer") = id;
        }
        Ok(payload)
    }

    /// Checks the live start's identity and returns the id only while that start is active.
    fn live_transaction(&self, step: &Step, index: usize) -> Result<Value, String> {
        let station = sanitize(&step.station);
        let live = self
            .live
            .get(&step.station)
            .ok_or_else(|| format!("station {station} is not connected"))?;
        let recorded = &self.plan.stations[&step.station].starts;
        if matches!(recorded[index], RecordedStart::V2 { .. }) {
            let number = index + 1;
            let Some(start) = live.starts.get(index) else {
                return Err(format!(
                    "station {station} has not made TransactionEvent Started number {number}"
                ));
            };
            if let Some(id @ TransactionId::Text(text)) = &start.transaction_id
                && live.active.get(id) == Some(&index)
            {
                return Ok(Value::from(text.as_str()));
            }
            return Err(format!(
                "the transaction of TransactionEvent Started number {number} of station {station} is no longer active"
            ));
        }
        for (position, wanted) in recorded.iter().enumerate().take(index + 1) {
            let RecordedStart::V16 { connector, id_tag } = wanted else {
                unreachable!("station starts have the same protocol");
            };
            let start = live.starts.get(position).ok_or_else(|| {
                format!(
                    "station {station} has not made StartTransaction number {}",
                    position + 1
                )
            })?;
            if start.connector != Some(*connector)
                || start.id_tag.as_deref() != Some(id_tag.as_str())
            {
                return Err(format!(
                    "StartTransaction number {} of station {station} differs from the recording (connector or idTag)",
                    position + 1
                ));
            }
        }
        let Some(id @ TransactionId::Number(number)) = &live.starts[index].transaction_id else {
            return Err(format!(
                "StartTransaction number {} of station {station} was not answered with a transaction id",
                index + 1
            ));
        };
        if live.active.get(id) != Some(&index) {
            return Err(format!(
                "the transaction of StartTransaction number {} of station {station} is no longer active",
                index + 1
            ));
        }
        Ok(Value::from(*number))
    }
}

/// Runs the plan; `sent` counts the CALLs that were answered as recorded.
pub(super) async fn run(
    plan: &Plan,
    handle: &CsmsHandle,
    observer: &mut Observer,
    call_timeout: Duration,
    sent: &mut usize,
) -> Result<(), String> {
    let mut tracker = Tracker {
        plan,
        observer,
        live: HashMap::new(),
        completed: 0,
    };
    // Every station that gets a CALL must be connected before the clock starts.
    while !plan
        .stations
        .keys()
        .all(|station| tracker.live.contains_key(station))
    {
        tracker.pump().await?;
    }
    let first_ms = plan.steps.first().map_or(0, |step| step.elapsed_ms);
    let started = Instant::now();
    for (number, step) in plan.steps.iter().enumerate() {
        let due = started + Duration::from_millis(step.elapsed_ms - first_ms);
        tracker.sleep_until(due).await?;
        let payload = tracker.prepare_payload(step, call_timeout).await?;
        let name = sanitize(&step.action);
        let station = sanitize(&step.station);
        let Some(live) = tracker.live.get_mut(&step.station) else {
            return Err(format!("station {station} is not connected"));
        };
        live.used = true;
        let token = live.token.clone();
        let mut call = std::pin::pin!(handle.call_session_timeout(
            &token,
            &step.action,
            payload,
            call_timeout
        ));
        let answer = loop {
            // The answer first: a station may end its connection right after answering the
            // last CALL, and that end must not be taken before the answer is counted.
            tokio::select! {
                biased;
                answer = &mut call => break answer,
                result = tracker.pump() => result?,
            }
        };
        match answer {
            Ok(Frame::CallResult { .. }) if !step.expect_error => {}
            Ok(Frame::CallError { .. }) if step.expect_error => {}
            Ok(Frame::CallResult { .. }) => {
                return Err(format!(
                    "CALL {} ({name} to {station}): the recording has a CALLERROR, the station answered with a result",
                    number + 1
                ));
            }
            Ok(Frame::CallError { code, .. }) => {
                return Err(format!(
                    "CALL {} ({name} to {station}): the recording has a result, the station answered with the CALLERROR {}",
                    number + 1,
                    sanitize(&format!("{code:?}"))
                ));
            }
            Ok(_) => {
                return Err(format!(
                    "CALL {} ({name} to {station}): unexpected answer",
                    number + 1
                ));
            }
            Err(error) => {
                return Err(format!(
                    "CALL {} ({name} to {station}): {}",
                    number + 1,
                    sanitize(&error.to_string())
                ));
            }
        }
        *sent += 1;
        tracker.completed = number + 1;
    }
    if plan
        .stations
        .values()
        .any(|station| station.protocol != Protocol::V16)
    {
        tracker.drain_observations()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::plan::StationPlan;
    use kirby_csms_core::{CsmsConfig, CsmsServer, StartOptions, SubprotocolPolicy};
    use tokio::time::timeout;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    #[tokio::test]
    async fn replay_v2_checks_a_start_without_a_mapped_call() {
        let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
        config.subprotocol = SubprotocolPolicy::Require(Protocol::V21.token().into());
        let (handle, observer) = timeout(
            Duration::from_secs(5),
            CsmsServer::start_with(
                config,
                StartOptions {
                    observe: Some(8),
                    ..StartOptions::default()
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let mut observer = observer.unwrap();
        let mut request = format!("{}/ocpp/CP-2", handle.url())
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            Protocol::V21.token().parse().unwrap(),
        );
        let (_socket, _) = timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .unwrap()
        .unwrap();
        let plan = Plan {
            stations: [(
                "CP-2".into(),
                StationPlan {
                    protocol: Protocol::V21,
                    starts: vec![RecordedStart::V2 {
                        evse: Some(1),
                        id_token: ObservedIdToken::Present("TAG".into()),
                        seq_no: Some(0),
                    }],
                },
            )]
            .into(),
            steps: Vec::new(),
            span_ms: 0,
        };
        let mut tracker = Tracker {
            plan: &plan,
            observer: &mut observer,
            live: HashMap::new(),
            completed: 0,
        };
        let Observation::Connected(session) =
            timeout(Duration::from_secs(5), tracker.observer.recv())
                .await
                .unwrap()
                .unwrap()
        else {
            panic!("expected a connection");
        };
        let id = session.id();
        tracker.absorb(Observation::Connected(session)).unwrap();
        let result = tracker.absorb(Observation::TransactionStarted {
            station: "CP-2".into(),
            session: id,
            evse: Some(2),
            id_token: ObservedIdToken::Present("TAG".into()),
            transaction_id: "live".into(),
            seq_no: Some(0),
        });
        assert_eq!(
            result,
            Err("TransactionEvent Started number 1 of station CP-2 differs from the recording (EVSE or idToken)".into())
        );
        timeout(Duration::from_secs(5), handle.shutdown())
            .await
            .unwrap();
    }
}
