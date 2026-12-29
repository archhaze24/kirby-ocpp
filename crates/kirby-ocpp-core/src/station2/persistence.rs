//! Wiring of [`StationStore`] into the OCPP 2.0.1 actor.
//!
//! * **When:** state changes call [`Station2Actor::mark_dirty`]; the first one arms a 200 ms
//!   timer and the write happens when it fires, so a burst of changes is one write. Changes
//!   that must survive a crash (availability, a device-model change, transaction start and
//!   end, every queue mutation that changes what must survive) call
//!   [`Station2Actor::flush_now`] instead.
//! * **How:** the snapshot is built in the actor (no locks), the write runs on
//!   `spawn_blocking` and its result returns as `Internal2::Saved`. At most one write is in
//!   flight; changes that arrive meanwhile cause one more write afterwards, so overlapping
//!   writes cannot leave stale data behind.
//! * **Shutdown:** [`Station2Actor::finish_persistence`] awaits the in-flight write, then
//!   writes once more for 2.1 or if anything is dirty.
//! * **Startup:** [`Persistence2::open`] reads the file synchronously and
//!   [`Station2Actor::restore_persisted`] applies it, so the first snapshot is the restored
//!   one. A corrupt or foreign file is moved to `.bak` and the station starts fresh; a file of
//!   a newer version disables persistence for the run and is never overwritten. The secrets
//!   file follows the same rule: one that cannot be read, or is newer, is never replaced.
//!
//! Restored: availability, device-model values, the authorization cache (expired entries are
//! dropped), reservations, charging profiles (except `TxProfile`s), active transactions, the
//! event queue (every entry flagged `offline`: the process was down), the stopped ids, the
//! energy register of every EVSE, the installed certificates, the security event outbox, and
//! the OCPP 2.1 default tariffs and DER controls, and the network profiles the CSMS set. The
//! certificate keys (and the `BasicAuthPassword`s) are in the secrets file only.

use std::collections::BTreeSet;
use std::path::Path;

use chrono::{DateTime, Utc};

use super::actor::{Internal2, Station2Actor, TimerKey2};
use super::authorization::AuthCachePersist;
use super::device_model::DeviceModelPersist;
use super::reset::{ResetPhase, ResetPlan};
use super::transactions::TxPersist;
use super::tx_queue::{QueuePersist, QueuedEvent};
use crate::config::StationConfig;
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{BootReason, ResetKind, TransactionEventKind};
use crate::persist_driver::{FLUSH_DELAY, LoadedState, StateFiles, StateWriter};
use crate::station::LogLevel;
use crate::store::{
    FileKind, LoadOutcome2, PersistedStation2, StationSecrets2, StationStore, StoreError,
};

/// The 2.x state and secrets files.
#[derive(Clone)]
struct Files2(StationStore);

impl StateFiles for Files2 {
    type State = PersistedStation2;
    type Secrets = StationSecrets2;

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn load_secrets(&self) -> Result<StationSecrets2, StoreError> {
        self.0.load_secrets2()
    }

    fn load_state(&self) -> Result<LoadedState<PersistedStation2>, StoreError> {
        Ok(match self.0.load2()? {
            LoadOutcome2::Loaded(state) => LoadedState::Loaded(state),
            LoadOutcome2::Quarantined { backup, reason } => {
                LoadedState::Quarantined { backup, reason }
            }
            _ => LoadedState::Missing,
        })
    }

    fn save_secrets(&self, secrets: &StationSecrets2) -> Result<(), StoreError> {
        self.0.save_secrets2(secrets)
    }

    fn save_state(&self, state: &PersistedStation2) -> Result<(), StoreError> {
        self.0.save2(state)
    }
}

/// The state file of the station and the write bookkeeping.
pub(crate) struct Persistence2 {
    writer: StateWriter<Files2>,
    boot_count: u64,
    batching_reset: bool,
    reset_checkpoint: Option<ResetCheckpoint>,
}

struct ResetCheckpoint {
    // The first suspension event holds the FIFO behind it.
    transaction_id: String,
    seq_no: i32,
    // Only the first write started after collecting the checkpoint can release it.
    write_started: bool,
}

