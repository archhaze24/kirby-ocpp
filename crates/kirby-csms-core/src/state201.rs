//! Per-station state folded from OCPP 2.0.1 messages.
//!
//! [`StationState::apply_decoded_v2`] folds the CALLs the engine answered into the shared fields of
//! [`StationState`] (boot, heartbeat, security events) and into [`StationState2`], which
//! holds what only 2.0.1 has: EVSEs with their connectors, transactions keyed by the
//! station-made transaction id, and meter readings.
//!
//! The fold never trusts the station:
//!
//! * a payload that does not decode changes nothing;
//! * every stored string is cut to its schema maximum, because inbound validation can be
//!   switched off and the state leaves through the API as it is;
//! * every collection is bounded. The last report omits secret variables and write-only values.
//!
//! Stations queue events while offline and replay them late, twice or out of order, so
//! the transaction fold is idempotent: a repeated `seqNo` folds nothing, optional fields
//! that a message omits keep their value, meter readings never move back in time, and a
//! stopped transaction is never revived.

mod report;
pub use report::{MAX_REPORT_ROWS, ReportInfo, ReportRow};

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::messages::{CertificateHashData, GetInstalledCertificateStatus};
use kirby_ocpp_core::ocpp::types::RegistrationStatus as LegacyRegistrationStatus;
use kirby_ocpp_core::ocpp::v2::messages::{
    BootNotificationRequest, BootNotificationResponse, BootReason, ConnectorStatus,
    MeterValuesRequest, NotifyReportRequest, RegistrationStatus, SecurityEventNotificationRequest,
    StatusNotificationRequest, TransactionEventKind, TransactionEventRequest,
    TransactionEventResponse, TriggerReason,
};
use kirby_ocpp_core::ocpp::v2::types::{
    AuthorizationStatus, ChargingState, IdTokenType, Measurand, MeterValue, ReadingContext,
    SampledValue, StopReason, WireEnum,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::signing::SignRequest;
use crate::state::{
    ActiveTransaction, BootInfo, CertificateRequest, InferredStop, InstalledCertificates,
    MAX_ACTIVE_TRANSACTIONS, MAX_CONNECTORS, MAX_INSTALLED_CERTIFICATES, MAX_SECURITY_EVENTS,
    SecurityEventRecord, StationState, TransactionId, TransactionRow, TransactionStatus, cut_hash,
    decode_payload,
};

/// The `GetCertificateIdUseEnumType` values of OCPP 2.1; 2.0.1 has all but the last.
const CERTIFICATE_ID_TYPES_21: [&str; 6] = [
    "V2GRootCertificate",
    "MORootCertificate",
    "CSMSRootCertificate",
    "V2GCertificateChain",
    "ManufacturerRootCertificate",
    "OEMRootCertificate",
];

/// The static spelling of a known certificate type name.
fn known_certificate_type(name: &str) -> Option<&'static str> {
    CERTIFICATE_ID_TYPES_21
        .iter()
        .copied()
        .find(|kind| *kind == name)
}

/// The parts of a 2.x `GetInstalledCertificateIds` request the fold reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledIdsRequest2 {
    #[serde(default)]
    certificate_type: Option<Vec<String>>,
}

/// The parts of a 2.x `GetInstalledCertificateIds` answer the fold reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledIdsResponse2 {
    status: GetInstalledCertificateStatus,
    #[serde(default)]
    certificate_hash_data_chain: Option<Vec<HashDataChain2>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HashDataChain2 {
    certificate_type: String,
    certificate_hash_data: CertificateHashData,
    #[serde(default)]
    child_certificate_hash_data: Option<Vec<CertificateHashData>>,
}

/// Most EVSEs (0 is the station) with a tracked meter reading.
pub const MAX_METER_EVSES: usize = 1024;
/// Most disjoint `seqNo` ranges remembered per transaction.
pub const MAX_SEQ_RANGES: usize = 32;

/// Schema limits of the strings the fold stores (characters).
pub(crate) const MAX_TRANSACTION_ID_LEN: usize = 36;
const MAX_ID_TOKEN_LEN: usize = 36;
/// OCPP 2.1 widened `idToken` to 255 characters.
const MAX_ID_TOKEN_LEN_V21: usize = 255;
const MAX_VENDOR_NAME_LEN: usize = 50;
const MAX_MODEL_LEN: usize = 20;
const MAX_SERIAL_NUMBER_LEN: usize = 25;
const MAX_FIRMWARE_VERSION_LEN: usize = 50;
const MAX_MODEM_ID_LEN: usize = 20;
const MAX_EVENT_TYPE_LEN: usize = 50;
const MAX_TECH_INFO_LEN: usize = 255;
const MAX_TARIFF_ID_LEN: usize = 60;
const MAX_CURRENCY_LEN: usize = 3;
/// `NotifyPriorityCharging` notices kept for transactions that have not started yet.
const MAX_PENDING_PRIORITY: usize = 64;

/// The OCPP 2.0.1 part of a station's state. See the module docs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StationState2 {
    /// The protocol token the data was folded under (`ocpp2.0.1` or `ocpp2.1`).
    pub protocol: String,
    /// The `reason` of the last `BootNotification`.
    pub boot_reason: Option<BootReason>,
    /// EVSE number (1 and up) to its connectors.
    pub evses: BTreeMap<u32, EvseState>,
    /// Transactions, oldest first: every active one plus at most
    /// `transaction_history_cap` stopped ones.
    pub transactions: Vec<Tx2Record>,
    /// Latest readings from `MeterValues` per EVSE (0 is the station), outside transactions.
    pub meters: BTreeMap<u32, MeterReading>,
    pub counters: Counters2,
    /// Latest device-model report with a bounded set of variable attributes.
    pub last_report: Option<ReportInfo>,
    /// EVSE number (1 and up) to the last `NotifyEVChargingNeeds` of an ISO 15118 EV there.
    pub ev_charging_needs: BTreeMap<u32, crate::state_needs::EvChargingNeeds2>,
    /// OCPP 2.1 payment, DER, event stream and battery swap reports; empty for 2.0.1.
    pub v21: crate::state21::State21,
}

impl StationState2 {
    pub(crate) fn new(protocol: Protocol) -> Self {
        Self {
            protocol: protocol.token().to_owned(),
            boot_reason: None,
            evses: BTreeMap::new(),
            transactions: Vec::new(),
            meters: BTreeMap::new(),
            counters: Counters2::default(),
            last_report: None,
            ev_charging_needs: BTreeMap::new(),
            v21: crate::state21::State21::default(),
        }
    }

    /// `"<evse>/<connector>"` to status name.
    pub(crate) fn connector_statuses(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.evses.iter().flat_map(|(evse, state)| {
            state.connectors.iter().map(move |(connector, state)| {
                (
                    format!("{evse}/{connector}"),
                    state.status.as_str().to_owned(),
                )
            })
        })
    }

    pub(crate) fn active_transactions(&self) -> impl Iterator<Item = ActiveTransaction> + '_ {
        self.transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .map(|tx| ActiveTransaction {
                id: TransactionId::Text(tx.id.clone()),
                connector: tx.connector,
                evse: tx.evse,
            })
    }

    pub(crate) fn active_count(&self) -> usize {
        self.transactions
            .iter()
            .filter(|tx| tx.status == TransactionStatus::Active)
            .count()
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = TransactionRow> + '_ {
        self.transactions.iter().map(Tx2Record::row)
    }

    fn connector_count(&self) -> usize {
        self.evses.values().map(|evse| evse.connectors.len()).sum()
    }

    /// Stores a connector status unless it is older than the stored one (a station that
    /// replays queued reports after an offline period) or the connector cap is reached.
    fn set_connector(
        &mut self,
        evse: u32,
        connector: u32,
        status: ConnectorStatus,
        timestamp: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> bool {
        match self
            .evses
            .get(&evse)
            .and_then(|state| state.connectors.get(&connector))
        {
            Some(stored) if timestamp < stored.timestamp => return false,
            None if self.connector_count() >= MAX_CONNECTORS => return false,
            _ => {}
        }
        self.evses.entry(evse).or_default().connectors.insert(
            connector,
            Connector2State {
                status,
                timestamp,
                received_at: now,
            },
        );
        true
    }

    /// Folds one `TransactionEvent` with the authorization status from its response.
    fn fold_transaction_event(
        &mut self,
        call: TransactionCall,
        history_cap: usize,
        max_token_len: usize,
    ) -> bool {
        let req = &call.request;
        let id = req.transaction_info.transaction_id.clone();
        let known = self.transactions.iter().position(|tx| tx.id == id);
        let created = known.is_none();
        let index = known.unwrap_or_else(|| {
            self.transactions.push(Tx2Record::new(id, req));
            self.transactions.len() - 1
        });
        let Some(tx) = self.transactions.get_mut(index) else {
            return false;
        };
        let highest = tx.seq.highest();
        if !tx.seq.record(req.seq_no) {
            self.counters.duplicate_events += 1;
            return false;
        }
        // Only an event at or past the highest folded `seqNo` of a running transaction may
        // replace what is stored; any other fills what is still unknown.
        let latest = tx.status == TransactionStatus::Active
            && highest.is_none_or(|highest| req.seq_no >= highest);
        let was_active = tx.status == TransactionStatus::Active;
        let evse_before = tx.evse;
        tx.fold_event(call, latest, max_token_len);
        let stopped = was_active && tx.status == TransactionStatus::Stopped;
        // The EVSE may come with any event (2.0.1 requires it once the EVSE is known).
        let arrived_on_evse = (tx.status == TransactionStatus::Active && tx.evse != evse_before)
            .then_some(tx.evse)
            .flatten();
        self.counters.transaction_events += 1;
        if let Some(evse) = arrived_on_evse {
            self.infer_stop_on_evse(evse);
        }
        if created || stopped {
            self.trim_transactions(history_cap);
        }
        true
    }

    /// An EVSE holds one transaction: of those running on `evse`, the one that started last
    /// stays and the older ones lost their `Ended` event (a station that restarted without
    /// reporting it, say). They stop when the newest started.
    fn infer_stop_on_evse(&mut self, evse: u32) {
        let running_here =
            |tx: &Tx2Record| tx.status == TransactionStatus::Active && tx.evse == Some(evse);
        // The last of equal start times is the newest record.
        let Some(newest) = self
            .transactions
            .iter()
            .enumerate()
            .filter(|(_, tx)| running_here(tx))
            .max_by_key(|(_, tx)| tx.started_at)
            .map(|(index, tx)| (index, tx.started_at))
        else {
            return;
        };
        let (keep, at) = newest;
        for (_, tx) in self
            .transactions
            .iter_mut()
            .enumerate()
            .filter(|(index, tx)| *index != keep && running_here(tx))
        {
            tx.status = TransactionStatus::Stopped;
            tx.stopped_at = Some(at);
            tx.power_w = None;
            tx.inferred_stop = Some(InferredStop::NewTransaction);
        }
    }

    /// Drops the power readings of running transactions and of the EVSE meters. Returns
    /// whether one was dropped.
    pub(crate) fn forget_power(&mut self) -> bool {
        let mut changed = false;
        for tx in &mut self.transactions {
            changed |= tx.power_w.take().is_some();
        }
        for meter in self.meters.values_mut() {
            changed |= meter.power_w.take().is_some();
        }
        changed
    }

    /// Drops the oldest active transactions beyond [`MAX_ACTIVE_TRANSACTIONS`] and the
    /// oldest stopped ones beyond `history_cap`.
    fn trim_transactions(&mut self, history_cap: usize) {
        let active = self.active_count();
        let stopped = self.transactions.len() - active;
        let mut drop_active = active.saturating_sub(MAX_ACTIVE_TRANSACTIONS);
        let mut drop_stopped = stopped.saturating_sub(history_cap);
        self.transactions.retain(|tx| {
            let pending = match tx.status {
                TransactionStatus::Active => &mut drop_active,
                TransactionStatus::Stopped => &mut drop_stopped,
            };
            if *pending > 0 {
                *pending -= 1;
                false
            } else {
                true
            }
        });
    }
}

/// One EVSE's connectors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EvseState {
    /// Connector number (1 and up) to its last reported status.
    pub connectors: BTreeMap<u32, Connector2State>,
}

/// One connector's last reported status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connector2State {
    pub status: ConnectorStatus,
    /// The timestamp the station put in the report.
    pub timestamp: DateTime<Utc>,
    /// When we received it (our clock).
    pub received_at: DateTime<Utc>,
}

/// Latest readings of one EVSE from `MeterValues`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MeterReading {
    /// Latest `Energy.Active.Import.Register`, Wh.
    pub energy_wh: Option<f64>,
    /// Latest `Power.Active.Import`, W.
    pub power_w: Option<f64>,
    /// The station's timestamp of the newest reading folded.
    pub last_meter_at: Option<DateTime<Utc>>,
}

/// Message counters of a 2.0.1 station.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counters2 {
    /// `TransactionEvent`s folded (not duplicates, not rejected).
    pub transaction_events: u64,
    /// `TransactionEvent`s whose `seqNo` was already folded for the transaction.
    pub duplicate_events: u64,
    /// `TransactionEvent`s with an empty or over-long `transactionId`.
    pub rejected_events: u64,
    /// `MeterValues` accepted.
    pub meter_values: u64,
    /// `NotifyReport`s accepted.
    pub notify_reports: u64,
}

/// One transaction, from its first `TransactionEvent` on.
///
/// Optional fields merge: a message that omits one leaves it as it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tx2Record {
    /// The station-made id, at most 36 characters.
    pub id: String,
    pub evse: Option<u32>,
    pub connector: Option<u32>,
    /// At most 36 characters (255 on OCPP 2.1).
    pub id_token: Option<String>,
    pub id_token_type: Option<IdTokenType>,
    /// The `idTokenInfo.status` we answered for the token.
    pub id_token_status: Option<AuthorizationStatus>,
    pub status: TransactionStatus,
    pub charging_state: Option<ChargingState>,
    pub remote_start_id: Option<i32>,
    pub reservation_id: Option<i32>,
    /// The trigger of the event with the highest `seqNo`.
    pub trigger_reason: TriggerReason,
    /// The earliest event timestamp seen; never absent.
    pub started_at: DateTime<Utc>,
    pub stopped_at: Option<DateTime<Utc>>,
    /// `None` while active, or when the station sent none (allowed for `Local`).
    pub stopped_reason: Option<StopReason>,
    /// Seconds.
    pub time_spent_charging: Option<i32>,
    /// Latest `Energy.Active.Import.Register`, Wh.
    pub energy_wh: Option<f64>,
    /// Latest `Power.Active.Import`, W.
    pub power_w: Option<f64>,
    /// Register at the `Transaction.Begin` sample, Wh rounded.
    pub meter_start_wh: Option<i64>,
    /// Register at the `Transaction.End` sample, Wh rounded.
    pub meter_stop_wh: Option<i64>,
    /// The station's timestamp of the newest reading folded.
    pub last_meter_at: Option<DateTime<Utc>>,
    pub tariff_id: Option<String>,
    pub transaction_limit: Option<TxLimit>,
    pub cost: Option<TxCost>,
    pub priority_charging: bool,
    pub seq: SeqTracker,
    /// Set when the engine took the transaction for stopped without an `Ended` event:
    /// another transaction started on its EVSE. A late `Ended` completes it and clears this.
    pub inferred_stop: Option<InferredStop>,
}

/// OCPP 2.1 limits reported for a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TxLimit {
    /// In the tariff currency.
    pub max_cost: Option<f64>,
    /// Energy in Wh.
    pub max_energy: Option<f64>,
    /// Duration in seconds.
    pub max_time: Option<i64>,
    /// State of charge in percent.
    pub max_soc: Option<i64>,
}

