//! Simulated OCPP 2.1 power interruptions (E17). The control handle stays alive.

use super::{Envelope2, Outcome2, Reply2, Station2Actor};
use crate::error::StationError;
use crate::station2::Command2;

impl Station2Actor {
    /// Honor cancellation before changing the power state, as for other local commands.
    pub(super) fn start_power_command(&mut self, envelope: &Envelope2) -> bool {
        if envelope.ticket.as_ref().is_some_and(|t| !t.start()) {
            self.log_withdrawn([&envelope.command]);
            return false;
        }
        self.record_command(&envelope.command);
        true
    }

    /// Between power off and power on only the command receiver runs. Shutdown or loss
    /// of the last handle leaves the interruption timestamp in the saved state.
    pub(super) async fn wait_for_power_on(&mut self, reply: Reply2) -> Option<Reply2> {
        self.state.powered_off = true;
        self.state.registration = None;
        self.reset_station_authorizations();
        if self.link.conn.is_some() {
            self.load.disconnected();
        }
        // An upgrade can finish before the actor takes its connection. Drop that
        // socket now and refuse any later completion from this boot.
        self.internal_rx.close();
        while self.internal_rx.recv().await.is_some() {}
        self.shutdown().await;
        self.reject_commands_from_previous_boot();
        let _ = reply.send(Ok(Outcome2::Done));
        while let Some(envelope) = self.commands.recv().await {
            if !self.start_power_command(&envelope) {
                continue;
            }
            match envelope.command {
                Command2::PowerOn => return Some(envelope.reply),
                Command2::Shutdown => {
                    let _ = envelope.reply.send(Ok(Outcome2::Done));
                    break;
                }
                _ => {
                    let _ = envelope.reply.send(Err(StationError::InvalidState {
                        connector: None,
                        reason: "the station is powered off".to_owned(),
                    }));
                }
            }
        }
        None
    }

    /// Rebuild with fresh timers, CALLs and internal channels. A completion from before
    /// the interruption cannot reach the new connection.
    pub(super) fn power_on(
        self,
        reply: Reply2,
        interrupted: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        let (mut station, _) = Self::from_state(
            self.config,
            self.clock,
            self.commands,
            self.events,
            self.recording,
            self.persistence,
            &self.evses,
        );
        station.load = self.load;
        station.snapshot_tx = self.snapshot_tx;
        station.link.generation = self.link.generation;
        station.queue_power_interruption(interrupted);
        station.publish();
        station.cmd_connect(reply);
        station
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::{broadcast, mpsc, oneshot};

    use super::super::Internal2;
    use super::*;
    use crate::ocpp::Protocol;
    use crate::ws::Connection;
    use crate::{StationConfig, SystemClock};

    #[tokio::test]
    async fn power_off_drops_a_connection_waiting_for_the_actor() {
        let (sender, commands) = mpsc::channel(1);
        let (events, _) = broadcast::channel(16);
        let mut config = StationConfig::new("ws://localhost/ocpp").without_persistence();
        config.protocol = Protocol::V21;
        config
            .protocol
            .token()
            .clone_into(&mut config.ws_subprotocol);
        let (actor, _) = Station2Actor::new(config, Arc::new(SystemClock), commands, events, None);
        let load = actor.load.clone();
        let (connection, _replies) = Connection::test_reply_channel();
        let (socket, incoming) = mpsc::channel(1);
        // The upgrade and the power command are both ready. The command wins.
        actor
            .internal_tx
            .send(Internal2::Connected {
                generation: actor.link.generation,
                result: Ok((connection, incoming)),
            })
            .unwrap();
        let (reply, result) = oneshot::channel();
        sender
            .try_send(Envelope2 {
                command: Command2::PowerOff,
                reply,
                ticket: None,
            })
            .unwrap();
        let check = async {
            result.await.unwrap().unwrap();
            assert!(socket.is_closed());
            let stats = load.snapshot();
            assert_eq!(stats.connected_ms, None);
            assert_eq!((stats.disconnects, stats.reconnects), (0, 0));
            drop(sender);
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(Box::pin(actor.run()), check);
        })
        .await
        .expect("station shuts down while powered off");
    }
}