fn is_reset_suspension(event: &QueuedEvent) -> bool {
    event.kind == TransactionEventKind::Updated && event.payload["triggerReason"] == "ResetCommand"
}

impl Persistence2 {
    /// Opens the store of `config` (if persistence is on) and reads the state and secrets
    /// files. Messages for the log are appended to `logs`.
    pub(super) fn open(config: &StationConfig, logs: &mut Vec<(LogLevel, String)>) -> Self {
        let writer = StateWriter::open_with(
            config,
            |dir, id| Files2(StationStore::new_for(FileKind::V2, dir, id)),
            logs,
        );
        // Without persistence (or a state directory) the count stays 0.
        let boot_count = if writer.files_probed {
            writer
                .loaded
                .as_ref()
                .map_or(0, |state| state.boot_count)
                .saturating_add(1)
        } else {
            0
        };
        Self {
            writer,
            boot_count,
            batching_reset: false,
            reset_checkpoint: None,
        }
    }

    pub(super) fn track_reset_checkpoint_event(&mut self, event: &QueuedEvent) {
        if self.batching_reset
            && self.reset_checkpoint.is_none()
            && self.writer.is_enabled()
            && is_reset_suspension(event)
        {
            self.reset_checkpoint = Some(ResetCheckpoint {
                transaction_id: event.transaction_id.clone(),
                seq_no: event.seq_no,
                write_started: false,
            });
        }
    }

    pub(super) fn reset_checkpoint_pending(&self) -> bool {
        self.reset_checkpoint.is_some()
    }

    pub(super) fn reset_checkpoint_blocks(&self, event: &QueuedEvent) -> bool {
        self.reset_checkpoint.as_ref().is_some_and(|checkpoint| {
            checkpoint.seq_no == event.seq_no
                && checkpoint.transaction_id == event.transaction_id
                && is_reset_suspension(event)
        })
    }
}

/// Drops the cache entries that are expired at `now`.
fn drop_expired(cache: &mut AuthCachePersist, now: DateTime<Utc>) {
    cache
        .entries
        .retain(|(_, entry)| entry.expires_at.is_none_or(|expires| expires > now));
}

impl Station2Actor {
    /// Applies the state read by [`Persistence2::open`] to the freshly built actor. Call it
    /// once, after the EVSEs and the device model exist.
    pub(super) fn restore_persisted(&mut self) {
        let mut web_payment_secret = None;
        if let Some(secrets) = self.persistence.writer.loaded_secrets.take() {
            self.restore_basic_auth_password(secrets.basic_auth_password);
            self.restore_certificate_keys(secrets.certificate_keys);
            web_payment_secret = secrets.web_payment_shared_secret;
            self.network_restore_passwords(secrets.network_passwords);
        }
        // WebPaymentsCtrlr.SharedSecret: a random value on the first start (OCPP 2.1).
        let secrets_locked = self.persistence.writer.secrets_locked;
        self.payment_restore_secret(web_payment_secret, secrets_locked);
        let Some(mut persisted) = self.persistence.writer.loaded.take() else {
            self.mark_dirty();
            return;
        };
        self.restore_certificates(std::mem::take(&mut persisted.certificates));
        self.restore_security_events(std::mem::take(&mut persisted.security_events));
        self.network_restore(std::mem::take(&mut persisted.network));
        let now = self.clock.now_utc();
        drop_expired(&mut persisted.auth_cache, now);
        // The process was down: nothing queued has reached the CSMS in this session.
        for event in &mut persisted.queue.events {
            event.offline = true;
        }
        self.restore_availability(persisted.station_operative, &persisted.evse_availability);
        self.restore_device_model(persisted.device_model);
        self.sc_restore(persisted.charging_profiles);
        self.restore_auth_cache(persisted.auth_cache);
        self.restore_default_tariffs(persisted.default_tariffs);
        self.restore_der_controls(persisted.der_controls);
        persisted.reset_resume.retain(|evse, intent| {
            self.evse(*evse).is_some()
                && persisted
                    .tx
                    .active
                    .iter()
                    .find(|tx| tx.evse == *evse)
                    .is_some_and(|tx| tx.id == intent.transaction_id)
        });
        if self.protocol() == Protocol::V21 && !persisted.reset_resume.is_empty() {
            self.reset = Some(ResetPlan {
                kind: ResetKind::ImmediateAndResume,
                phase: ResetPhase::Rebooting,
                reason: BootReason::RemoteReset,
                charging_before_reset: persisted.reset_resume,
            });
        }
        // The card payments come back first: a stored transaction that ends now (PowerLoss)
        // notes its last cost and energy in its payment session.
        let live = Self::restored_transaction_ids(&persisted.tx, &persisted.queue);
        self.payment_restore(persisted.payment, &live);
        self.tx_restore(persisted.tx, persisted.saved_at);
        self.restore_queue(persisted.queue);
        self.reservations_restore(persisted.reservations);
        self.battery_swap_restore(persisted.battery_swap);
        // The new boot count is written with the next flush.
        self.mark_dirty();
    }