/// OCPP 2.1 running or final cost reported by the station.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TxCost {
    pub currency: String,
    pub total_excl_tax: Option<f64>,
    pub total_incl_tax: Option<f64>,
}

impl Tx2Record {
    fn new(id: String, req: &TransactionEventRequest) -> Self {
        Self {
            id,
            evse: None,
            connector: None,
            id_token: None,
            id_token_type: None,
            id_token_status: None,
            status: TransactionStatus::Active,
            charging_state: None,
            remote_start_id: None,
            reservation_id: None,
            trigger_reason: req.trigger_reason,
            started_at: req.timestamp,
            stopped_at: None,
            stopped_reason: None,
            time_spent_charging: None,
            energy_wh: None,
            power_w: None,
            meter_start_wh: None,
            meter_stop_wh: None,
            last_meter_at: None,
            tariff_id: None,
            transaction_limit: None,
            cost: None,
            priority_charging: false,
            seq: SeqTracker::default(),
            inferred_stop: None,
        }
    }

    fn row(&self) -> TransactionRow {
        TransactionRow {
            id: TransactionId::Text(self.id.clone()),
            connector: self.connector,
            id_tag: self.id_token.clone(),
            id_tag_status: self
                .id_token_status
                .map(|status| status.as_str().to_owned()),
            meter_start: self.meter_start_wh,
            started_at: self.started_at,
            status: self.status,
            meter_stop: self.meter_stop_wh,
            stopped_at: self.stopped_at,
            stop_reason: self.stopped_reason.map(|reason| reason.as_str().to_owned()),
            energy_wh: self.energy_wh,
            power_w: self.power_w,
            last_meter_at: self.last_meter_at,
            evse: self.evse,
            tariff_id: self.tariff_id.clone(),
            transaction_limit: self.transaction_limit,
            cost: self.cost.clone(),
            priority_charging: self.priority_charging,
            inferred_stop: self.inferred_stop,
        }
    }

    /// Merges one event into the record. `latest` tells whether the event may replace
    /// stored values (see the caller).
    fn fold_event(&mut self, call: TransactionCall, latest: bool, max_token_len: usize) {
        let TransactionCall {
            request: req,
            id_token_status,
            tariff_id,
            transaction_limit,
            cost,
        } = call;
        self.started_at = self.started_at.min(req.timestamp);
        if latest {
            self.trigger_reason = req.trigger_reason;
        }
        let info = req.transaction_info;
        merge(&mut self.charging_state, info.charging_state, latest);
        merge(&mut self.remote_start_id, info.remote_start_id, latest);
        merge(
            &mut self.time_spent_charging,
            info.time_spent_charging,
            latest,
        );
        merge(&mut self.reservation_id, req.reservation_id, latest);
        merge_by_seq(
            &mut self.tariff_id,
            tariff_id,
            &mut self.seq.tariff_id_at,
            req.seq_no,
        );
        if let Some(update) = transaction_limit {
            let stored = self.transaction_limit.get_or_insert(TxLimit {
                max_cost: None,
                max_energy: None,
                max_time: None,
                max_soc: None,
            });
            let [cost_at, energy_at, time_at, soc_at] = &mut self.seq.transaction_limit_at;
            merge_by_seq(&mut stored.max_cost, update.max_cost, cost_at, req.seq_no);
            merge_by_seq(
                &mut stored.max_energy,
                update.max_energy,
                energy_at,
                req.seq_no,
            );
            merge_by_seq(&mut stored.max_time, update.max_time, time_at, req.seq_no);
            merge_by_seq(&mut stored.max_soc, update.max_soc, soc_at, req.seq_no);
        }
        merge_by_seq(&mut self.cost, cost, &mut self.seq.cost_at, req.seq_no);
        if let Some(evse) = req.evse
            && let Some(evse_id) = positive(evse.id)
        {
            merge(&mut self.evse, Some(evse_id), latest);
            merge(
                &mut self.connector,
                evse.connector_id.and_then(positive),
                latest,
            );
        }
        if let Some(token) = req.id_token
            && (latest || self.id_token.is_none())
        {
            let token_id = truncate(token.id_token, max_token_len);
            if self.id_token.as_ref() != Some(&token_id) {
                self.id_token_status = None;
            }
            self.id_token = Some(token_id);
            self.id_token_type = Some(token.kind);
            merge(&mut self.id_token_status, id_token_status, true);
        }
        for meter in req.meter_value.iter().flatten() {
            self.fold_meter(meter);
        }
        if req.event_type == TransactionEventKind::Ended {
            if self.status == TransactionStatus::Active || self.inferred_stop.take().is_some() {
                self.status = TransactionStatus::Stopped;
                self.stopped_at = Some(req.timestamp);
            }
            merge(&mut self.stopped_reason, info.stopped_reason, false);
        }
        if self.status == TransactionStatus::Stopped {
            self.power_w = None;
        }
    }

    fn fold_meter(&mut self, meter: &MeterValue) {
        let readings = Readings::from_meter(meter);
        if self.meter_start_wh.is_none() {
            self.meter_start_wh = readings.start_wh;
        }
        merge(&mut self.meter_stop_wh, readings.stop_wh, true);
        if self
            .last_meter_at
            .is_some_and(|last| meter.timestamp < last)
        {
            return;
        }
        if readings.energy_wh.is_none() && readings.power_w.is_none() {
            return;
        }
        merge(&mut self.energy_wh, readings.energy_wh, true);
        merge(&mut self.power_w, readings.power_w, true);
        self.last_meter_at = Some(meter.timestamp);
    }
}

/// The `seqNo`s of one transaction that were folded, as a bounded list of ranges.
///
/// Beyond [`MAX_SEQ_RANGES`] disjoint ranges the lowest one is forgotten. Ranges are never
/// merged across a gap: that would mark unseen numbers as seen, and a late event inside the
/// gap would be dropped as a duplicate. Folding a forgotten old `seqNo` again is harmless:
/// meter readings are guarded by their timestamps and a stopped transaction stays stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SeqTracker {
    /// Ascending, disjoint, non-adjacent `(first, last)` pairs.
    ranges: Vec<(i32, i32)>,
    /// Events whose `seqNo` was already folded.
    pub duplicates: u32,
    /// Events folded with a `seqNo` below the highest one seen before.
    pub out_of_order: u32,
    // These fields can be reported independently, with gaps in their event sequences.
    #[serde(skip)]
    tariff_id_at: Option<i32>,
    /// The limit fields are partial (E16.FR.01): each one keeps its own `seqNo`, in the order
    /// cost, energy, time, state of charge.
    #[serde(skip)]
    transaction_limit_at: [Option<i32>; 4],
    #[serde(skip)]
    cost_at: Option<i32>,
}

impl SeqTracker {
    /// Records `seq`. Returns `false`, and counts a duplicate, if it was already recorded.
    pub(crate) fn record(&mut self, seq: i32) -> bool {
        let pos = self.ranges.partition_point(|&(_, last)| last < seq);
        if self.ranges.get(pos).is_some_and(|&(first, _)| first <= seq) {
            self.duplicates = self.duplicates.saturating_add(1);
            return false;
        }
        if self.highest().is_some_and(|highest| seq < highest) {
            self.out_of_order = self.out_of_order.saturating_add(1);
        }
        let prev = pos.checked_sub(1);
        let after_prev = prev
            .and_then(|index| self.ranges.get(index))
            .is_some_and(|&(_, last)| i64::from(last) + 1 == i64::from(seq));
        let before_next = self
            .ranges
            .get(pos)
            .is_some_and(|&(first, _)| i64::from(first) - 1 == i64::from(seq));
        match (after_prev, before_next) {
            (true, true) => {
                let (_, last) = self.ranges.remove(pos);
                if let Some(range) = prev.and_then(|index| self.ranges.get_mut(index)) {
                    range.1 = last;
                }
            }
            (true, false) => {
                if let Some(range) = prev.and_then(|index| self.ranges.get_mut(index)) {
                    range.1 = seq;
                }
            }
            (false, true) => {
                if let Some(range) = self.ranges.get_mut(pos) {
                    range.0 = seq;
                }
            }
            (false, false) => {
                self.ranges.insert(pos, (seq, seq));
                if self.ranges.len() > MAX_SEQ_RANGES {
                    self.ranges.remove(0);
                }
            }
        }
        true
    }

    /// The highest `seqNo` recorded.
    pub fn highest(&self) -> Option<i32> {
        self.ranges.last().map(|&(_, last)| last)
    }

    /// How many numbers between the first and the last recorded one were never seen.
    pub fn missing(&self) -> u64 {
        self.ranges
            .windows(2)
            .map(|pair| match pair {
                [(_, last), (first, _)] => {
                    u64::try_from(i64::from(*first) - i64::from(*last) - 1).unwrap_or(0)
                }
                _ => 0,
            })
            .sum()
    }
}

/// Energy and power readings, and the register at the transaction edges, of one
/// `MeterValue`. Later samples win.
#[derive(Debug, Default)]
struct Readings {
    energy_wh: Option<f64>,
    power_w: Option<f64>,
    start_wh: Option<i64>,
    stop_wh: Option<i64>,
}

impl Readings {
    fn from_meter(meter: &MeterValue) -> Self {
        let mut readings = Self::default();
        for sample in &meter.sampled_value {
            match reading(sample) {
                Some(Reading::Energy(wh)) => {
                    readings.energy_wh = Some(wh);
                    match sample.context {
                        Some(ReadingContext::TransactionBegin) => {
                            readings.start_wh = rounded(wh);
                        }
                        Some(ReadingContext::TransactionEnd) => readings.stop_wh = rounded(wh),
                        _ => {}
                    }
                }
                Some(Reading::Power(w)) => readings.power_w = Some(w),
                None => {}
            }
        }
        readings
    }
}

enum Reading {
    Energy(f64),
    Power(f64),
}

/// A sample as Wh or W: `value * 10^multiplier`, kilo units x1000. Phase samples, other
/// measurands, other units and non-finite results are skipped.
fn reading(sample: &SampledValue) -> Option<Reading> {
    if sample.phase.is_some() {
        return None;
    }
    let unit = sample.unit_of_measure.as_ref();
    let name = unit.and_then(|unit| unit.unit.as_deref());
    let raw = scale(
        sample.value.as_f64()?,
        unit.and_then(|unit| unit.multiplier).unwrap_or(0),
    );
    let reading = match sample
        .measurand
        .unwrap_or(Measurand::EnergyActiveImportRegister)
    {
        Measurand::EnergyActiveImportRegister => Reading::Energy(match name.unwrap_or("Wh") {
            "Wh" => raw,
            "kWh" => raw * 1000.0,
            _ => return None,
        }),
        Measurand::PowerActiveImport => Reading::Power(match name.unwrap_or("W") {
            "W" => raw,
            "kW" => raw * 1000.0,
            _ => return None,
        }),
        _ => return None,
    };
    let value = match reading {
        Reading::Energy(value) | Reading::Power(value) => value,
    };
    value.is_finite().then_some(reading)
}

/// `value * 10^multiplier`; divides for a negative multiplier to keep decimals exact.
fn scale(value: f64, multiplier: i32) -> f64 {
    if multiplier >= 0 {
        value * 10f64.powi(multiplier)
    } else {
        multiplier
            .checked_neg()
            .map_or(f64::NAN, |exponent| value / 10f64.powi(exponent))
    }
}

/// `value` as a whole number, `None` outside the `i64` range.
#[allow(clippy::cast_possible_truncation)]
fn rounded(value: f64) -> Option<i64> {
    (value.abs() < 9.0e18).then(|| value.round() as i64)
}

/// Sets `slot` from `value` when `value` is present and either the event is `latest` or
/// the slot is still empty. An absent `value` never clears the slot.
fn merge<T>(slot: &mut Option<T>, value: Option<T>, latest: bool) {
    if let Some(value) = value
        && (latest || slot.is_none())
    {
        *slot = Some(value);
    }
}

/// Keeps the newest event that actually supplied this field.
fn merge_by_seq<T>(slot: &mut Option<T>, value: Option<T>, seq: &mut Option<i32>, incoming: i32) {
    if let Some(value) = value
        && seq.is_none_or(|current| incoming > current)
    {
        *slot = Some(value);
        *seq = Some(incoming);
    }
}

/// An id of 1 or more; `0` and negative ids are not addressable EVSEs or connectors.
fn positive(id: i32) -> Option<u32> {
    u32::try_from(id).ok().filter(|&id| id >= 1)
}

/// Cuts `text` to at most `max` characters.
fn truncate(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        text.chars().take(max).collect()
    }
}

fn legacy_registration(status: RegistrationStatus) -> LegacyRegistrationStatus {
    match status {
        RegistrationStatus::Accepted => LegacyRegistrationStatus::Accepted,
        RegistrationStatus::Pending => LegacyRegistrationStatus::Pending,
        RegistrationStatus::Rejected => LegacyRegistrationStatus::Rejected,
    }
}

type ConnectorEvent = (u32, u32, ConnectorStatus, DateTime<Utc>);

/// A `NotifyEvent` entry that reports a connector state
/// (`Connector.AvailabilityState`, trigger `Delta`): EVSE, connector, status, event time.
fn connector_event(event: &Value) -> Option<ConnectorEvent> {
    let component = event.get("component")?;
    if component.get("name")?.as_str()? != "Connector"
        || event.get("variable")?.get("name")?.as_str()? != "AvailabilityState"
        || event.get("trigger")?.as_str()? != "Delta"
    {
        return None;
    }
    let location = component.get("evse")?;
    let evse = positive(i32::try_from(location.get("id")?.as_i64()?).ok()?)?;
    let connector = positive(i32::try_from(location.get("connectorId")?.as_i64()?).ok()?)?;
    let value = event.get("actualValue")?.as_str()?;
    let status = ConnectorStatus::ALL
        .iter()
        .find(|status| status.as_str() == value)
        .copied()?;
    let timestamp = DateTime::parse_from_rfc3339(event.get("timestamp")?.as_str()?)
        .ok()?
        .with_timezone(&Utc);
    Some((evse, connector, status, timestamp))
}

pub(crate) struct TransactionCall {
    request: TransactionEventRequest,
    id_token_status: Option<AuthorizationStatus>,
    tariff_id: Option<String>,
    transaction_limit: Option<TxLimit>,
    cost: Option<TxCost>,
}

fn transaction_limit(value: &Value) -> Option<TxLimit> {
    let limit = value.as_object()?;
    Some(TxLimit {
        max_cost: limit.get("maxCost").and_then(Value::as_f64),
        max_energy: limit.get("maxEnergy").and_then(Value::as_f64),
        max_time: limit.get("maxTime").and_then(json_integer),
        max_soc: limit.get("maxSoC").and_then(json_integer),
    })
}