    /// The transactions that still have events to send after the restore: every stored one
    /// (it resumes, or ends with `PowerLoss` even when its EVSE is gone) and those with
    /// queued events.
    fn restored_transaction_ids(tx: &TxPersist, queue: &QueuePersist) -> BTreeSet<String> {
        queue
            .events
            .iter()
            .map(|event| event.transaction_id.clone())
            .chain(tx.active.iter().map(|active| active.id.0.clone()))
            .collect()
    }

    /// The state worth keeping.
    fn build_persisted(&mut self) -> PersistedStation2 {
        let default_tariffs = self.persist_default_tariffs();
        PersistedStation2 {
            charge_point_id: self.config.charge_point_id.clone(),
            protocol: self.protocol().token().to_owned(),
            saved_at: Some(self.clock.now_utc()),
            station_operative: self.station_operative(),
            evse_availability: self.availability_snapshot(),
            device_model: self.persist_device_model(),
            auth_cache: self.persist_auth_cache(),
            tx: self.persist_transactions(),
            queue: self.persist_queue(),
            reset_resume: self
                .reset
                .as_ref()
                .filter(|plan| {
                    plan.kind == ResetKind::ImmediateAndResume
                        && (self.auth.reset_prepared || plan.phase == ResetPhase::Rebooting)
                })
                .map(|plan| plan.charging_before_reset.clone())
                .unwrap_or_default(),
            reservations: self.reservations_persist(),
            default_tariffs,
            charging_profiles: self.sc_persist(),
            boot_count: self.persistence.boot_count,
            certificates: self.certs.store.clone(),
            security_events: self.persist_security_events(),
            der_controls: self.persist_der_controls(),
            payment: self.payment_persist(),
            network: self.network_persist(),
            battery_swap: self.battery_swap_persist(),
            ..PersistedStation2::default()
        }
    }

    fn build_secrets(&self) -> StationSecrets2 {
        StationSecrets2 {
            version: 0,
            basic_auth_password: self.basic_auth_password().map(str::to_owned),
            certificate_keys: self.certs.keys.clone(),
            web_payment_shared_secret: self.dm.web_payment_secret().map(str::to_owned),
            network_passwords: self.network_passwords(),
        }
    }

    /// A secret (the `BasicAuthPassword`, a certificate key) changed: write the secrets file
    /// soon.
    pub(super) fn mark_secrets_dirty(&mut self) {
        self.persistence.writer.secrets_dirty = true;
        self.mark_dirty();
    }

    /// Something worth persisting changed: write soon (debounced).
    pub(super) fn mark_dirty(&mut self) {
        if self.persistence.writer.mark_dirty() {
            self.timers
                .set_if_idle(TimerKey2::PersistFlush, FLUSH_DELAY);
        }
    }

    /// An important change: write now (still off the actor task, and still one at a time).
    pub(super) fn flush_now(&mut self) {
        if self.persistence.batching_reset {
            return;
        }
        self.mark_dirty();
        self.timers.cancel(&TimerKey2::PersistFlush);
        self.flush_persistence();
    }

    /// Commits all EVSE updates of one reset phase in a single state snapshot.
    pub(super) fn checkpoint_reset(&mut self, update: impl FnOnce(&mut Self)) {
        self.persistence.batching_reset = true;
        update(self);
        self.persistence.batching_reset = false;
        self.flush_now();
    }

    /// The debounce delay of the state file write elapsed.
    pub(super) fn on_persist_flush(&mut self) {
        self.flush_persistence();
    }

    /// Starts a write if there is something to write and none is running.
    fn flush_persistence(&mut self) {
        let Some(due) = self.persistence.writer.begin_write() else {
            return;
        };
        let data = self.build_persisted();
        let secrets = due.with_secrets.then(|| self.build_secrets());
        let internal = self.internal_tx.clone();
        if let Some(checkpoint) = &mut self.persistence.reset_checkpoint {
            checkpoint.write_started = true;
        }
        self.persistence
            .writer
            .spawn_write(due.files, data, secrets, move |result| {
                let _ = internal.send(Internal2::Saved(result));
            });
    }

    /// A state file write finished.
    pub(super) fn on_store_saved(&mut self, result: Result<(), StoreError>) {
        let (error, rerun) = self.persistence.writer.finish_write(result);
        let checkpoint_finished = self
            .persistence
            .reset_checkpoint
            .take_if(|checkpoint| checkpoint.write_started)
            .is_some();
        if let Some(error) = error {
            self.log(
                LogLevel::Error,
                format!("could not save station state: {error}"),
            );
        }
        if rerun {
            self.flush_persistence();
        }
        if checkpoint_finished {
            self.queue_pump();
            self.on_reset_timer();
        }
    }

    /// Final write at shutdown, including the interruption time for a 2.1 station.
    pub(super) async fn finish_persistence(&mut self, interruption: Option<DateTime<Utc>>) {
        self.timers.cancel(&TimerKey2::PersistFlush);
        if self.protocol() == Protocol::V21 {
            self.persistence.writer.mark_dirty();
        }
        if let Some(at) = interruption {
            // E17.FR.02 starts the timeout at power loss, before waiting for the socket
            // and disk. Keep the same checkpoint for power on with or without files.
            let mut data = self.build_persisted();
            data.saved_at = Some(at);
            self.persistence.writer.loaded = Some(data);
            self.persistence.writer.loaded_secrets = Some(self.build_secrets());
            self.persistence.batching_reset = false;
            self.persistence.reset_checkpoint = None;
            if self.persistence.writer.files_probed {
                self.persistence.boot_count = self.persistence.boot_count.saturating_add(1);
            }
        }
        let Some(due) = self.persistence.writer.begin_final_write().await else {
            return;
        };
        let data = self
            .persistence
            .writer
            .loaded
            .clone()
            .unwrap_or_else(|| self.build_persisted());
        let secrets = due.with_secrets.then(|| self.build_secrets());
        if let Some(message) = self
            .persistence
            .writer
            .run_final_write(due.files, data, secrets)
            .await
        {
            self.log(LogLevel::Error, message);
        }
    }
}