/// A JSON number that is an integer by value: `900` and `900.0` both count.
fn json_integer(value: &Value) -> Option<i64> {
    // Every integer up to 2^53 is exact in an f64.
    const LIMIT: f64 = 9_007_199_254_740_992.0;
    if let Some(int) = value.as_i64() {
        return Some(int);
    }
    let float = value.as_f64()?;
    if !float.is_finite() || float.fract() != 0.0 || float.abs() > LIMIT {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(float as i64)
}

fn transaction_cost(value: &Value) -> Option<TxCost> {
    let cost = value.get("totalCost")?;
    let currency = cost.get("currency")?.as_str()?;
    let total = cost.get("total")?.as_object()?;
    Some(TxCost {
        currency: truncate(currency.to_owned(), MAX_CURRENCY_LEN),
        total_excl_tax: total.get("exclTax").and_then(Value::as_f64),
        total_incl_tax: total.get("inclTax").and_then(Value::as_f64),
    })
}

pub(crate) enum DecodedCall201 {
    Boot(
        Box<BootNotificationRequest>,
        Option<(RegistrationStatus, i32)>,
    ),
    Heartbeat,
    Status(StatusNotificationRequest),
    NotifyEvent(Vec<ConnectorEvent>),
    Transaction(Box<TransactionCall>),
    PriorityCharging {
        id: String,
        activated: bool,
    },
    Meter(MeterValuesRequest),
    SecurityEvent(SecurityEventNotificationRequest),
    NotifyReport(report::Part),
    SignCertificate(SignRequest),
    /// The charging needs of an ISO 15118 EV (see [`crate::state_needs`]).
    EvChargingNeeds(Box<crate::state_needs::NeedsCall>),
    /// OCPP 2.1 payment, DER, event stream and battery swap reports (see [`crate::state21`]).
    V21(Box<crate::state21::Call21>),
}

impl DecodedCall201 {
    pub(crate) fn decode(
        protocol: Protocol,
        action: &str,
        request: &Value,
        response: &Value,
    ) -> Option<Self> {
        Some(match action {
            "BootNotification" => {
                let req = decode_payload(request)?;
                let registration = decode_payload::<BootNotificationResponse>(response)
                    .map(|res| (res.status, res.interval));
                Self::Boot(Box::new(req), registration)
            }
            "Heartbeat" => Self::Heartbeat,
            "StatusNotification" => Self::Status(decode_payload(request)?),
            "NotifyEvent" => {
                #[cfg(test)]
                crate::server::count_locked_bytes(|| request.to_string().len());
                let events = request.get("eventData")?.as_array()?;
                Self::NotifyEvent(events.iter().filter_map(connector_event).collect())
            }
            "TransactionEvent" => {
                let req = decode_payload(request)?;
                let id_token_status = decode_payload::<TransactionEventResponse>(response)
                    .and_then(|res| res.id_token_info)
                    .map(|info| info.status);
                let mut call = TransactionCall {
                    request: req,
                    id_token_status,
                    tariff_id: None,
                    transaction_limit: None,
                    cost: None,
                };
                if protocol == Protocol::V21 {
                    if let Some(info) = request.get("transactionInfo") {
                        call.tariff_id = info
                            .get("tariffId")
                            .and_then(Value::as_str)
                            .map(|id| truncate(id.to_owned(), MAX_TARIFF_ID_LEN));
                        call.transaction_limit =
                            info.get("transactionLimit").and_then(transaction_limit);
                    }
                    call.cost = request.get("costDetails").and_then(transaction_cost);
                }
                Self::Transaction(Box::new(call))
            }
            "NotifyPriorityCharging" if protocol == Protocol::V21 => {
                let id = request.get("transactionId")?.as_str()?;
                if id.is_empty()
                    || id.chars().take(MAX_TRANSACTION_ID_LEN + 1).count() > MAX_TRANSACTION_ID_LEN
                {
                    return None;
                }
                Self::PriorityCharging {
                    id: id.to_owned(),
                    activated: request.get("activated")?.as_bool()?,
                }
            }
            "MeterValues" => Self::Meter(decode_payload(request)?),
            "SecurityEventNotification" => Self::SecurityEvent(decode_payload(request)?),
            "NotifyReport" => {
                let req: NotifyReportRequest = decode_payload(request)?;
                Self::NotifyReport(report::Part::read(&req))
            }
            "SignCertificate" => {
                #[cfg(test)]
                crate::server::count_locked_bytes(|| request.to_string().len());
                Self::SignCertificate(SignRequest::decode(protocol, request)?)
            }
            "NotifyEVChargingNeeds" => Self::EvChargingNeeds(Box::new(
                crate::state_needs::NeedsCall::decode(protocol, request, response)?,
            )),
            "NotifySettlement"
            | "VatNumberValidation"
            | "NotifyDERAlarm"
            | "NotifyDERStartStop"
            | "OpenPeriodicEventStream"
            | "ClosePeriodicEventStream"
            | "BatterySwap"
                if protocol == Protocol::V21 =>
            {
                Self::V21(Box::new(crate::state21::Call21::decode(
                    action, request, response,
                )?))
            }
            _ => return None,
        })
    }
}

impl StationState {
    #[cfg(test)]
    pub(crate) fn apply_v2(
        &mut self,
        protocol: Protocol,
        action: &str,
        request: &Value,
        response: &Value,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        if !matches!(protocol, Protocol::V201 | Protocol::V21) {
            return false;
        }
        DecodedCall201::decode(protocol, action, request, response)
            .is_some_and(|call| self.apply_decoded_v2(protocol, call, now, history_cap))
    }

    /// Folds an answered 2.0.1 or 2.1 CALL into the state. Heartbeats and updates that
    /// only bump counters do not count as changes.
    pub(crate) fn apply_decoded_v2(
        &mut self,
        protocol: Protocol,
        call: DecodedCall201,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        let changed = self.fold_v2(protocol, call, now, history_cap);
        // The section is created lazily under 2.0.1's name; a session never changes protocol
        // under a kept state (the state is reset first), so naming it here is enough.
        if let Some(v2) = self.v2.as_deref_mut()
            && v2.protocol != protocol.token()
        {
            protocol.token().clone_into(&mut v2.protocol);
        }
        changed
    }

    fn fold_v2(
        &mut self,
        protocol: Protocol,
        call: DecodedCall201,
        now: DateTime<Utc>,
        history_cap: usize,
    ) -> bool {
        match call {
            DecodedCall201::Boot(req, res) => self.v2_boot(*req, res, now),
            DecodedCall201::Heartbeat => {
                // Recorded silently, as in 1.6: heartbeats come constantly.
                self.last_heartbeat_at = Some(now);
                false
            }
            DecodedCall201::Status(req) => self.v2_status(&req, now),
            DecodedCall201::NotifyEvent(events) => self.v2_notify_event(events, now),
            DecodedCall201::Transaction(call) => {
                self.v2_transaction_event(protocol, *call, history_cap)
            }
            DecodedCall201::PriorityCharging { id, activated } => {
                let Some(tx) = self
                    .v2
                    .as_deref_mut()
                    .and_then(|v2| v2.transactions.iter_mut().find(|tx| tx.id == id))
                else {
                    // The transaction is not known yet: keep the newest notice for it.
                    self.pending_priority.retain(|(pending, _)| *pending != id);
                    if self.pending_priority.len() >= MAX_PENDING_PRIORITY {
                        self.pending_priority.pop_front();
                    }
                    self.pending_priority.push_back((id, activated));
                    return false;
                };
                let changed = tx.priority_charging != activated;
                tx.priority_charging = activated;
                changed
            }
            DecodedCall201::Meter(req) => self.v2_meter_values(&req),
            DecodedCall201::SecurityEvent(req) => self.v2_security_event(req, now),
            DecodedCall201::NotifyReport(part) => {
                let superseded = std::mem::take(&mut self.report_superseded);
                let v2 = self.v2_mut();
                v2.counters.notify_reports += 1;
                part.fold(&mut v2.last_report, now, superseded);
                true
            }
            DecodedCall201::SignCertificate(request) => {
                self.certificate_request = Some(CertificateRequest::from_request(request, now));
                true
            }
            DecodedCall201::EvChargingNeeds(call) => self.v2_mut().fold_needs(*call, now),
            DecodedCall201::V21(call) => self.v2_mut().v21.fold(*call, now),
        }
    }

    /// Folds a 2.x `GetInstalledCertificateIds` answer into `installed_certificates`, keyed by
    /// certificate type: every requested type (every type of the protocol when the request
    /// named none) gets an entry, `NotFound` with no hashes when the answer lists none of it.
    /// A `V2GCertificateChain` lists its leaf first, then the sub-CA certificates. Unknown type
    /// names are skipped, so the keys stay bounded.
    pub(crate) fn v2_installed_certificates(
        &mut self,
        protocol: Protocol,
        request: &Value,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Option<()> {
        let request = InstalledIdsRequest2::deserialize(request).ok()?;
        let response = InstalledIdsResponse2::deserialize(response).ok()?;
        let requested: Vec<&str> = match &request.certificate_type {
            Some(kinds) => kinds
                .iter()
                .filter_map(|kind| known_certificate_type(kind))
                .collect(),
            None => CERTIFICATE_ID_TYPES_21
                .iter()
                .copied()
                .filter(|kind| *kind != "OEMRootCertificate" || protocol == Protocol::V21)
                .collect(),
        };
        let mut found: BTreeMap<&'static str, InstalledCertificates> = requested
            .iter()
            .map(|kind| {
                let entry = InstalledCertificates {
                    status: GetInstalledCertificateStatus::NotFound,
                    certificates: Vec::new(),
                    total: 0,
                    at: now,
                };
                (*kind, entry)
            })
            .collect();
        if response.status == GetInstalledCertificateStatus::Accepted {
            for chain in response.certificate_hash_data_chain.unwrap_or_default() {
                let Some(kind) = known_certificate_type(&chain.certificate_type) else {
                    continue;
                };
                let entry = found.entry(kind).or_insert_with(|| InstalledCertificates {
                    status: GetInstalledCertificateStatus::NotFound,
                    certificates: Vec::new(),
                    total: 0,
                    at: now,
                });
                entry.status = GetInstalledCertificateStatus::Accepted;
                let hashes = std::iter::once(chain.certificate_hash_data)
                    .chain(chain.child_certificate_hash_data.unwrap_or_default());
                for hash in hashes {
                    entry.total += 1;
                    if entry.certificates.len() < MAX_INSTALLED_CERTIFICATES {
                        entry.certificates.push(cut_hash(hash));
                    }
                }
            }
        }
        if request.certificate_type.is_none() {
            self.installed_certificates.clear();
        }
        for (kind, entry) in found {
            self.installed_certificates.insert(kind.to_owned(), entry);
        }
        Some(())
    }

    fn v2_mut(&mut self) -> &mut StationState2 {
        self.v2
            .get_or_insert_with(|| Box::new(StationState2::new(Protocol::V201)))
    }

    fn v2_boot(
        &mut self,
        req: BootNotificationRequest,
        registration: Option<(RegistrationStatus, i32)>,
        now: DateTime<Utc>,
    ) -> bool {
        let station = req.charging_station;
        let text = |value: Option<String>, max: usize| value.map(|text| truncate(text, max));
        let (iccid, imsi) = station
            .modem
            .map_or((None, None), |modem| (modem.iccid, modem.imsi));
        self.boot = Some(BootInfo {
            vendor: truncate(station.vendor_name, MAX_VENDOR_NAME_LEN),
            model: truncate(station.model, MAX_MODEL_LEN),
            charge_point_serial_number: text(station.serial_number, MAX_SERIAL_NUMBER_LEN),
            charge_box_serial_number: None,
            firmware_version: text(station.firmware_version, MAX_FIRMWARE_VERSION_LEN),
            iccid: text(iccid, MAX_MODEM_ID_LEN),
            imsi: text(imsi, MAX_MODEM_ID_LEN),
            meter_type: None,
            meter_serial_number: None,
            booted_at: now,
            registration: registration.map(|(status, _)| legacy_registration(status)),
            interval: registration.map(|(_, interval)| interval),
        });
        self.v2_mut().boot_reason = Some(req.reason);
        true
    }

    fn v2_status(&mut self, req: &StatusNotificationRequest, now: DateTime<Utc>) -> bool {
        let (Some(evse), Some(connector)) = (positive(req.evse_id), positive(req.connector_id))
        else {
            return false;
        };
        self.v2_mut()
            .set_connector(evse, connector, req.connector_status, req.timestamp, now)
    }

    /// A station may report a connector's state as a `NotifyEvent` on
    /// `Connector.AvailabilityState` instead of a `StatusNotification`. Only that event is
    /// folded; nothing else of the message is kept.
    fn v2_notify_event(&mut self, events: Vec<ConnectorEvent>, now: DateTime<Utc>) -> bool {
        let mut changed = false;
        for (evse, connector, status, timestamp) in events {
            changed |= self
                .v2_mut()
                .set_connector(evse, connector, status, timestamp, now);
        }
        changed
    }

    fn v2_transaction_event(
        &mut self,
        protocol: Protocol,
        call: TransactionCall,
        history_cap: usize,
    ) -> bool {
        let id_len = call.request.transaction_info.transaction_id.chars().count();
        if id_len == 0 || id_len > MAX_TRANSACTION_ID_LEN {
            self.v2_mut().counters.rejected_events += 1;
            return false;
        }
        let max_token_len = if protocol == Protocol::V21 {
            MAX_ID_TOKEN_LEN_V21
        } else {
            MAX_ID_TOKEN_LEN
        };
        let id = call.request.transaction_info.transaction_id.clone();
        let known = self
            .v2
            .as_deref()
            .is_some_and(|v2| v2.transactions.iter().any(|tx| tx.id == id));
        let changed = self
            .v2_mut()
            .fold_transaction_event(call, history_cap, max_token_len);
        if !known
            && let Some(position) = self.pending_priority.iter().position(|(p, _)| *p == id)
            && let Some((_, activated)) = self.pending_priority.remove(position)
            && let Some(tx) = self
                .v2
                .as_deref_mut()
                .and_then(|v2| v2.transactions.iter_mut().find(|tx| tx.id == id))
        {
            tx.priority_charging = activated;
        }
        changed
    }

    /// `MeterValues` outside a transaction: latest energy and power per EVSE.
    fn v2_meter_values(&mut self, req: &MeterValuesRequest) -> bool {
        let Ok(evse) = u32::try_from(req.evse_id) else {
            return false;
        };
        let v2 = self.v2_mut();
        v2.counters.meter_values += 1;
        let mut changed = false;
        for meter in &req.meter_value {
            let readings = Readings::from_meter(meter);
            if readings.energy_wh.is_none() && readings.power_w.is_none() {
                continue;
            }
            if !v2.meters.contains_key(&evse) && v2.meters.len() >= MAX_METER_EVSES {
                break;
            }
            let stored = v2.meters.entry(evse).or_default();
            if stored
                .last_meter_at
                .is_some_and(|last| meter.timestamp < last)
            {
                continue;
            }
            merge(&mut stored.energy_wh, readings.energy_wh, true);
            merge(&mut stored.power_w, readings.power_w, true);
            stored.last_meter_at = Some(meter.timestamp);
            changed = true;
        }
        changed
    }

    fn v2_security_event(
        &mut self,
        req: SecurityEventNotificationRequest,
        now: DateTime<Utc>,
    ) -> bool {
        self.security_events.push_back(SecurityEventRecord {
            event_type: truncate(req.kind, MAX_EVENT_TYPE_LEN),
            timestamp: req.timestamp,
            tech_info: req.tech_info.map(|text| truncate(text, MAX_TECH_INFO_LEN)),
            received_at: now,
        });
        while self.security_events.len() > MAX_SECURITY_EVENTS {
            self.security_events.pop_front();
        }
        self.security_events_total += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::state::TransactionRecord;

    /// The clock the fold sees.
    fn now() -> DateTime<Utc> {
        "2026-01-01T00:00:00Z".parse().unwrap()
    }

    /// An event timestamp `sec` seconds into the test day.
    fn at(sec: u32) -> String {
        format!(
            "2026-01-01T{:02}:{:02}:{:02}.000Z",
            sec / 3600,
            sec / 60 % 60,
            sec % 60
        )
    }

    fn time(sec: u32) -> DateTime<Utc> {
        at(sec).parse().unwrap()
    }

    fn fold_with(
        state: &mut StationState,
        action: &str,
        request: &Value,
        response: &Value,
        history_cap: usize,
    ) -> bool {
        state.apply_v2(
            Protocol::V201,
            action,
            request,
            response,
            now(),
            history_cap,
        )
    }

    fn fold(state: &mut StationState, action: &str, request: &Value) -> bool {
        fold_with(state, action, request, &json!({}), 100)
    }

    /// Recursively overlays `patch` on `target`.
    fn overlay(target: &mut Value, patch: &Value) {
        match (target, patch) {
            (Value::Object(target), Value::Object(patch)) => {
                for (key, value) in patch {
                    overlay(target.entry(key.clone()).or_insert(Value::Null), value);
                }
            }
            (target, patch) => *target = patch.clone(),
        }
    }

    /// A `TransactionEvent` of transaction `tx-1`; `patch` overlays extra fields.
    fn event(kind: &str, seq: i32, sec: u32, patch: &Value) -> Value {
        event_for("tx-1", kind, seq, sec, patch)
    }

    fn event_for(id: &str, kind: &str, seq: i32, sec: u32, patch: &Value) -> Value {
        let mut value = json!({
            "eventType": kind,
            "timestamp": at(sec),
            "triggerReason": "Authorized",
            "seqNo": seq,
            "transactionInfo": {"transactionId": id}
        });
        overlay(&mut value, patch);
        value
    }

    fn send(state: &mut StationState, request: &Value) -> bool {
        fold(state, "TransactionEvent", request)
    }

    fn energy(sec: u32, value: &Value) -> Value {
        json!({"meterValue": [{"timestamp": at(sec), "sampledValue": [{"value": value}]}]})
    }

    fn first_tx(state: &StationState) -> &Tx2Record {
        state.v2.as_ref().unwrap().transactions.first().unwrap()
    }

    fn v2(state: &StationState) -> &StationState2 {
        state.v2.as_ref().unwrap()
    }

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.unwrap();
        assert!(
            (actual - expected).abs() < 1e-6,
            "{actual} is not {expected}"
        );
    }

    // ---- 1.6 stays as it was ----

    /// A 1.6 station folded through the 1.6 code, with fixed clocks.
    fn legacy_state() -> StationState {
        let now = now();
        let mut state = StationState::default();
        let boot = json!({"chargePointVendor": "Acme", "chargePointModel": "C1",
            "chargePointSerialNumber": "SN-1", "firmwareVersion": "1.0"});
        let boot_res = json!({"status": "Accepted", "currentTime": "2026-01-01T00:00:00.000Z",
            "interval": 300});
        state.apply("BootNotification", &boot, &boot_res, now, 5);
        let status = json!({"connectorId": 1, "errorCode": "NoError", "status": "Charging",
            "timestamp": "2026-01-01T00:00:01.000Z"});
        state.apply("StatusNotification", &status, &json!({}), now, 5);
        for (id, tag, connector) in [(7, "TAG-A", 1), (8, "TAG-B", 2)] {
            let start = json!({"connectorId": connector, "idTag": tag, "meterStart": 10,
                "timestamp": "2026-01-01T00:00:02.000Z"});
            let res = json!({"transactionId": id, "idTagInfo": {"status": "Accepted"}});
            state.apply("StartTransaction", &start, &res, now, 5);
        }
        let stop = json!({"transactionId": 8, "meterStop": 99,
            "timestamp": "2026-01-01T01:00:00.000Z", "reason": "Remote"});
        state.apply("StopTransaction", &stop, &json!({}), now, 5);
        let meter = json!({"connectorId": 1, "transactionId": 7, "meterValue": [{
            "timestamp": "2026-01-01T00:10:00.000Z",
            "sampledValue": [{"value": "1.5", "unit": "kWh"},
                {"value": "7000", "measurand": "Power.Active.Import", "unit": "W"}]}]});
        state.apply("MeterValues", &meter, &json!({}), now, 5);
        let sec = json!({"type": "SettingSystemTime", "timestamp": "2026-01-01T00:00:03.000Z",
            "techInfo": "x"});
        state.apply("SecurityEventNotification", &sec, &json!({}), now, 5);
        state.apply("Heartbeat", &json!({}), &json!({}), now, 5);
        state
    }

    #[test]
    fn legacy_state_json_is_unchanged() {
        // Captured from the 1.6 code before the 2.0.1 side state existed; 0.9 added
        // `inferred_stop` to the transactions.
        const GOLDEN: &str = r#"{"boot":{"vendor":"Acme","model":"C1","charge_point_serial_number":"SN-1","charge_box_serial_number":null,"firmware_version":"1.0","iccid":null,"imsi":null,"meter_type":null,"meter_serial_number":null,"booted_at":"2026-01-01T00:00:00Z","registration":"Accepted","interval":300},"connectors":{"1":{"status":"Charging","error_code":"NoError","info":null,"vendor_id":null,"vendor_error_code":null,"timestamp":"2026-01-01T00:00:01Z","received_at":"2026-01-01T00:00:00Z"}},"transactions":[{"id":7,"connector":1,"id_tag":"TAG-A","id_tag_status":"Accepted","meter_start":10,"started_at":"2026-01-01T00:00:02Z","status":"active","meter_stop":null,"stopped_at":null,"stop_reason":null,"energy_wh":1500.0,"power_w":7000.0,"last_meter_at":"2026-01-01T00:10:00Z","inferred_stop":null},{"id":8,"connector":2,"id_tag":"TAG-B","id_tag_status":"Accepted","meter_start":10,"started_at":"2026-01-01T00:00:02Z","status":"stopped","meter_stop":99,"stopped_at":"2026-01-01T01:00:00Z","stop_reason":"Remote","energy_wh":null,"power_w":null,"last_meter_at":null,"inferred_stop":null}],"last_heartbeat_at":"2026-01-01T00:00:00Z","diagnostics_status":null,"firmware_status":null,"failed_calls":0,"unknown_stops":0,"security_events":[{"event_type":"SettingSystemTime","timestamp":"2026-01-01T00:00:03Z","tech_info":"x","received_at":"2026-01-01T00:00:00Z"}],"security_events_total":1,"log_status":null,"signed_firmware_status":null,"certificate_request":null,"installed_certificates":{}}"#;
        let state = legacy_state();
        assert!(state.v2.is_none());
        // The only addition is the 2.0.1 section, an explicit null on a 1.6 station.
        let expected = format!("{},\"v2\":null}}", GOLDEN.strip_suffix('}').unwrap());
        assert_eq!(serde_json::to_string(&state).unwrap(), expected);
    }

    #[test]
    fn legacy_row_json_adds_defaults_to_the_old_record() {
        const OLD_ACTIVE: &str = r#"{"id":7,"connector":1,"id_tag":"TAG-A","id_tag_status":"Accepted","meter_start":10,"started_at":"2026-01-01T00:00:02Z","status":"active","meter_stop":null,"stopped_at":null,"stop_reason":null,"energy_wh":1500.0,"power_w":7000.0,"last_meter_at":"2026-01-01T00:10:00Z"}"#;
        const OLD_STOPPED: &str = r#"{"id":8,"connector":2,"id_tag":"TAG-B","id_tag_status":"Accepted","meter_start":10,"started_at":"2026-01-01T00:00:02Z","status":"stopped","meter_stop":99,"stopped_at":"2026-01-01T01:00:00Z","stop_reason":"Remote","energy_wh":null,"power_w":null,"last_meter_at":null}"#;
        let state = legacy_state();
        for (record, old) in state.transactions.iter().zip([OLD_ACTIVE, OLD_STOPPED]) {
            let old = old.strip_suffix('}').unwrap();
            assert_eq!(
                serde_json::to_string(record).unwrap(),
                format!("{old},\"inferred_stop\":null}}")
            );
            let row = serde_json::to_string(&TransactionRow::from(record)).unwrap();
            let expected = format!(
                "{old},\"evse\":null,\"tariff_id\":null,\"transaction_limit\":null,\"cost\":null,\"priority_charging\":false,\"inferred_stop\":null}}"
            );
            assert_eq!(row, expected);
        }
        let rows = state.transaction_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, TransactionId::Number(7));
    }

    #[test]
    fn legacy_accessors_map_the_1_6_vectors() {
        let state = legacy_state();
        assert_eq!(state.vendor_model(), Some(("Acme", "C1")));
        assert_eq!(
            state.connector_statuses(),
            BTreeMap::from([("1".to_owned(), "Charging".to_owned())])
        );
        assert_eq!(
            state.active_transactions(),
            [ActiveTransaction {
                id: TransactionId::Number(7),
                connector: Some(1),
                evse: None,
            }]
        );
        assert_eq!(state.active_transaction_count(), 1);
        assert_eq!(TransactionId::Number(7).to_string(), "7");
        assert_eq!(
            serde_json::to_string(&TransactionId::Text("a-1".into())).unwrap(),
            r#""a-1""#
        );
        assert_eq!(
            serde_json::to_string(&TransactionId::Number(7)).unwrap(),
            "7"
        );
        let record: &TransactionRecord = &state.transactions[0];
        assert_eq!(
            TransactionRow::from(record).id_tag.as_deref(),
            Some("TAG-A")
        );
    }

    #[test]
    fn ocpp_1_6_folds_nothing_as_2_x() {
        let mut state = StationState::default();
        let req = json!({"timestamp": at(0), "connectorStatus": "Available",
            "evseId": 1, "connectorId": 1});
        assert!(!state.apply_v2(
            Protocol::V16,
            "StatusNotification",
            &req,
            &json!({}),
            now(),
            5
        ));
        assert_eq!(state, StationState::default());
    }

    #[test]
    fn a_2_1_station_is_folded_under_its_own_protocol_name() {
        let mut state = StationState::default();
        let req = json!({"timestamp": at(0), "connectorStatus": "Available",
            "evseId": 1, "connectorId": 1});
        assert!(state.apply_v2(
            Protocol::V21,
            "StatusNotification",
            &req,
            &json!({}),
            now(),
            5
        ));
        let v2 = state.v2.as_deref().expect("v2 section");
        assert_eq!(v2.protocol, "ocpp2.1");
        assert_eq!(v2.evses[&1].connectors.len(), 1);
    }

    #[test]
    fn invalid_payloads_change_nothing() {
        let mut state = StationState::default();
        for action in [
            "BootNotification",
            "StatusNotification",
            "TransactionEvent",
            "MeterValues",
            "SecurityEventNotification",
            "NotifyReport",
            "NotifyEvent",
            "Unknown",
        ] {
            assert!(!fold(&mut state, action, &json!({"x": 1})), "{action}");
        }
        assert_eq!(state, StationState::default());
    }

    // ---- shared fields ----

    #[test]
    fn boot_fills_the_shared_fields() {
        let mut state = StationState::default();
        let req = json!({
            "reason": "PowerUp",
            "chargingStation": {
                "vendorName": "V".repeat(60), "model": "M".repeat(30),
                "serialNumber": "SN-9", "firmwareVersion": "2.1",
                "modem": {"iccid": "8931", "imsi": "2620"}
            }
        });
        let res = json!({"currentTime": at(0), "interval": 120, "status": "Pending"});
        assert!(fold_with(&mut state, "BootNotification", &req, &res, 5));
        let boot = state.boot.as_ref().unwrap();
        assert_eq!(boot.vendor.len(), MAX_VENDOR_NAME_LEN);
        assert_eq!(boot.model.len(), MAX_MODEL_LEN);
        assert_eq!(boot.charge_point_serial_number.as_deref(), Some("SN-9"));
        assert_eq!(boot.firmware_version.as_deref(), Some("2.1"));
        assert_eq!(boot.iccid.as_deref(), Some("8931"));
        assert_eq!(boot.imsi.as_deref(), Some("2620"));
        assert_eq!(boot.registration, Some(LegacyRegistrationStatus::Pending));
        assert_eq!(boot.interval, Some(120));
        assert_eq!(boot.booted_at, now());
        assert_eq!(v2(&state).boot_reason, Some(BootReason::PowerUp));
        assert_eq!(v2(&state).protocol, "ocpp2.0.1");
        assert_eq!(
            state.vendor_model().map(|(vendor, _)| vendor.len()),
            Some(50)
        );

        // An answer that is not a valid BootNotification.conf leaves the registration open.
        let min =
            json!({"reason": "Watchdog", "chargingStation": {"vendorName": "V", "model": "M"}});
        assert!(fold(&mut state, "BootNotification", &min));
        let boot = state.boot.as_ref().unwrap();
        assert_eq!(boot.registration, None);
        assert_eq!(boot.interval, None);
        assert_eq!(boot.charge_point_serial_number, None);
        assert_eq!(boot.iccid, None);
    }

    #[test]
    fn heartbeat_is_recorded_silently() {
        let mut state = StationState::default();
        assert!(!fold(&mut state, "Heartbeat", &json!({})));
        assert_eq!(state.last_heartbeat_at, Some(now()));
        assert!(state.v2.is_none());
    }

    #[test]
    fn security_events_are_shared_bounded_and_cut() {
        let mut state = StationState::default();
        for n in 0..(MAX_SECURITY_EVENTS + 5) {
            let req =
                json!({"type": "X".repeat(80), "timestamp": at(0), "techInfo": n.to_string()});
            assert!(fold(&mut state, "SecurityEventNotification", &req));
        }
        assert_eq!(state.security_events.len(), MAX_SECURITY_EVENTS);
        assert_eq!(
            state.security_events_total,
            (MAX_SECURITY_EVENTS + 5) as u64
        );
        assert_eq!(
            state.security_events[0].event_type.len(),
            MAX_EVENT_TYPE_LEN
        );
        assert_eq!(state.security_events[0].tech_info.as_deref(), Some("5"));
        let long = json!({"type": "T", "timestamp": at(0), "techInfo": "i".repeat(300)});
        assert!(fold(&mut state, "SecurityEventNotification", &long));
        assert_eq!(
            state
                .security_events
                .back()
                .unwrap()
                .tech_info
                .as_ref()
                .map(String::len),
            Some(MAX_TECH_INFO_LEN)
        );
        assert!(state.v2.is_none());
    }

    #[test]
    fn sign_certificate_is_shared_with_type_and_request_id() {
        let mut state = StationState::default();
        let req = json!({"csr": "C".repeat(6000), "certificateType": "V2GCertificate",
            "requestId": 7});
        assert!(fold(&mut state, "SignCertificate", &req));
        let request = state.certificate_request.clone().unwrap();
        // The 2.x CSR limit is the 1.6 one, 5500 characters.
        assert_eq!(
            request.csr.len(),
            kirby_ocpp_core::ocpp::messages::MAX_CERTIFICATE_LEN
        );
        assert_eq!(request.certificate_type.as_deref(), Some("V2GCertificate"));
        // 2.0.1 has no requestId.
        assert_eq!(request.request_id, None);
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"csr": request.csr, "received_at": "2026-01-01T00:00:00Z",
                "certificate_type": "V2GCertificate", "request_id": null})
        );
        assert!(state.apply_v2(
            Protocol::V21,
            "SignCertificate",
            &json!({"csr": "C", "requestId": 7}),
            &json!({"status": "Accepted"}),
            now(),
            100
        ));
        let request = state.certificate_request.clone().unwrap();
        assert_eq!(request.request_id, Some(7));
        assert_eq!(request.certificate_type, None);
        // A payload that does not decode changes nothing.
        assert!(!fold(&mut state, "SignCertificate", &json!({"csr": 1})));
        assert_eq!(state.certificate_request, Some(request));
        assert!(state.v2.is_none());
    }

    fn hash(serial: &str) -> Value {
        json!({"hashAlgorithm": "SHA256", "issuerNameHash": "a1", "issuerKeyHash": "b2",
            "serialNumber": serial})
    }

    #[test]
    fn installed_certificate_ids_fold_by_type() {
        let mut state = StationState::default();
        let answer = json!({"status": "Accepted", "certificateHashDataChain": [
            {"certificateType": "CSMSRootCertificate", "certificateHashData": hash("01")},
            {"certificateType": "V2GCertificateChain", "certificateHashData": hash("02"),
                "childCertificateHashData": [hash("03"), hash("04")]},
            {"certificateType": "NoSuchType", "certificateHashData": hash("05")},
        ]});
        assert!(state.apply_result(
            Protocol::V201,
            "GetInstalledCertificateIds",
            &json!({}),
            &answer,
            now()
        ));
        let keys: Vec<&str> = state
            .installed_certificates
            .keys()
            .map(String::as_str)
            .collect();
        // Every 2.0.1 type, without the 2.1-only OEM root; the unknown type is skipped.
        assert_eq!(
            keys,
            [
                "CSMSRootCertificate",
                "MORootCertificate",
                "ManufacturerRootCertificate",
                "V2GCertificateChain",
                "V2GRootCertificate"
            ]
        );
        let chain = &state.installed_certificates["V2GCertificateChain"];
        assert_eq!(chain.status, GetInstalledCertificateStatus::Accepted);
        let serials: Vec<&str> = chain
            .certificates
            .iter()
            .map(|h| h.serial_number.as_str())
            .collect();
        assert_eq!(serials, ["02", "03", "04"]);
        assert_eq!(chain.total, 3);
        let mo = &state.installed_certificates["MORootCertificate"];
        assert_eq!(mo.status, GetInstalledCertificateStatus::NotFound);
        assert_eq!(mo.certificates.len(), 0);

        // A filtered request replaces only the types it names.
        assert!(state.apply_result(
            Protocol::V201,
            "GetInstalledCertificateIds",
            &json!({"certificateType": ["CSMSRootCertificate"]}),
            &json!({"status": "NotFound"}),
            now()
        ));
        assert_eq!(
            state.installed_certificates["CSMSRootCertificate"].status,
            GetInstalledCertificateStatus::NotFound
        );
        assert_eq!(state.installed_certificates["V2GCertificateChain"].total, 3);

        // 2.1 adds the OEM root; a 1.6-shaped answer folds nothing on a 2.x session.
        assert!(state.apply_result(
            Protocol::V21,
            "GetInstalledCertificateIds",
            &json!({}),
            &json!({"status": "NotFound"}),
            now()
        ));
        assert_eq!(state.installed_certificates.len(), 6);
        assert!(!state.apply_result(
            Protocol::V201,
            "GetInstalledCertificateIds",
            &json!({"certificateType": "CentralSystemRootCertificate"}),
            &json!({"status": "Accepted"}),
            now()
        ));
    }

    #[test]
    fn installed_certificate_ids_are_bounded_and_cut() {
        let mut state = StationState::default();
        let mut long = hash(&"9".repeat(60));
        long["issuerNameHash"] = json!("f".repeat(200));
        let chains: Vec<Value> = (0..MAX_INSTALLED_CERTIFICATES + 3)
            .map(|_| json!({"certificateType": "CSMSRootCertificate", "certificateHashData": long}))
            .collect();
        let answer = json!({"status": "Accepted", "certificateHashDataChain": chains});
        assert!(state.apply_result(
            Protocol::V201,
            "GetInstalledCertificateIds",
            &json!({"certificateType": ["CSMSRootCertificate"]}),
            &answer,
            now()
        ));
        let roots = &state.installed_certificates["CSMSRootCertificate"];
        assert_eq!(roots.certificates.len(), MAX_INSTALLED_CERTIFICATES);
        assert_eq!(roots.total, MAX_INSTALLED_CERTIFICATES + 3);
        assert_eq!(roots.certificates[0].serial_number.len(), 40);
        assert_eq!(roots.certificates[0].issuer_name_hash.len(), 128);
        assert_eq!(state.installed_certificates.len(), 1);
    }

    #[test]
    fn notify_report_publishes_attributes_and_omits_secrets() {
        let mut state = StationState::default();
        for seq in 0..=1 {
            let req = json!({
                "requestId": 15, "seqNo": seq, "generatedAt": at(seq), "tbc": seq == 0,
                "reportData": [
                    {"component":{"name":"EVSE", "evse":{"id":seq+1,"connectorId":2}},
                     "variable":{"name":"Voltage", "instance":"AC"},
                     "variableAttribute":[{"value":"230", "mutability":"ReadOnly"},{"type":"MaxSet","value":"250"}],
                     "variableCharacteristics":{"dataType":"decimal","unit":"V","supportsMonitoring":true}},
                    {"component":{"name":"WebPaymentsCtrlr"},"variable":{"name":"sharedSECRET"},
                     "variableAttribute":[{"value":"do-not-keep"}]},
                    {"component":{"name":"Custom"},"variable":{"name":"Option"},
                     "variableAttribute":[{"value":"also-private","mutability":"WriteOnly"}]}
                ]
            });
            assert!(fold(&mut state, "NotifyReport", &req));
        }
        let value = serde_json::to_value(v2(&state)).unwrap();
        let report = &value["last_report"];
        let rows = report["rows"].as_array().expect("report rows");
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0]["evse"], 1);
        assert_eq!(rows[0]["connector"], 2);
        assert_eq!(rows[0]["unit"], "V");
        assert_eq!(rows[0]["attribute"], "Actual");
        assert_eq!(rows[1]["attribute"], "MaxSet");
        assert_eq!(rows[1]["value"], "250");
        assert_eq!(rows[2]["value"], Value::Null);
        assert_eq!(rows[3]["evse"], 2);
        assert_eq!(report["truncated"], false);
        assert_eq!(report["incomplete"], false);
        assert!(!value.to_string().contains("do-not-keep"));
        assert!(!value.to_string().contains("also-private"));
    }

    fn inventory_chunk(id: i32, seq: i32, more: bool, value: &str, count: usize) -> Value {
        let attr = json!({"value":value});
        json!({
            "requestId":id, "seqNo":seq, "generatedAt": at(0), "tbc": more,
            "reportData": [{"component":{"name":"Device"}, "variable":{"name":"Port"},
                            "variableAttribute":vec![attr;count]}]
        })
    }

    #[test]
    fn notify_report_reused_id_starts_a_new_sequence_only_after_acceptance() {
        for protocol in [Protocol::V201, Protocol::V21] {
            for action in ["GetReport", "GetBaseReport"] {
                for (id, status, restart) in [
                    (7, "Accepted", true),
                    (8, "Accepted", false),
                    (7, "Rejected", false),
                    (7, "NotSupported", false),
                    (7, "EmptyResultSet", false),
                ] {
                    let mut state = StationState::default();
                    let receive = |state: &mut StationState, seq, more, value| {
                        let part = inventory_chunk(7, seq, more, value, 1);
                        assert!(state.apply_v2(
                            protocol,
                            "NotifyReport",
                            &part,
                            &json!({}),
                            now(),
                            10
                        ));
                    };
                    receive(&mut state, 0, true, "old");
                    let previous = serde_json::to_value(&state).unwrap();
                    let mut request = json!({"requestId": id});
                    if action == "GetBaseReport" {
                        request["reportBase"] = json!("FullInventory");
                    }
                    let response = json!({"status": status});
                    assert!(!state.apply_result(protocol, action, &request, &response, now()));
                    assert_eq!(serde_json::to_value(&state).unwrap(), previous);

                    // The new report's first part may have failed validation.
                    receive(&mut state, 1, true, "one");
                    receive(&mut state, 2, false, "two");
                    let report = v2(&state).last_report.as_ref().unwrap();
                    assert_eq!(
                        report.incomplete, restart,
                        "{protocol:?} {action} {id} {status}"
                    );
                    let values: Vec<_> = report
                        .rows
                        .iter()
                        .filter_map(|row| row.value.as_deref())
                        .collect();
                    if restart {
                        assert_eq!(values, ["one", "two"]);
                    } else {
                        assert_eq!(values, ["old", "one", "two"]);
                    }
                }
            }
        }
    }

    #[test]
    fn notify_report_bounds_large_rows_and_snapshots() {
        let mut state = StationState::default();
        let value = format!("{}💡", "x".repeat(255));
        assert!(fold(
            &mut state,
            "NotifyReport",
            &inventory_chunk(5, 0, true, &value, 1)
        ));
        let first = v2(&state).last_report.clone().unwrap();
        assert!(first.truncated);
        assert_eq!(first.rows[0].value.as_ref().unwrap().len(), 255);
        assert!(std::sync::Arc::ptr_eq(
            &first.rows,
            &v2(&state).last_report.as_ref().unwrap().rows
        ));
        let next = inventory_chunk(5, 1, false, "tail", MAX_REPORT_ROWS);
        assert!(fold(&mut state, "NotifyReport", &next));
        let report = v2(&state).last_report.as_ref().unwrap();
        assert_eq!(report.rows.len(), MAX_REPORT_ROWS);
        assert!(report.truncated && !report.incomplete);
        assert_eq!(first.rows.len(), 1);
        assert_eq!(first.seq_no, 0);
        // A single oversized part is bounded before acquiring the state lock.
        let next = inventory_chunk(6, 0, false, "large", MAX_REPORT_ROWS + 1);
        assert!(fold(&mut state, "NotifyReport", &next));
        let report = v2(&state).last_report.as_ref().unwrap();
        assert!(report.truncated && !report.incomplete);
        assert_eq!(report.rows.len(), MAX_REPORT_ROWS);
        assert_eq!(report.rows[0].value.as_deref(), Some("large"));
    }

    #[test]
    fn notify_report_never_splices_unrelated_or_disordered_parts() {
        let mut state = StationState::default();
        for (request, seq, more, len, incomplete) in [
            (1, 0, true, 1, false),
            (1, 2, true, 1, true),
            (1, 3, true, 2, true),
            (1, 3, true, 1, true),
            (2, 4, true, 1, true),
            (2, 0, false, 1, false),
            (2, 1, true, 1, true),
            (2, 0, true, 1, false),
            (2, 1, false, 2, false),
            (3, i32::MAX, true, 1, true),
            (3, 1, false, 1, true),
        ] {
            let item = inventory_chunk(request, seq, more, "ok", 1);
            assert!(fold(&mut state, "NotifyReport", &item));
            let report = v2(&state).last_report.as_ref().unwrap();
            assert_eq!(report.rows.len(), len);
            assert_eq!(report.incomplete, incomplete);
            assert!(!report.truncated);
            assert_eq!(
                (report.request_id, report.seq_no, report.tbc),
                (request, seq, more)
            );
        }
    }

    #[test]
    fn notify_report_counts_but_never_keeps_a_password() {
        let mut state = StationState::default();
        let req = json!({
            "requestId": 4, "generatedAt": at(0), "seqNo": 2, "tbc": true,
            "reportData": [{
                "component": {"name": "SecurityCtrlr"},
                "variable": {"name": "BasicAuthPassword"},
                "variableAttribute": [{"type": "Actual", "value": "hunter2-secret"}],
                "variableCharacteristics": {"dataType": "string", "supportsMonitoring": false}
            }]
        });
        assert!(fold(&mut state, "NotifyReport", &req));
        assert!(fold(
            &mut state,
            "NotifyReport",
            &json!({"requestId": 4, "generatedAt": at(1), "seqNo": 3})
        ));
        assert_eq!(v2(&state).counters.notify_reports, 2);
        let last = v2(&state).last_report.as_ref().unwrap();
        assert_eq!((last.request_id, last.seq_no, last.tbc), (4, 3, false));
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("hunter2"), "{json}");
        assert!(!json.contains("BasicAuthPassword"), "{json}");
    }

    // ---- connectors ----

    fn status(evse: i32, connector: i32, status: &str, sec: u32) -> Value {
        json!({"timestamp": at(sec), "connectorStatus": status, "evseId": evse,
            "connectorId": connector})
    }

    #[test]
    fn status_notification_fills_the_connector_map() {
        let mut state = StationState::default();
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(1, 1, "Occupied", 10)
        ));
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(1, 2, "Available", 10)
        ));
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(2, 1, "Faulted", 10)
        ));
        assert_eq!(
            state.connector_statuses(),
            BTreeMap::from([
                ("1/1".to_owned(), "Occupied".to_owned()),
                ("1/2".to_owned(), "Available".to_owned()),
                ("2/1".to_owned(), "Faulted".to_owned()),
            ])
        );
        let stored = &v2(&state).evses[&1].connectors[&1];
        assert_eq!(
            (stored.status, stored.timestamp, stored.received_at),
            (ConnectorStatus::Occupied, time(10), now())
        );
    }

    #[test]
    fn status_notification_guards() {
        let mut state = StationState::default();
        for (evse, connector) in [(0, 1), (1, 0), (-1, 1), (1, -3)] {
            let req = status(evse, connector, "Available", 10);
            assert!(
                !fold(&mut state, "StatusNotification", &req),
                "{evse}/{connector}"
            );
        }
        assert!(state.v2.is_none());

        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(1, 1, "Occupied", 20)
        ));
        // An older report (queued while offline) does not regress the state; an equal
        // timestamp is accepted.
        assert!(!fold(
            &mut state,
            "StatusNotification",
            &status(1, 1, "Available", 19)
        ));
        assert_eq!(state.connector_statuses()["1/1"], "Occupied");
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(1, 1, "Reserved", 20)
        ));
        assert_eq!(state.connector_statuses()["1/1"], "Reserved");
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(1, 1, "Available", 21)
        ));
        assert_eq!(state.connector_statuses()["1/1"], "Available");
    }

    #[test]
    fn connectors_are_capped() {
        let mut state = StationState::default();
        for n in 1..=i32::try_from(MAX_CONNECTORS).unwrap() {
            assert!(fold(
                &mut state,
                "StatusNotification",
                &status(n, 1, "Available", 1)
            ));
        }
        assert!(!fold(
            &mut state,
            "StatusNotification",
            &status(5000, 1, "Available", 1)
        ));
        assert!(!fold(
            &mut state,
            "StatusNotification",
            &status(1, 2, "Available", 1)
        ));
        assert_eq!(state.connector_statuses().len(), MAX_CONNECTORS);
        // Known connectors keep updating.
        assert!(fold(
            &mut state,
            "StatusNotification",
            &status(7, 1, "Faulted", 2)
        ));
        assert_eq!(state.connector_statuses()["7/1"], "Faulted");
    }

    fn notify_event(patch: &Value) -> Value {
        let mut data = json!({
            "eventId": 1, "timestamp": at(30), "trigger": "Delta",
            "actualValue": "Occupied", "eventNotificationType": "HardWiredNotification",
            "component": {"name": "Connector", "evse": {"id": 1, "connectorId": 2}},
            "variable": {"name": "AvailabilityState"}
        });
        overlay(&mut data, patch);
        json!({"generatedAt": at(31), "seqNo": 0, "eventData": [data]})
    }

    #[test]
    fn notify_event_reports_a_connector() {
        let mut state = StationState::default();
        assert!(fold(&mut state, "NotifyEvent", &notify_event(&json!({}))));
        assert_eq!(state.connector_statuses()["1/2"], "Occupied");
        assert_eq!(v2(&state).evses[&1].connectors[&2].timestamp, time(30));

        // Older than the stored state: ignored, as for a StatusNotification.
        let older = notify_event(&json!({"timestamp": at(29), "actualValue": "Available"}));
        assert!(!fold(&mut state, "NotifyEvent", &older));
        let old_report = status(1, 2, "Available", 10);
        assert!(!fold(&mut state, "StatusNotification", &old_report));
        assert_eq!(state.connector_statuses()["1/2"], "Occupied");
        let newer = notify_event(&json!({"timestamp": at(40), "actualValue": "Unavailable"}));
        assert!(fold(&mut state, "NotifyEvent", &newer));
        assert_eq!(state.connector_statuses()["1/2"], "Unavailable");
    }

    #[test]
    fn notify_event_ignores_everything_else() {
        let cases = [
            json!({"component": {"name": "EVSE"}}),
            json!({"variable": {"name": "Power"}}),
            json!({"trigger": "Periodic"}),
            json!({"actualValue": "Charging"}),
            json!({"component": {"evse": {"id": 0}}}),
            json!({"component": {"evse": {"connectorId": 0}}}),
            json!({"timestamp": "yesterday"}),
        ];
        for patch in cases {
            let mut state = StationState::default();
            assert!(
                !fold(&mut state, "NotifyEvent", &notify_event(&patch)),
                "{patch}"
            );
            assert!(state.v2.is_none(), "{patch}");
        }
        let mut no_evse = notify_event(&json!({}));
        no_evse["eventData"][0]["component"] = json!({"name": "Connector"});
        let mut state = StationState::default();
        assert!(!fold(&mut state, "NotifyEvent", &no_evse));
        assert!(state.v2.is_none());
        // Entries are judged one by one.
        let mut mixed = notify_event(&json!({}));
        mixed["eventData"] = json!([{"eventId": 1}, mixed["eventData"][0].clone()]);
        assert!(fold(&mut state, "NotifyEvent", &mixed));
        assert_eq!(state.connector_statuses().len(), 1);
    }

    // ---- transactions ----

    #[test]
    fn omitted_fields_survive_started_updated_ended() {
        let mut state = StationState::default();
        let started = event(
            "Started",
            0,
            10,
            &json!({
                "evse": {"id": 2, "connectorId": 1},
                "idToken": {"idToken": "TAG-1", "type": "ISO14443"},
                "reservationId": 9,
                "transactionInfo": {"chargingState": "EVConnected", "remoteStartId": 5}
            }),
        );
        let answer = json!({"idTokenInfo": {"status": "Accepted"}});
        assert!(fold_with(
            &mut state,
            "TransactionEvent",
            &started,
            &answer,
            5
        ));
        let tx = first_tx(&state);
        assert_eq!((tx.evse, tx.connector), (Some(2), Some(1)));
        assert_eq!(tx.id_token.as_deref(), Some("TAG-1"));
        assert_eq!(tx.id_token_type, Some(IdTokenType::Iso14443));
        assert_eq!(tx.id_token_status, Some(AuthorizationStatus::Accepted));
        assert_eq!((tx.reservation_id, tx.remote_start_id), (Some(9), Some(5)));
        assert_eq!(tx.charging_state, Some(ChargingState::EvConnected));
        assert_eq!(tx.status, TransactionStatus::Active);
        assert_eq!(tx.started_at, time(10));

        // Updated omits evse, token, reservation and remote start: all stay.
        let updated = event(
            "Updated",
            1,
            20,
            &json!({
                "triggerReason": "ChargingStateChanged",
                "transactionInfo": {"chargingState": "Charging", "timeSpentCharging": 5}
            }),
        );
        assert!(send(&mut state, &updated));
        let tx = first_tx(&state);
        assert_eq!((tx.evse, tx.connector), (Some(2), Some(1)));
        assert_eq!(tx.id_token.as_deref(), Some("TAG-1"));
        assert_eq!(tx.id_token_status, Some(AuthorizationStatus::Accepted));
        assert_eq!((tx.reservation_id, tx.remote_start_id), (Some(9), Some(5)));
        assert_eq!(tx.charging_state, Some(ChargingState::Charging));
        assert_eq!(tx.trigger_reason, TriggerReason::ChargingStateChanged);
        assert_eq!(tx.time_spent_charging, Some(5));

        // Ended omits the charging state: it stays; the reason is new.
        let ended = event(
            "Ended",
            2,
            30,
            &json!({
                "triggerReason": "EVDeparted",
                "transactionInfo": {"stoppedReason": "EVDisconnected"}
            }),
        );
        assert!(send(&mut state, &ended));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.stopped_at, Some(time(30)));
        assert_eq!(tx.stopped_reason, Some(StopReason::EvDisconnected));
        assert_eq!(tx.charging_state, Some(ChargingState::Charging));
        assert_eq!((tx.evse, tx.connector), (Some(2), Some(1)));
        assert_eq!(tx.id_token.as_deref(), Some("TAG-1"));
        assert_eq!(tx.trigger_reason, TriggerReason::EvDeparted);
        assert_eq!(tx.started_at, time(10));
        assert_eq!(v2(&state).counters.transaction_events, 3);
        assert_eq!(tx.seq.missing(), 0);
    }

    #[test]
    fn ended_without_reason_is_a_normal_stop() {
        let mut state = StationState::default();
        assert!(send(&mut state, &event("Started", 0, 10, &json!({}))));
        assert!(send(&mut state, &event("Ended", 1, 20, &json!({}))));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.stopped_reason, None);
    }

    #[test]
    fn a_repeated_seq_no_folds_once() {
        let mut state = StationState::default();
        let first = event(
            "Started",
            0,
            10,
            &json!({"evse": {"id": 1}, "meterValue": [
            {"timestamp": at(10), "sampledValue": [{"value": 100}]}]}),
        );
        assert!(send(&mut state, &first));
        // Same seqNo, different content: nothing is folded and the repeat is counted.
        let repeat = event(
            "Started",
            0,
            50,
            &json!({"evse": {"id": 3}, "meterValue": [
            {"timestamp": at(50), "sampledValue": [{"value": 999}]}]}),
        );
        assert!(!send(&mut state, &repeat));
        assert!(!send(&mut state, &repeat));
        let tx = first_tx(&state);
        assert_eq!(tx.evse, Some(1));
        assert_close(tx.energy_wh, 100.0);
        assert_eq!(tx.started_at, time(10));
        assert_eq!(tx.seq.duplicates, 2);
        assert_eq!(v2(&state).counters.transaction_events, 1);
        assert_eq!(v2(&state).counters.duplicate_events, 2);
        assert_eq!(v2(&state).transactions.len(), 1);
    }

    #[test]
    fn seq_no_does_not_have_to_start_at_zero_or_be_contiguous() {
        let mut state = StationState::default();
        assert!(send(&mut state, &event("Started", 40, 10, &json!({}))));
        assert!(send(&mut state, &event("Updated", 45, 20, &json!({}))));
        assert!(send(&mut state, &event("Updated", -3, 5, &json!({}))));
        let tx = first_tx(&state);
        assert_eq!(tx.seq.highest(), Some(45));
        assert_eq!(tx.seq.out_of_order, 1);
        assert_eq!(tx.seq.missing(), 42 + 4);
    }

    #[test]
    fn ended_before_started_creates_a_stopped_record() {
        let mut state = StationState::default();
        let ended = event(
            "Ended",
            2,
            30,
            &json!({
                "triggerReason": "EVDeparted",
                "transactionInfo": {"stoppedReason": "Local", "chargingState": "Idle"},
                "meterValue": [{"timestamp": at(30), "sampledValue": [
                    {"value": 5200, "context": "Transaction.End"}]}]
            }),
        );
        assert!(send(&mut state, &ended));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.stopped_at, Some(time(30)));
        assert_eq!(tx.meter_stop_wh, Some(5200));

        // The late Started fills what is unknown, moves started_at back, and revives nothing.
        let started = event(
            "Started",
            0,
            10,
            &json!({
                "evse": {"id": 1, "connectorId": 1},
                "idToken": {"idToken": "TAG-1", "type": "Local"},
                "transactionInfo": {"chargingState": "EVConnected", "remoteStartId": 3},
                "meterValue": [{"timestamp": at(10), "sampledValue": [
                    {"value": 1000, "context": "Transaction.Begin"}]}]
            }),
        );
        assert!(send(&mut state, &started));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.stopped_at, Some(time(30)));
        assert_eq!(tx.started_at, time(10));
        assert_eq!((tx.evse, tx.connector), (Some(1), Some(1)));
        assert_eq!(tx.id_token.as_deref(), Some("TAG-1"));
        assert_eq!(tx.remote_start_id, Some(3));
        // Already known values and the latest trigger stay.
        assert_eq!(tx.charging_state, Some(ChargingState::Idle));
        assert_eq!(tx.trigger_reason, TriggerReason::EvDeparted);
        assert_eq!(tx.meter_start_wh, Some(1000));
        assert_eq!(tx.meter_stop_wh, Some(5200));
        // The Begin sample is older than the End reading: the energy keeps the later one.
        assert_close(tx.energy_wh, 5200.0);
        assert_eq!(tx.seq.missing(), 1);
    }

    #[test]
    fn a_late_event_does_not_revive_or_restop() {
        let mut state = StationState::default();
        assert!(send(
            &mut state,
            &event("Started", 0, 10, &json!({"evse": {"id": 1}}))
        ));
        assert!(send(
            &mut state,
            &event(
                "Ended",
                3,
                40,
                &json!({
            "transactionInfo": {"stoppedReason": "Remote"}})
            )
        ));
        // A late Updated (seqNo 1, never seen) fills nothing known, keeps Stopped.
        let late = event(
            "Updated",
            1,
            25,
            &json!({
                "triggerReason": "MeterValuePeriodic",
                "evse": {"id": 9, "connectorId": 2},
                "transactionInfo": {"chargingState": "Charging", "timeSpentCharging": 7},
                "meterValue": [{"timestamp": at(25), "sampledValue": [{"value": 300}]}]
            }),
        );
        assert!(send(&mut state, &late));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.stopped_at, Some(time(40)));
        assert_eq!(tx.evse, Some(1));
        assert_eq!(tx.connector, Some(2));
        assert_eq!(tx.trigger_reason, TriggerReason::Authorized);
        assert_eq!(tx.charging_state, Some(ChargingState::Charging));
        assert_eq!(tx.time_spent_charging, Some(7));
        assert_close(tx.energy_wh, 300.0);
        // A second Ended (a different seqNo) keeps the first stop time and reason.
        let again = event(
            "Ended",
            4,
            60,
            &json!({
            "transactionInfo": {"stoppedReason": "Other"}}),
        );
        assert!(send(&mut state, &again));
        let tx = first_tx(&state);
        assert_eq!(tx.stopped_at, Some(time(40)));
        assert_eq!(tx.stopped_reason, Some(StopReason::Remote));
        assert_eq!(tx.status, TransactionStatus::Stopped);
        // A repeat of the first Ended changes nothing at all.
        let mut expected = first_tx(&state).clone();
        assert!(!send(&mut state, &event("Ended", 3, 99, &json!({}))));
        expected.seq.duplicates += 1;
        assert_eq!(first_tx(&state), &expected);
    }

    #[test]
    fn an_older_event_does_not_replace_latest_values() {
        let mut state = StationState::default();
        assert!(send(&mut state, &event("Started", 0, 10, &json!({}))));
        assert!(send(
            &mut state,
            &event(
                "Updated",
                5,
                50,
                &json!({
            "triggerReason": "ChargingStateChanged",
            "transactionInfo": {"chargingState": "SuspendedEV"}})
            )
        ));
        assert!(send(
            &mut state,
            &event(
                "Updated",
                3,
                30,
                &json!({
            "triggerReason": "CablePluggedIn",
            "transactionInfo": {"chargingState": "Charging"}})
            )
        ));
        let tx = first_tx(&state);
        assert_eq!(tx.charging_state, Some(ChargingState::SuspendedEv));
        assert_eq!(tx.trigger_reason, TriggerReason::ChargingStateChanged);
        assert_eq!(tx.status, TransactionStatus::Active);
        assert_eq!(tx.seq.out_of_order, 1);
    }

    #[test]
    fn a_new_transaction_on_an_evse_ends_the_one_running_there() {
        use TransactionStatus::{Active, Stopped};
        let mut state = StationState::default();
        let evse = |id: i32| json!({"evse": {"id": id, "connectorId": 1}});
        assert!(send(
            &mut state,
            &event_for("a", "Started", 0, 10, &evse(1))
        ));
        assert!(send(
            &mut state,
            &event_for("b", "Started", 0, 20, &evse(2))
        ));
        // An event without an EVSE ends nothing.
        assert!(send(
            &mut state,
            &event_for("c", "Started", 0, 25, &json!({}))
        ));
        // Another event of the running transaction ends nothing either.
        assert!(send(
            &mut state,
            &event_for("a", "Updated", 1, 26, &evse(1))
        ));
        assert!(send(
            &mut state,
            &event_for("d", "Started", 0, 30, &evse(1))
        ));
        let summary: Vec<_> = v2(&state)
            .transactions
            .iter()
            .map(|tx| (tx.id.as_str(), tx.status, tx.inferred_stop))
            .collect();
        assert_eq!(
            summary,
            [
                ("a", Stopped, Some(InferredStop::NewTransaction)),
                ("b", Active, None),
                ("c", Active, None),
                ("d", Active, None),
            ]
        );
        assert_eq!(first_tx(&state).stopped_at, Some(time(30)));
        assert_eq!(
            first_tx(&state).row().inferred_stop,
            Some(InferredStop::NewTransaction)
        );
        // Its late `Ended` completes the record.
        let ended = json!({"transactionInfo": {"stoppedReason": "PowerLoss"}});
        assert!(send(&mut state, &event_for("a", "Ended", 2, 28, &ended)));
        let a = first_tx(&state);
        assert_eq!(
            (a.status, a.inferred_stop, a.stopped_at, a.stopped_reason),
            (Stopped, None, Some(time(28)), Some(StopReason::PowerLoss))
        );
    }

    #[test]
    fn a_transaction_that_reports_its_evse_later_ends_the_older_one_there() {
        use TransactionStatus::{Active, Stopped};
        let mut state = StationState::default();
        let evse = json!({"evse": {"id": 1, "connectorId": 1}});
        assert!(send(&mut state, &event_for("a", "Started", 0, 10, &evse)));
        // Authorized before the cable was plugged in: the EVSE comes with a later event.
        assert!(send(
            &mut state,
            &event_for("b", "Started", 0, 20, &json!({}))
        ));
        assert!(send(&mut state, &event_for("b", "Updated", 1, 21, &evse)));
        // A late event of an older transaction that ran there does not end the newer one.
        assert!(send(
            &mut state,
            &event_for("o", "Started", 0, 5, &json!({}))
        ));
        assert!(send(&mut state, &event_for("o", "Updated", 1, 6, &evse)));
        let summary: Vec<_> = v2(&state)
            .transactions
            .iter()
            .map(|tx| (tx.id.as_str(), tx.status, tx.inferred_stop, tx.stopped_at))
            .collect();
        let inferred = Some(InferredStop::NewTransaction);
        assert_eq!(
            summary,
            [
                ("a", Stopped, inferred, Some(time(20))),
                ("b", Active, None, None),
                ("o", Stopped, inferred, Some(time(20))),
            ]
        );
    }

    #[test]
    fn going_offline_forgets_the_power_readings() {
        let mut state = StationState::default();
        let power = json!({"meterValue": [{"timestamp": at(11), "sampledValue": [
            {"value": 7.2, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kW"}}]}]});
        assert!(send(&mut state, &event("Started", 0, 10, &power)));
        let meter = json!({"evseId": 1, "meterValue": [{"timestamp": at(12), "sampledValue": [
            {"value": 3.3, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kW"}}]}]});
        assert!(fold(&mut state, "MeterValues", &meter));
        assert!(state.went_offline());
        assert_eq!(first_tx(&state).power_w, None);
        assert_eq!(first_tx(&state).status, TransactionStatus::Active);
        assert_eq!(v2(&state).meters[&1].power_w, None);
        assert!(!state.went_offline());
    }

    #[test]
    fn unknown_ids_create_records_whatever_the_event() {
        let mut state = StationState::default();
        assert!(send(
            &mut state,
            &event_for("a", "Updated", 7, 10, &json!({"evse": {"id": 1}}))
        ));
        assert!(send(
            &mut state,
            &event_for("b", "Started", 0, 20, &json!({}))
        ));
        assert!(send(
            &mut state,
            &event_for("c", "Ended", 4, 30, &json!({}))
        ));
        let ids: Vec<(&str, TransactionStatus)> = v2(&state)
            .transactions
            .iter()
            .map(|tx| (tx.id.as_str(), tx.status))
            .collect();
        assert_eq!(
            ids,
            [
                ("a", TransactionStatus::Active),
                ("b", TransactionStatus::Active),
                ("c", TransactionStatus::Stopped),
            ]
        );
    }

    #[test]
    fn transaction_id_length_is_bounded() {
        let mut state = StationState::default();
        let long = "x".repeat(MAX_TRANSACTION_ID_LEN + 1);
        for id in ["", long.as_str()] {
            assert!(!send(
                &mut state,
                &event_for(id, "Started", 0, 10, &json!({}))
            ));
        }
        assert_eq!(v2(&state).counters.rejected_events, 2);
        assert_eq!(v2(&state).transactions.len(), 0);

        let exact = "y".repeat(MAX_TRANSACTION_ID_LEN);
        assert!(send(
            &mut state,
            &event_for(&exact, "Started", 0, 10, &json!({}))
        ));
        // The limit counts characters, not bytes.
        let wide = "é".repeat(MAX_TRANSACTION_ID_LEN);
        assert!(send(
            &mut state,
            &event_for(&wide, "Started", 0, 10, &json!({}))
        ));
        assert_eq!(v2(&state).transactions.len(), 2);
        assert_eq!(v2(&state).counters.rejected_events, 2);
    }

    #[test]
    fn a_2_1_id_token_is_kept_up_to_255_characters() {
        let fold_21 = |token: &str| {
            let mut state = StationState::default();
            let patch = json!({"idToken": {"idToken": token, "type": "Central"}});
            assert!(state.apply_v2(
                Protocol::V21,
                "TransactionEvent",
                &event("Started", 0, 10, &patch),
                &json!({}),
                now(),
                5
            ));
            first_tx(&state).id_token.clone().unwrap()
        };
        let token = "T".repeat(37);
        assert_eq!(fold_21(&token), token);
        let widest = "W".repeat(255);
        assert_eq!(fold_21(&widest), widest);
        assert_eq!(fold_21(&"X".repeat(300)).len(), 255);
    }

    #[test]
    fn id_token_is_cut_and_its_status_follows_the_token() {
        let mut state = StationState::default();
        let token = |name: &str| json!({"idToken": {"idToken": name, "type": "Central"}});
        let accepted = json!({"idTokenInfo": {"status": "Accepted"}});
        let blocked = json!({"idTokenInfo": {"status": "Blocked"}});
        let long = "T".repeat(50);
        assert!(fold_with(
            &mut state,
            "TransactionEvent",
            &event("Started", 0, 10, &token(&long)),
            &accepted,
            5
        ));
        assert_eq!(
            first_tx(&state).id_token.as_ref().map(String::len),
            Some(MAX_ID_TOKEN_LEN)
        );
        assert_eq!(
            first_tx(&state).id_token_status,
            Some(AuthorizationStatus::Accepted)
        );
        // The same token answered without idTokenInfo keeps the known status.
        assert!(fold(
            &mut state,
            "TransactionEvent",
            &event("Updated", 1, 20, &token(&long))
        ));
        assert_eq!(
            first_tx(&state).id_token_status,
            Some(AuthorizationStatus::Accepted)
        );
        // Another token replaces token and status.
        assert!(fold_with(
            &mut state,
            "TransactionEvent",
            &event("Updated", 2, 30, &token("OTHER")),
            &blocked,
            5
        ));
        assert_eq!(first_tx(&state).id_token.as_deref(), Some("OTHER"));
        assert_eq!(
            first_tx(&state).id_token_status,
            Some(AuthorizationStatus::Blocked)
        );
        // An answer for an event without a token is not attributed to the old one.
        assert!(fold_with(
            &mut state,
            "TransactionEvent",
            &event("Updated", 3, 40, &json!({})),
            &accepted,
            5
        ));
        assert_eq!(
            first_tx(&state).id_token_status,
            Some(AuthorizationStatus::Blocked)
        );
    }

    #[test]
    fn evse_and_connector_below_one_are_ignored() {
        let mut state = StationState::default();
        let started = event(
            "Started",
            0,
            10,
            &json!({"evse": {"id": 0, "connectorId": 2}}),
        );
        assert!(send(&mut state, &started));
        assert_eq!(
            (first_tx(&state).evse, first_tx(&state).connector),
            (None, None)
        );
        let updated = event(
            "Updated",
            1,
            20,
            &json!({"evse": {"id": 1, "connectorId": 0}}),
        );
        assert!(send(&mut state, &updated));
        assert_eq!(
            (first_tx(&state).evse, first_tx(&state).connector),
            (Some(1), None)
        );
        let rows = state.transaction_rows();
        assert_eq!((rows[0].evse, rows[0].connector), (Some(1), None));
        let active = state.active_transactions();
        assert_eq!(active[0].connector, None);
    }

    #[test]
    fn active_transactions_are_capped_and_history_follows_the_cap() {
        let mut state = StationState::default();
        for n in 0..=MAX_ACTIVE_TRANSACTIONS {
            let id = format!("t{n}");
            assert!(send(
                &mut state,
                &event_for(&id, "Started", 0, 10, &json!({}))
            ));
        }
        assert_eq!(state.active_transaction_count(), MAX_ACTIVE_TRANSACTIONS);
        assert_eq!(first_tx(&state).id, "t1");

        // Stopped transactions beyond the history cap go, oldest first; running ones stay.
        let mut state = StationState::default();
        assert!(send(
            &mut state,
            &event_for("run", "Started", 0, 1, &json!({}))
        ));
        for n in 0..5 {
            let id = format!("s{n}");
            assert!(fold_with(
                &mut state,
                "TransactionEvent",
                &event_for(&id, "Started", 0, 2, &json!({})),
                &json!({}),
                2
            ));
            assert!(fold_with(
                &mut state,
                "TransactionEvent",
                &event_for(&id, "Ended", 1, 3, &json!({})),
                &json!({}),
                2
            ));
        }
        let ids: Vec<&str> = v2(&state)
            .transactions
            .iter()
            .map(|tx| tx.id.as_str())
            .collect();
        assert_eq!(ids, ["run", "s3", "s4"]);
        assert_eq!(state.active_transaction_count(), 1);
    }

    // ---- meters ----

    #[test]
    fn ended_transactions_clear_power_but_keep_energy_and_boundary_readings() {
        let mut state = StationState::default();
        let sample = |kind, seq, sec, wh, context| {
            event(
                kind,
                seq,
                sec,
                &json!({"meterValue": [{
                    "timestamp": at(sec),
                    "sampledValue": [
                        {"value": wh, "context": context},
                        {"value": 7000, "measurand": "Power.Active.Import"}
                    ]
                }]}),
            )
        };
        assert!(send(
            &mut state,
            &sample("Started", 0, 10, 100, "Transaction.Begin")
        ));
        assert_close(first_tx(&state).power_w, 7000.0);
        assert!(send(
            &mut state,
            &sample("Ended", 2, 20, 150, "Transaction.End")
        ));
        assert_eq!(first_tx(&state).power_w, None);
        assert!(send(
            &mut state,
            &sample("Updated", 1, 25, 150, "Sample.Periodic")
        ));
        let tx = first_tx(&state);
        assert_eq!(tx.status, TransactionStatus::Stopped);
        assert_eq!(tx.power_w, None);
        assert_close(tx.energy_wh, 150.0);
        assert_eq!(tx.meter_start_wh, Some(100));
        assert_eq!(tx.meter_stop_wh, Some(150));
    }

    #[test]
    fn transaction_event_21_fields_are_bounded_and_replace_previous_values() {
        let fields = json!({
            "transactionInfo": {
                "tariffId": "É".repeat(65),
                "transactionLimit": {"maxCost": 9.5, "maxEnergy": 123.5, "maxTime": 900, "maxSoC": 80}
            },
            "costDetails": {"totalCost": {"currency": "EUR-extra", "total": {"exclTax": 3.5, "inclTax": 4.2}}}
        });
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut state = StationState::default();
            let fold = |state: &mut StationState, kind, seq, patch: &Value| {
                state.apply_v2(
                    protocol,
                    "TransactionEvent",
                    &event(kind, seq, 10, patch),
                    &json!({}),
                    now(),
                    100,
                )
            };
            assert!(fold(&mut state, "Started", 0, &fields));
            let tx = first_tx(&state);
            if protocol == Protocol::V201 {
                for json in [
                    serde_json::to_value(tx).unwrap(),
                    serde_json::to_value(tx.row()).unwrap(),
                ] {
                    assert_eq!(json.get("tariff_id"), Some(&Value::Null));
                    assert_eq!(json.get("transaction_limit"), Some(&Value::Null));
                    assert_eq!(json.get("cost"), Some(&Value::Null));
                    assert_eq!(json["priority_charging"], false);
                }
                continue;
            }

            let json = serde_json::to_value(tx).unwrap();
            assert_eq!(json["tariff_id"], "É".repeat(60));
            assert_eq!(
                json["transaction_limit"],
                json!({"max_cost": 9.5, "max_energy": 123.5, "max_time": 900, "max_soc": 80})
            );
            assert_eq!(
                json["cost"],
                json!({"currency": "EUR", "total_excl_tax": 3.5, "total_incl_tax": 4.2})
            );
            assert!(fold(&mut state, "Ended", 3, &json!({})));
            assert!(fold(
                &mut state,
                "Updated",
                2,
                &json!({
                    "transactionInfo": {"tariffId": "new", "transactionLimit": {"maxTime": 500, "maxSoC": 20.5}},
                    "costDetails": {"totalCost": {"currency": "USD", "total": {"inclTax": 6.25}}}
                })
            ));
            assert!(fold(&mut state, "Updated", 1, &fields));
            assert!(!fold(&mut state, "Updated", 2, &fields));
            let tx = first_tx(&state);
            for json in [
                serde_json::to_value(tx).unwrap(),
                serde_json::to_value(tx.row()).unwrap(),
            ] {
                assert_eq!(json["tariff_id"], "new");
                assert_eq!(
                    json["transaction_limit"],
                    json!({"max_cost": 9.5, "max_energy": 123.5, "max_time": 500, "max_soc": 80})
                );
                assert_eq!(
                    json["cost"],
                    json!({"currency": "USD", "total_excl_tax": null, "total_incl_tax": 6.25})
                );
            }
        }
    }

    #[test]
    fn priority_charging_updates_only_the_named_21_transaction() {
        let mut state = StationState::default();
        for id in ["tx-1", "tx-2"] {
            assert!(state.apply_v2(
                Protocol::V21,
                "TransactionEvent",
                &event_for(id, "Started", 0, 10, &json!({})),
                &json!({}),
                now(),
                100
            ));
        }
        let notify = |state: &mut StationState, protocol, id: &str, activated: Value| {
            state.apply_v2(
                protocol,
                "NotifyPriorityCharging",
                &json!({"transactionId": id, "activated": activated}),
                &json!({}),
                now(),
                100,
            )
        };
        assert!(!first_tx(&state).priority_charging);
        for (protocol, id, activated) in [
            (Protocol::V201, "tx-1", json!(true)),
            (Protocol::V21, "missing", json!(true)),
            (Protocol::V21, "tx-1", json!("true")),
            (Protocol::V21, "", json!(true)),
        ] {
            assert!(!notify(&mut state, protocol, id, activated));
        }
        assert!(!notify(
            &mut state,
            Protocol::V21,
            &"X".repeat(37),
            json!(true)
        ));
        assert!(notify(&mut state, Protocol::V21, "tx-1", json!(true)));
        let rows = state.transaction_rows();
        assert!(rows[0].priority_charging);
        assert!(!rows[1].priority_charging);
        assert!(!notify(&mut state, Protocol::V21, "tx-1", json!(true)));
        assert!(notify(&mut state, Protocol::V21, "tx-1", json!(false)));
        assert!(!first_tx(&state).priority_charging);
    }

    fn limits_after(updates: &[(i32, Value)]) -> Value {
        let mut state = StationState::default();
        assert!(state.apply_v2(
            Protocol::V21,
            "TransactionEvent",
            &event("Started", 0, 10, &json!({})),
            &json!({}),
            now(),
            100
        ));
        for (seq, limit) in updates {
            state.apply_v2(
                Protocol::V21,
                "TransactionEvent",
                &event(
                    "Updated",
                    *seq,
                    10,
                    &json!({"transactionInfo": {"transactionLimit": limit}}),
                ),
                &json!({}),
                now(),
                100,
            );
        }
        serde_json::to_value(first_tx(&state)).unwrap()["transaction_limit"].clone()
    }

    #[test]
    fn transaction_limits_merge_per_field_in_either_order() {
        let energy = (1, json!({"maxEnergy": 20000}));
        let time = (2, json!({"maxTime": 900}));
        let both =
            json!({"max_cost": null, "max_energy": 20000.0, "max_time": 900, "max_soc": null});
        assert_eq!(limits_after(&[energy.clone(), time.clone()]), both);
        assert_eq!(limits_after(&[time, energy]), both);
    }

    #[test]
    fn a_newer_limit_field_does_not_block_an_older_one_of_another_field() {
        let newer = (5, json!({"maxEnergy": 30000}));
        let older = (3, json!({"maxTime": 600}));
        let stale = (4, json!({"maxEnergy": 1}));
        assert_eq!(
            limits_after(&[newer, older, stale]),
            json!({"max_cost": null, "max_energy": 30000.0, "max_time": 600, "max_soc": null})
        );
    }

    #[test]
    fn integral_json_decimals_are_integer_limits() {
        assert_eq!(
            limits_after(&[(
                1,
                json!({"maxTime": 900.0, "maxSoC": 80.0, "maxEnergy": 5.5})
            )]),
            json!({"max_cost": null, "max_energy": 5.5, "max_time": 900, "max_soc": 80})
        );
        for bad in [json!(20.5), json!(1e300), json!(-0.5), json!("90")] {
            assert_eq!(
                limits_after(&[(1, json!({"maxTime": bad}))]),
                json!({"max_cost": null, "max_energy": null, "max_time": null, "max_soc": null})
            );
        }
    }

    #[test]
    fn priority_charging_before_the_transaction_is_applied_when_it_starts() {
        let mut state = StationState::default();
        let notify = |state: &mut StationState, id: &str, activated: bool| {
            state.apply_v2(
                Protocol::V21,
                "NotifyPriorityCharging",
                &json!({"transactionId": id, "activated": activated}),
                &json!({}),
                now(),
                100,
            )
        };
        assert!(!notify(&mut state, "tx-b", true));
        assert!(state.apply_v2(
            Protocol::V21,
            "TransactionEvent",
            &event_for("tx-b", "Started", 0, 10, &json!({})),
            &json!({}),
            now(),
            100
        ));
        assert!(first_tx(&state).priority_charging);
        // Applied once: a later deactivation is not undone by the older notice.
        assert!(notify(&mut state, "tx-b", false));
        assert!(state.apply_v2(
            Protocol::V21,
            "TransactionEvent",
            &event_for("tx-b", "Updated", 1, 11, &json!({})),
            &json!({}),
            now(),
            100
        ));
        assert!(!first_tx(&state).priority_charging);
    }

    #[test]
    fn pending_priority_notices_are_bounded_and_the_oldest_goes_first() {
        let mut state = StationState::default();
        for n in 0..65 {
            state.apply_v2(
                Protocol::V21,
                "NotifyPriorityCharging",
                &json!({"transactionId": format!("tx-{n}"), "activated": true}),
                &json!({}),
                now(),
                100,
            );
        }
        for (id, expected) in [("tx-0", false), ("tx-64", true)] {
            state.apply_v2(
                Protocol::V21,
                "TransactionEvent",
                &event_for(id, "Started", 0, 10, &json!({})),
                &json!({}),
                now(),
                100,
            );
            let tx = state
                .v2
                .as_ref()
                .unwrap()
                .transactions
                .iter()
                .find(|tx| tx.id == id)
                .unwrap();
            assert_eq!(tx.priority_charging, expected, "{id}");
        }
    }

    /// One sample of `value` in a `MeterValue` at second 10 of the day.
    fn sample_event(sample: &Value) -> Value {
        event(
            "Started",
            0,
            10,
            &json!({"meterValue": [{"timestamp": at(10), "sampledValue": [sample]}]}),
        )
    }

    #[test]
    fn meter_units_and_multipliers_are_converted() {
        let cases: [(Value, Option<f64>, Option<f64>); 14] = [
            (json!({"value": 1500}), Some(1500.0), None),
            (
                json!({"value": 1.5, "unitOfMeasure": {"unit": "kWh"}}),
                Some(1500.0),
                None,
            ),
            (
                json!({"value": 15, "unitOfMeasure": {"multiplier": 2}}),
                Some(1500.0),
                None,
            ),
            (
                json!({"value": 1_500_000, "unitOfMeasure": {"multiplier": -3, "unit": "Wh"}}),
                Some(1500.0),
                None,
            ),
            (
                json!({"value": 1500, "unitOfMeasure": {"unit": "kWh", "multiplier": -3}}),
                Some(1500.0),
                None,
            ),
            (
                json!({"value": 2, "measurand": "Power.Active.Import"}),
                None,
                Some(2.0),
            ),
            (
                json!({"value": 7.4, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kW"}}),
                None,
                Some(7400.0),
            ),
            (
                json!({"value": 74, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kW", "multiplier": -1}}),
                None,
                Some(7400.0),
            ),
            (
                json!({"value": 1, "unitOfMeasure": {"unit": "varh"}}),
                None,
                None,
            ),
            (
                json!({"value": 1, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kWh"}}),
                None,
                None,
            ),
            (json!({"value": 5, "measurand": "Voltage"}), None, None),
            (json!({"value": 5, "phase": "L1"}), None, None),
            (
                json!({"value": 1, "unitOfMeasure": {"multiplier": 400}}),
                None,
                None,
            ),
            (
                json!({"value": 1, "unitOfMeasure": {"multiplier": -2_147_483_648_i64}}),
                None,
                None,
            ),
        ];
        for (sample, energy, power) in cases {
            let mut state = StationState::default();
            assert!(send(&mut state, &sample_event(&sample)), "{sample}");
            let tx = first_tx(&state);
            assert_eq!(tx.energy_wh.is_some(), energy.is_some(), "{sample}");
            assert_eq!(tx.power_w.is_some(), power.is_some(), "{sample}");
            if let Some(energy) = energy {
                assert_close(tx.energy_wh, energy);
            }
            if let Some(power) = power {
                assert_close(tx.power_w, power);
            }
            assert_eq!(
                tx.last_meter_at.is_some(),
                energy.is_some() || power.is_some(),
                "{sample}"
            );
        }
    }

    #[test]
    fn begin_sample_fills_once_and_end_sample_replaces() {
        let mut state = StationState::default();
        let samples = |context: &str, kwh: f64| {
            json!({"meterValue": [{"timestamp": at(10), "sampledValue": [
                {"value": kwh, "context": context, "unitOfMeasure": {"unit": "kWh"}},
                {"value": 9, "context": context, "measurand": "Voltage"}]}]})
        };
        assert!(send(
            &mut state,
            &event("Started", 0, 10, &samples("Transaction.Begin", 1.2504))
        ));
        assert_eq!(first_tx(&state).meter_start_wh, Some(1250));
        assert_eq!(first_tx(&state).meter_stop_wh, None);
        assert!(send(
            &mut state,
            &event("Updated", 1, 11, &samples("Transaction.Begin", 7.0))
        ));
        assert_eq!(first_tx(&state).meter_start_wh, Some(1250));
        assert!(send(
            &mut state,
            &event(
                "Ended",
                2,
                12,
                &json!({"meterValue": [
            {"timestamp": at(12), "sampledValue": [{"value": 4800.6, "context": "Transaction.End"}]}]})
            )
        ));
        assert_eq!(first_tx(&state).meter_stop_wh, Some(4801));
        let row = &state.transaction_rows()[0];
        assert_eq!((row.meter_start, row.meter_stop), (Some(1250), Some(4801)));
        assert_close(row.energy_wh, 4800.6);
        // The End sample is not fill-once: a later one (another seqNo) replaces it.
        assert!(send(
            &mut state,
            &event("Ended", 3, 13, &samples("Transaction.End", 4.9))
        ));
        assert_eq!(first_tx(&state).meter_stop_wh, Some(4900));
        assert_eq!(first_tx(&state).meter_start_wh, Some(1250));
    }

    /// The payloads the tests are built from are valid 2.0.1 messages, so a misspelled key
    /// cannot pass vacuously through the lenient typed decode.
    #[test]
    fn fixtures_are_valid_payloads() {
        let schemas = kirby_ocpp_core::ocpp::SchemaRegistry::for_protocol(Protocol::V201).unwrap();
        let full = event(
            "Started",
            0,
            10,
            &json!({
                "evse": {"id": 2, "connectorId": 1},
                "idToken": {"idToken": "TAG-1", "type": "ISO14443"},
                "reservationId": 9,
                "transactionInfo": {"chargingState": "EVConnected", "remoteStartId": 5,
                    "timeSpentCharging": 3, "stoppedReason": "Local"},
                "meterValue": [{"timestamp": at(10), "sampledValue": [{
                    "value": 1.5, "context": "Transaction.Begin",
                    "measurand": "Energy.Active.Import.Register",
                    "unitOfMeasure": {"unit": "kWh", "multiplier": 0}}]}]
            }),
        );
        let payloads = [
            ("TransactionEvent", full),
            ("TransactionEvent", event("Updated", 1, 20, &json!({}))),
            ("TransactionEvent", event("Ended", 2, 30, &json!({}))),
            ("StatusNotification", status(1, 1, "Occupied", 10)),
            ("NotifyEvent", notify_event(&json!({}))),
            (
                "MeterValues",
                json!({"evseId": 1, "meterValue": [
                {"timestamp": at(1), "sampledValue": [{"value": 1}]}]}),
            ),
            (
                "SecurityEventNotification",
                json!({"type": "T", "timestamp": at(0)}),
            ),
            (
                "NotifyReport",
                json!({"requestId": 4, "generatedAt": at(0), "seqNo": 2}),
            ),
        ];
        for (action, payload) in payloads {
            assert!(
                schemas.validate_request(action, &payload).is_ok(),
                "{action}: {payload}"
            );
        }
    }

    #[test]
    fn meter_readings_never_move_back_in_time() {
        let mut state = StationState::default();
        assert!(send(
            &mut state,
            &event("Started", 0, 10, &energy(100, &json!(500)))
        ));
        // Older reading: ignored (the event is still folded).
        assert!(send(
            &mut state,
            &event("Updated", 1, 20, &energy(90, &json!(400)))
        ));
        assert_close(first_tx(&state).energy_wh, 500.0);
        assert_eq!(first_tx(&state).last_meter_at, Some(time(100)));
        // Equal timestamp: accepted.
        assert!(send(
            &mut state,
            &event("Updated", 2, 30, &energy(100, &json!(510)))
        ));
        assert_close(first_tx(&state).energy_wh, 510.0);
        assert!(send(
            &mut state,
            &event("Updated", 3, 40, &energy(110, &json!(520)))
        ));
        assert_close(first_tx(&state).energy_wh, 520.0);
        // One event with out-of-order entries keeps the newest.
        let mixed = event(
            "Updated",
            4,
            50,
            &json!({"meterValue": [
            {"timestamp": at(130), "sampledValue": [{"value": 600}]},
            {"timestamp": at(120), "sampledValue": [{"value": 550}]}]}),
        );
        assert!(send(&mut state, &mixed));
        assert_close(first_tx(&state).energy_wh, 600.0);
        assert_eq!(first_tx(&state).last_meter_at, Some(time(130)));
    }

    #[test]
    fn meter_values_fold_per_evse() {
        let mut state = StationState::default();
        let req = |evse: i32, sec: u32, value: f64| {
            json!({"evseId": evse, "meterValue": [{"timestamp": at(sec), "sampledValue": [
                {"value": value, "unitOfMeasure": {"unit": "kWh"}},
                {"value": 3.3, "measurand": "Power.Active.Import", "unitOfMeasure": {"unit": "kW"}},
                {"value": 99, "phase": "L1"}]}]})
        };
        assert!(fold(&mut state, "MeterValues", &req(1, 100, 2.0)));
        assert!(fold(&mut state, "MeterValues", &req(0, 100, 50.0)));
        let reading = &v2(&state).meters[&1];
        assert_close(reading.energy_wh, 2000.0);
        assert_close(reading.power_w, 3300.0);
        assert_eq!(reading.last_meter_at, Some(time(100)));
        assert_close(v2(&state).meters[&0].energy_wh, 50_000.0);
        // Older: ignored, but counted.
        assert!(!fold(&mut state, "MeterValues", &req(1, 90, 1.0)));
        assert_close(v2(&state).meters[&1].energy_wh, 2000.0);
        assert!(fold(&mut state, "MeterValues", &req(1, 100, 2.5)));
        assert_close(v2(&state).meters[&1].energy_wh, 2500.0);
        assert_eq!(v2(&state).counters.meter_values, 4);
        // Not attached to any transaction.
        assert_eq!(v2(&state).transactions.len(), 0);
        // A negative EVSE does not decode into anything.
        assert!(!fold(&mut state, "MeterValues", &req(-1, 100, 1.0)));
        assert_eq!(v2(&state).counters.meter_values, 4);
        // Only readings without a usable sample create no entry.
        let junk = json!({"evseId": 3, "meterValue": [{"timestamp": at(1), "sampledValue": [
            {"value": 1, "measurand": "Voltage"}]}]});
        assert!(!fold(&mut state, "MeterValues", &junk));
        assert!(!v2(&state).meters.contains_key(&3));
    }

    #[test]
    fn meter_entries_are_capped() {
        let mut state = StationState::default();
        let req = |evse: usize| json!({"evseId": evse, "meterValue": [{"timestamp": at(1), "sampledValue": [{"value": 1}]}]});
        for evse in 0..MAX_METER_EVSES {
            assert!(fold(&mut state, "MeterValues", &req(evse)));
        }
        assert!(!fold(&mut state, "MeterValues", &req(MAX_METER_EVSES)));
        assert_eq!(v2(&state).meters.len(), MAX_METER_EVSES);
        assert!(fold(&mut state, "MeterValues", &req(5)));
    }

    // ---- rows and accessors ----

    #[test]
    fn rows_and_accessors_for_2_0_1() {
        let mut state = StationState::default();
        assert!(send(
            &mut state,
            &event(
                "Started",
                0,
                10,
                &json!({
                    "evse": {"id": 2, "connectorId": 1},
                    "idToken": {"idToken": "TAG-1", "type": "Local"},
                    "meterValue": [{"timestamp": at(10), "sampledValue": [
                        {"value": 1000, "context": "Transaction.Begin"}]}]
                })
            )
        ));
        assert!(send(
            &mut state,
            &event_for(
                "tx-2",
                "Ended",
                1,
                20,
                &json!({
            "transactionInfo": {"stoppedReason": "Remote"}})
            )
        ));
        assert_eq!(state.active_transaction_count(), 1);
        assert_eq!(
            state.active_transactions(),
            [ActiveTransaction {
                id: TransactionId::Text("tx-1".into()),
                connector: Some(1),
                evse: Some(2),
            }]
        );
        let rows = state.transaction_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, TransactionId::Text("tx-1".into()));
        assert_eq!(rows[0].id.to_string(), "tx-1");
        assert_eq!(rows[0].meter_start, Some(1000));
        assert_eq!(rows[1].stop_reason.as_deref(), Some("Remote"));
        assert_eq!(rows[1].status, TransactionStatus::Stopped);
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert_eq!(json["id"], "tx-1");
        assert_eq!(json["evse"], 2);
        assert_eq!(json["id_tag"], "TAG-1");
        assert_eq!(json["id_tag_status"], Value::Null);
        let state_json = serde_json::to_value(&state).unwrap();
        assert_eq!(state_json["v2"]["transactions"][0]["id"], "tx-1");
        assert_eq!(state_json["v2"]["protocol"], "ocpp2.0.1");
    }

    // ---- SeqTracker ----

    fn ranges(tracker: &SeqTracker) -> Vec<(i32, i32)> {
        tracker.ranges.clone()
    }

    #[test]
    fn seq_tracker_merges_neighbors_and_counts() {
        let mut tracker = SeqTracker::default();
        for seq in [0, 1, 2] {
            assert!(tracker.record(seq));
        }
        assert_eq!(ranges(&tracker), [(0, 2)]);
        assert!(tracker.record(5));
        assert_eq!(ranges(&tracker), [(0, 2), (5, 5)]);
        assert_eq!(tracker.missing(), 2);
        assert!(tracker.record(4));
        assert_eq!(ranges(&tracker), [(0, 2), (4, 5)]);
        assert!(tracker.record(3));
        assert_eq!(ranges(&tracker), [(0, 5)]);
        assert_eq!(tracker.missing(), 0);
        assert_eq!(tracker.out_of_order, 2);
        for seq in [0, 3, 5] {
            assert!(!tracker.record(seq));
        }
        assert_eq!(tracker.duplicates, 3);
        assert_eq!(tracker.highest(), Some(5));
        assert_eq!(SeqTracker::default().highest(), None);
        assert_eq!(SeqTracker::default().missing(), 0);
    }

    #[test]
    fn seq_tracker_handles_the_ends_of_the_range() {
        let mut tracker = SeqTracker::default();
        assert!(tracker.record(i32::MAX));
        assert!(tracker.record(i32::MIN));
        assert!(tracker.record(i32::MAX - 1));
        assert_eq!(
            ranges(&tracker),
            [(i32::MIN, i32::MIN), (i32::MAX - 1, i32::MAX)]
        );
        assert_eq!(tracker.missing(), u64::from(u32::MAX) - 2);
        assert!(!tracker.record(i32::MIN));
    }

    #[test]
    fn seq_tracker_forgets_the_lowest_range_and_never_bridges_a_gap() {
        let mut tracker = SeqTracker::default();
        // MAX_SEQ_RANGES + 1 disjoint singles: 0, 2, 4, ...
        let top = i32::try_from(MAX_SEQ_RANGES).unwrap() * 2;
        for seq in (0..=top).step_by(2) {
            assert!(tracker.record(seq));
        }
        assert_eq!(tracker.ranges.len(), MAX_SEQ_RANGES);
        // 0 was forgotten; the gap between the surviving ranges is still a gap.
        assert_eq!(tracker.ranges.first(), Some(&(2, 2)));
        assert_eq!(tracker.ranges.last(), Some(&(top, top)));
        assert!(
            tracker.record(3),
            "a late event inside a gap is not a duplicate"
        );
        assert_eq!(tracker.ranges.first(), Some(&(2, 4)));
        assert_eq!(tracker.ranges.len(), MAX_SEQ_RANGES - 1);
        // The forgotten number is not a duplicate: it folds again.
        assert!(tracker.record(0));
        assert_eq!(tracker.ranges.first(), Some(&(0, 0)));
        assert_eq!(tracker.highest(), Some(top));
        assert!(tracker.missing() > 0);
    }

    #[test]
    fn a_tracker_that_overflows_still_dedupes_the_recent_range() {
        let mut tracker = SeqTracker::default();
        let top = i32::try_from(MAX_SEQ_RANGES).unwrap() * 4;
        for seq in (0..=top).step_by(2) {
            tracker.record(seq);
        }
        assert!(!tracker.record(top));
        assert!(!tracker.record(top - 2));
        assert_eq!(tracker.ranges.len(), MAX_SEQ_RANGES);
    }
}