/// Adapters between the state file and the parts that own the data.
///
/// Each part owns one slice of the persisted state and must give it out and take it back; the
/// bodies forward to the module that holds the data (`device_model.rs`, `transactions.rs`, `tx_queue.rs`,
/// `authorization.rs`; `evse.rs` provides `availability_snapshot` and `restore_availability`).
impl Station2Actor {
    /// Device-model values that differ from their defaults, never secrets.
    fn persist_device_model(&self) -> DeviceModelPersist {
        self.dm.persist()
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "every restore adapter takes its part by value"
    )]
    fn restore_device_model(&mut self, values: DeviceModelPersist) {
        self.dm.restore(&values);
    }

    /// The `BasicAuthPassword` read from the secrets file.
    fn restore_basic_auth_password(&mut self, password: Option<String>) {
        self.dm.set_password(password);
    }

    /// The authorization cache.
    fn persist_auth_cache(&self) -> AuthCachePersist {
        self.auth_cache_persist()
    }

    fn restore_auth_cache(&mut self, cache: AuthCachePersist) {
        self.auth_cache_restore(cache);
    }

    /// Active transactions and the ids of the last stopped ones.
    fn persist_transactions(&self) -> TxPersist {
        self.tx_persist()
    }

    /// The queued transaction events.
    fn persist_queue(&self) -> QueuePersist {
        self.queue_persist()
    }

    fn restore_queue(&mut self, queue: QueuePersist) {
        self.queue_restore(queue);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::station2::{CacheEntry, LocalListPersist};

    #[cfg(not(target_arch = "wasm32"))]
    mod reset_checkpoint {
        use std::sync::{Arc, mpsc as blocking};
        use std::time::Duration;

        use kirby_ocpp_testkit::{CsmsOptions, Frame, MockCsms, Reply, SubprotocolPolicy};
        use serde_json::json;
        use tokio::sync::{broadcast, mpsc};
        use tokio::time::timeout;

        use super::*;
        use crate::clock::SystemClock;
        use crate::ocpp::v2::messages::RegistrationStatus;
        use crate::ocpp::v2::types::{ChargingState, IdTokenType};
        use crate::station2::{Command2, Station2Handle};

        const STEP: Duration = Duration::from_secs(5);

        async fn mock_csms() -> MockCsms {
            let csms = timeout(
                STEP,
                MockCsms::start(CsmsOptions {
                    subprotocol: SubprotocolPolicy::Require(Protocol::V21.token().to_owned()),
                    ..CsmsOptions::default()
                }),
            )
            .await
            .expect("mock CSMS start deadline")
            .expect("start mock CSMS");
            csms.respond("BootNotification", |_| {
                Reply::Result(json!({
                    "status": "Accepted", "currentTime": Utc::now(), "interval": 3600,
                }))
            });
            csms.respond("Authorize", |_| {
                Reply::Result(json!({"idTokenInfo": {"status": "Accepted"}}))
            });
            csms.respond("TransactionEvent", |_| Reply::Result(json!({})));
            csms.respond("Heartbeat", |_| {
                Reply::Result(json!({"currentTime": Utc::now()}))
            });
            csms
        }

        async fn start_transaction(csms: &MockCsms, station: &Station2Handle) {
            timeout(STEP, station.connect()).await.unwrap().unwrap();
            let mut snapshot = station.watch_snapshot();
            timeout(
                STEP,
                snapshot.wait_for(|view| view.registration == Some(RegistrationStatus::Accepted)),
            )
            .await
            .expect("boot deadline")
            .unwrap();
            let settings = csms
                .send_call_timeout(
                    "SetVariables",
                    json!({"setVariableData": [{
                        "component": {"name": "TxCtrlr"},
                        "variable": {"name": "TxResumptionTimeout"},
                        "attributeValue": "60",
                    }]}),
                    STEP,
                )
                .await
                .expect("set the resumption timeout");
            assert!(matches!(settings, Frame::CallResult { payload, .. }
                if payload["setVariableResult"][0]["attributeStatus"] == "Accepted"));
            for command in [
                Command2::PlugIn { evse: 1 },
                Command2::PresentToken {
                    evse: Some(1),
                    id_token: "TAG".to_owned(),
                    token_type: IdTokenType::Local,
                },
            ] {
                timeout(STEP, station.send(command)).await.unwrap().unwrap();
            }
            timeout(
                STEP,
                snapshot.wait_for(|view| {
                    view.queued_events == 0
                        && view
                            .evse(1)
                            .and_then(|evse| Some(evse.transaction.as_ref()?.charging_state))
                            == Some(ChargingState::Charging)
                }),
            )
            .await
            .expect("transaction start deadline")
            .unwrap();
        }

        async fn assert_checkpoint_held(csms: &MockCsms, station: &Station2Handle, mark: usize) {
            // The heartbeat follows any CALL already handed to the connection.
            timeout(STEP, station.send(Command2::Heartbeat))
                .await
                .expect("heartbeat deadline")
                .expect("heartbeat answered");
            assert!(
                csms.calls_since(mark).iter().all(|call| {
                    call.action != "TransactionEvent"
                        || call.payload["triggerReason"] != "ResetCommand"
                }),
                "ResetCommand reached the CSMS before the checkpoint write finished"
            );
            assert_eq!(
                csms.connections(),
                1,
                "rebooted before checkpoint write finished"
            );
        }

        #[tokio::test]
        async fn reset_resume_waits_for_its_checkpoint_write() {
            let csms = mock_csms().await;
            let dir = tempfile::tempdir().expect("state directory");
            let mut config = StationConfig::new(csms.url()).with_state_dir(dir.path());
            config.protocol = Protocol::V21;
            config.ws_subprotocol = Protocol::V21.token().to_owned();
            let (commands, command_rx) = mpsc::channel(4);
            let (events, _) = broadcast::channel(64);
            let (mut actor, snapshot) = Station2Actor::new(
                config.clone(),
                Arc::new(SystemClock),
                command_rx,
                events.clone(),
                None,
            );
            let (started, mut writes) = mpsc::channel(1);
            actor.persistence.writer.before_write = Some(Arc::new(move || {
                let (release, wait) = blocking::channel();
                if started.try_send(release).is_ok() {
                    let _ = wait.recv_timeout(6 * STEP);
                }
            }));
            let station = Station2Handle::new(
                actor.load.clone(),
                Arc::new(config),
                commands,
                snapshot,
                events,
            );
            let task = tokio::spawn(actor.run());
            start_transaction(&csms, &station).await;
            let older_write = timeout(STEP, writes.recv()).await.unwrap().unwrap();
            let mark = csms.mark();
            let reset = csms
                .send_call_timeout("Reset", json!({"type": "ImmediateAndResume"}), STEP)
                .await
                .expect("reset answered");
            assert!(
                matches!(reset, Frame::CallResult { payload, .. } if payload["status"] == "Accepted")
            );
            timeout(
                STEP,
                station.watch_snapshot().wait_for(|view| {
                    view.evse(1)
                        .and_then(|evse| Some(evse.transaction.as_ref()?.charging_state))
                        == Some(ChargingState::SuspendedEvse)
                }),
            )
            .await
            .expect("transaction suspension deadline")
            .unwrap();
            assert_checkpoint_held(&csms, &station, mark).await;

            older_write.send(()).expect("release the older write");
            let checkpoint = timeout(STEP, writes.recv()).await.unwrap().unwrap();
            assert_checkpoint_held(&csms, &station, mark).await;
            drop(writes);
            checkpoint.send(()).expect("release the checkpoint write");

            csms.wait_for_call_after(
                mark,
                "TransactionEvent",
                |event| event["triggerReason"] == "TxResumed",
                STEP,
            )
            .await
            .expect("transaction resumed after the reset");
            let order: Vec<_> = csms
                .calls_since(mark)
                .into_iter()
                .filter_map(|call| match call.action.as_str() {
                    "TransactionEvent" => call.payload["triggerReason"].as_str().map(str::to_owned),
                    "BootNotification" => call.payload["reason"].as_str().map(str::to_owned),
                    _ => None,
                })
                .collect();
            assert_eq!(order, ["ResetCommand", "RemoteReset", "TxResumed"]);
            timeout(STEP, station.shutdown()).await.unwrap().unwrap();
            timeout(STEP, task).await.unwrap().unwrap();
        }
    }

    #[test]
    fn expired_cache_entries_are_dropped() {
        let now = Utc::now();
        let entry = |expires_at| CacheEntry {
            status: "Accepted".to_owned(),
            expires_at,
            group_id: None,
            tariff: None,
        };
        let mut cache = AuthCachePersist {
            local_list: LocalListPersist::default(),
            entries: vec![
                (
                    "old".to_owned(),
                    entry(Some(now - chrono::Duration::seconds(1))),
                ),
                ("edge".to_owned(), entry(Some(now))),
                (
                    "new".to_owned(),
                    entry(Some(now + chrono::Duration::seconds(60))),
                ),
                ("forever".to_owned(), entry(None)),
            ],
        };
        drop_expired(&mut cache, now);
        let keys: Vec<_> = cache.entries.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["new", "forever"]);
    }
}
