//! ISO 15118 charging needs of the 2.x station (K15, K18, K19, K20.FR.01, Q01.FR.02).
//!
//! The EV of the battery model (`--ev-battery-wh`) speaks ISO 15118 when its
//! [`EvConfig::iso15118`](crate::config::EvConfig) says so, and the station does when
//! `ISO15118Ctrlr.Enabled` is `true` (default `false`). Then:
//!
//! * once the transaction sent its `idToken` and the EV is connected, the EV hands over its
//!   charging needs (the station "receives charging needs from the EV", K15.FR.01, K18.FR.01,
//!   K19.FR.01). `NotifyEVChargingNeeds` goes out after every queued event of the
//!   transaction was delivered, so the CSMS knows the token first (K15.FR.16, K18.FR.16). On a
//!   station that is offline at that moment it waits for the next connection and, on OCPP
//!   2.1, carries the time the needs were received (K15.FR.20, K18.FR.21, K19.FR.14);
//! * OCPP 2.0.1 and an ISO 15118-2 EV send `acChargingParameters` (K15.FR.06); OCPP 2.1 with an
//!   ISO 15118-20 EV sends `v2xChargingParameters`, `controlMode` and
//!   `availableEnergyTransfer` (K18.FR.06, K19.FR.06, Q01.FR.03), derived from the EV model;
//! * the answer: `Accepted` and `Processing` wait for a `TxProfile`; `NoChargingProfile` (2.1)
//!   and `Rejected` (2.0.1 and ISO 15118-2, K15.FR.04) leave the transaction on its
//!   `TxDefaultProfile`; `Rejected` for ISO 15118-20 on 2.1 ends the transaction with
//!   `AbnormalCondition` and
//!   `ReqEnergyTransferRejected` (K18.FR.23, K19.FR.16, Q01.FR.06): the station offers no
//!   service renegotiation (`ServiceRenegotiationSupport` is `false`, Q01.FR.05);
//! * an accepted `TxProfile` of such a transaction may carry up to three charging schedules
//!   (K15.FR.07, K18.FR.07); the EV picks the first. The station then sends
//!   `NotifyEVChargingSchedule` with the composite schedule of the EVSE as the EV's schedule
//!   (K15.FR.10/19, K18.FR.10/19) or, in dynamic control mode, the CSMS schedule itself
//!   (K19.FR.10), and on 2.1 the id of the selected schedule (K15.FR.21);
//! * `Command2::EvChargingNeeds` (the scenario step `ev_charging_needs`) changes the EV's
//!   departure time or target SoC and sends the needs again (K20.FR.01);
//! * Q01.FR.02: on 2.1 with `V2XChargingCtrlr.Enabled`, the token of an ISO 15118-20
//!   transaction carries the EVCCID as `additionalInfo` of type `EVCCID` in the event that
//!   sends it first (normally `Started`);
//! * `ConnectedEV` (per EVSE) shows the plugged-in EV: `Available`, `VehicleId` (the EVCCID),
//!   `ProtocolAgreed`, `ProtocolSupportedByEV` and an empty `VehicleCertificate`.
//!
//! The needs state of a transaction is kept on it ([`IsoTx`]) and persisted with it.

use std::collections::VecDeque;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::actor::Station2Actor;
use super::calls::call_failure;
use super::command::Outcome2;
use super::device_model::ISO15118;
use super::types::{IdTokenRef, Origin2, Reply2};
use crate::config::{EvConfig, EvControlMode, EvIso15118};
use crate::error::{CallError, StationError};
use crate::ocpp::Protocol;
use crate::ocpp::v2::messages::{ChargingRateUnit, ChargingSchedule, TriggerReason};
use crate::ocpp::v2::types::{AdditionalInfo, ChargingState, StopReason};
use crate::station::LogLevel;
use crate::station::metering::EvCharge;
use crate::station::smart_charging::{MAX_COMPOSITE_DURATION_S, MAX_COMPOSITE_PERIODS};

/// The component of the OCPP 2.1 V2X settings.
pub(super) const V2X: &str = "V2XChargingCtrlr";
/// The component of the connected EV.
pub(super) const CONNECTED_EV: &str = "ConnectedEV";
/// Most charging schedules a `TxProfile` of an ISO 15118 transaction may carry (K15.FR.07,
/// K18.FR.07).
pub(super) const MAX_ISO_SCHEDULES: usize = 3;
/// `ProtocolSupported` / `ProtocolAgreed` text of ISO 15118-2.
pub(super) const PROTOCOL_2: &str = "urn:iso:15118:2:2013:MsgDef,2,0";
/// `ProtocolSupported` / `ProtocolAgreed` text of ISO 15118-20 AC.
pub(super) const PROTOCOL_20: &str = "urn:iso:std:iso:15118:-20:AC,1,0";
/// Lowest charging current of the EV in amperes (IEC 61851-1).
const EV_MIN_CURRENT_A: u32 = 6;
/// The schedule length of `NotifyEVChargingSchedule` when the profile names none.
const DEFAULT_SCHEDULE_S: i32 = 86_400;
/// Most `allowedEnergyTransfer` lists remembered from `Authorize` answers.
const MAX_ALLOWED: usize = 16;

/// The ISO 15118 state of a transaction, persisted with it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IsoTx {
    /// When the EV handed over its charging needs last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_at: Option<DateTime<Utc>>,
    /// The needs were received while the station was offline.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub needs_offline: bool,
    /// A `NotifyEVChargingNeeds` waits to be sent.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub needs_pending: bool,
    /// The answer to the last `NotifyEVChargingNeeds` (`Pending` while unanswered).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_status: Option<String>,
    /// The `requestedEnergyTransfer` of the last needs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_energy_transfer: Option<String>,
    /// The `allowedEnergyTransfer` of the `Authorize` answer for the token (OCPP 2.1).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_energy_transfer: Vec<String>,
    /// The target SoC the EV announced last (K20.FR.01); the configured one without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_soc: Option<u8>,
    /// The departure time the EV announced last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<DateTime<Utc>>,
}

impl IsoTx {
    /// A resumed transaction whose needs were sent but not answered before the station went
    /// down sends them again, with the time they were received (as after a lost connection).
    pub(super) fn resume_unanswered(&mut self) {
        if self.needs_status.as_deref() == Some("Pending") {
            self.needs_pending = true;
            self.needs_offline = true;
            self.needs_status = None;
        }
    }
}

/// Most entries kept of an `allowedEnergyTransfer` list (the enum has 11 values).
pub(super) const MAX_TRANSFERS: usize = 16;

/// An `allowedEnergyTransfer` list from the CSMS, without repeats and bounded.
pub(super) fn energy_transfers<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for item in items {
        if kept.len() >= MAX_TRANSFERS {
            break;
        }
        if !kept.iter().any(|known| known == item) {
            kept.push(item.to_owned());
        }
    }
    kept
}

/// The ISO 15118 state of the station outside transactions.
#[derive(Debug, Default)]
pub(crate) struct IsoState {
    /// `allowedEnergyTransfer` of recent `Authorize` answers, by token, newest last.
    allowed: VecDeque<(String, Vec<String>)>,
}

/// A variable of `ConnectedEV`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectedEvVar {
    Available,
    VehicleId,
    ProtocolAgreed,
    /// `ProtocolSupportedByEV`, by priority (1 or 2).
    ProtocolSupportedByEv(u8),
    VehicleCertificate,
}

/// The EVCCID of the EV on `evse`, derived from the station id: for ISO 15118-2 the six bytes
/// of a locally administered MAC address in hexadecimal, for ISO 15118-20 17 characters that
/// start with a three-letter WMI.
pub(super) fn evccid(station_id: &str, evse: u32, iso: EvIso15118) -> String {
    // FNV-1a over the station id and the EVSE number: stable across runs and builds.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in station_id.bytes().chain(evse.to_be_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    match iso {
        EvIso15118::Iso20 => format!("KRB{:014X}", hash >> 8),
        EvIso15118::None | EvIso15118::Iso2 => {
            format!("02{:010X}", hash & 0xff_ffff_ffff)
        }
    }
}

/// `token` without the `EVCCID` entries the station adds to it on the wire (Q01.FR.02).
pub(super) fn without_evccid(mut token: IdTokenRef) -> IdTokenRef {
    token.additional_info.retain(|info| info.kind != "EVCCID");
    token
}

/// The charging-only `EnergyTransferModeEnumType` of an AC station with `phases`.
pub(super) fn ac_transfer(phases: u8) -> &'static str {
    match phases {
        1 => "AC_single_phase",
        2 => "AC_two_phase",
        _ => "AC_three_phase",
    }
}

/// What a `NotifyEVChargingNeeds` is built from.
#[derive(Debug, Clone)]
pub(super) struct NeedsInput {
    pub protocol: Protocol,
    pub ev: EvConfig,
    pub evse: u32,
    /// The SoC now, in percent.
    pub soc: f64,
    pub target_soc: u8,
    pub nominal_power_w: u32,
    pub voltage_v: u32,
    pub phases: u8,
    /// `SmartChargingCtrlr.PeriodsPerSchedule`.
    pub max_schedule_tuples: u32,
    pub departure: Option<DateTime<Utc>>,
    /// The time the needs were received, sent on OCPP 2.1 when they waited for a connection.
    pub timestamp: Option<DateTime<Utc>>,
    /// `V2XChargingCtrlr.Enabled`.
    pub v2x_enabled: bool,
    pub allowed: Vec<String>,
}

impl NeedsInput {
    /// The 2.1 ISO 15118-20 form with `v2xChargingParameters`.
    fn is_v2x(&self) -> bool {
        self.protocol == Protocol::V21 && self.ev.iso15118 == EvIso15118::Iso20
    }

    fn bidirectional(&self) -> bool {
        self.is_v2x() && self.ev.max_discharge_w.is_some()
    }

    /// `requestedEnergyTransfer`: `AC_BPT` when the EV can discharge, V2X is enabled and the
    /// CSMS allowed it; otherwise the charging-only mode of the station (Q01.FR.09).
    pub(super) fn requested(&self) -> &'static str {
        if self.bidirectional() && self.v2x_enabled && self.allowed.iter().any(|a| a == "AC_BPT") {
            "AC_BPT"
        } else {
            ac_transfer(self.phases)
        }
    }

    /// Energy in Wh from the SoC now to `soc`.
    fn energy_to(&self, soc: f64) -> f64 {
        ((soc - self.soc) * f64::from(self.ev.battery_wh) / 100.0).round()
    }

    fn max_power_w(&self) -> u32 {
        self.ev.max_power_w.unwrap_or(self.nominal_power_w)
    }

    fn ac_parameters(&self) -> Value {
        let per_amp = self.voltage_v.saturating_mul(u32::from(self.phases)).max(1);
        let max_current = self.max_power_w().div_ceil(per_amp).max(EV_MIN_CURRENT_A);
        json!({
            "energyAmount": whole(self.energy_to(f64::from(self.target_soc)).max(0.0)),
            "evMinCurrent": EV_MIN_CURRENT_A,
            "evMaxCurrent": max_current,
            "evMaxVoltage": self.voltage_v,
        })
    }

    fn v2x_parameters(&self) -> Value {
        let per_amp = self.voltage_v.saturating_mul(u32::from(self.phases)).max(1);
        let max_power = self.max_power_w();
        let min_soc = f64::from(self.ev.min_soc);
        let mut parameters = json!({
            "minChargePower": EV_MIN_CURRENT_A.saturating_mul(per_amp).min(max_power),
            "maxChargePower": max_power,
            "minChargeCurrent": EV_MIN_CURRENT_A,
            "maxChargeCurrent": max_power.div_ceil(per_amp).max(EV_MIN_CURRENT_A),
            "maxVoltage": self.voltage_v,
            "evTargetEnergyRequest": self.energy_to(f64::from(self.target_soc)).max(0.0),
            "evMinEnergyRequest": self.energy_to(min_soc).max(0.0),
            "evMaxEnergyRequest": self.energy_to(100.0).max(0.0),
            "targetSoC": self.target_soc,
        });
        if let (Some(discharge), Some(object)) =
            (self.ev.max_discharge_w, parameters.as_object_mut())
        {
            object.insert("maxDischargePower".to_owned(), json!(discharge));
            // Negative: the EV may give back energy down to its lowest SoC.
            object.insert(
                "evMinV2XEnergyRequest".to_owned(),
                json!(self.energy_to(min_soc)),
            );
            object.insert(
                "evMaxV2XEnergyRequest".to_owned(),
                json!(self.energy_to(100.0).max(0.0)),
            );
        }
        parameters
    }

    /// The `NotifyEVChargingNeedsRequest` payload.
    pub(super) fn payload(&self) -> Value {
        let mut needs = Map::new();
        needs.insert(
            "requestedEnergyTransfer".to_owned(),
            json!(self.requested()),
        );
        if let Some(departure) = self.departure {
            needs.insert("departureTime".to_owned(), json!(stamp(departure)));
        }
        if self.is_v2x() {
            needs.insert("v2xChargingParameters".to_owned(), self.v2x_parameters());
            let control = match self.ev.control_mode {
                EvControlMode::Scheduled => "ScheduledControl",
                EvControlMode::Dynamic => "DynamicControl",
            };
            needs.insert("controlMode".to_owned(), json!(control));
        } else {
            needs.insert("acChargingParameters".to_owned(), self.ac_parameters());
        }
        if self.protocol == Protocol::V21 {
            let mut available = vec![ac_transfer(self.phases)];
            if self.bidirectional() {
                available.push("AC_BPT");
            }
            needs.insert("availableEnergyTransfer".to_owned(), json!(available));
        }
        let mut payload = json!({
            "evseId": self.evse,
            "maxScheduleTuples": self.max_schedule_tuples,
            "chargingNeeds": needs,
        });
        if self.protocol == Protocol::V21
            && let (Some(at), Some(object)) = (self.timestamp, payload.as_object_mut())
        {
            object.insert("timestamp".to_owned(), json!(stamp(at)));
        }
        payload
    }
}

/// A whole number of Wh as a JSON integer.
fn whole(wh: f64) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "callers pass a rounded, non-negative energy far below u64::MAX"
    )]
    {
        wh.max(0.0) as u64
    }
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The `NotifyEVChargingScheduleRequest` payload for `schedule` (a `ChargingScheduleType`).
pub(super) fn schedule_payload(
    protocol: Protocol,
    evse: u32,
    schedule: Value,
    selected: i32,
    now: DateTime<Utc>,
) -> Value {
    let mut payload = Map::new();
    payload.insert("timeBase".to_owned(), json!(stamp(now)));
    payload.insert("evseId".to_owned(), json!(evse));
    payload.insert("chargingSchedule".to_owned(), schedule);
    if protocol == Protocol::V21 {
        payload.insert("selectedChargingScheduleId".to_owned(), json!(selected));
    }
    Value::Object(payload)
}

/// The first `chargingSchedule` of a profile.
fn first_schedule(profile: &Value) -> Option<&Value> {
    profile.get("chargingSchedule")?.as_array()?.first()
}

impl Station2Actor {
    // ---- switches -----------------------------------------------------------------

    /// `ISO15118Ctrlr.Enabled`.
    pub(super) fn iso_enabled(&self) -> bool {
        self.dm.station_text(ISO15118, "Enabled", None) == "true"
    }

    /// `V2XChargingCtrlr.Enabled` of `evse` (OCPP 2.1; always `false` on 2.0.1).
    pub(super) fn iso_v2x_enabled(&self, evse: u32) -> bool {
        self.dm.evse_text(V2X, "Enabled", None, evse) == "true"
    }

    /// The ISO 15118 EV of the battery model on `evse`, when the EV and the station speak
    /// ISO 15118. A battery in a swap slot is not an ISO 15118 EV (S04).
    fn iso_ev(&self, evse: u32) -> Option<EvConfig> {
        self.config
            .ev
            .filter(|ev| ev.iso15118.is_on())
            .filter(|_| self.iso_enabled() && !self.slot_holds_battery(evse))
    }

    fn iso_plugged(&self, evse: u32) -> bool {
        self.evse(evse)
            .is_some_and(|e| e.connectors.iter().any(|c| c.ev_connected))
    }

    /// How many charging schedules a `TxProfile` for `evse` may carry: three for a scheduled
    /// ISO 15118 transaction that sent its needs, one otherwise (K01.FR.34, K19.FR.07).
    pub(super) fn iso_tx_schedules(&self, evse: u32) -> usize {
        let dynamic = self.protocol() == Protocol::V21
            && self.iso_ev(evse).is_some_and(|ev| {
                ev.iso15118 == EvIso15118::Iso20 && ev.control_mode == EvControlMode::Dynamic
            });
        let negotiated = self
            .active_tx(evse)
            .and_then(|tx| tx.iso15118.as_ref())
            .is_some_and(|iso| iso.needs_at.is_some());
        if self.iso_ev(evse).is_some() && negotiated && !dynamic {
            MAX_ISO_SCHEDULES
        } else {
            1
        }
    }

    // ---- Authorize ------------------------------------------------------------------

    /// Remembers the `allowedEnergyTransfer` of an `Authorize` answer for `token`.
    pub(super) fn iso_note_allowed(&mut self, token: &IdTokenRef, allowed: Option<&[String]>) {
        let key = token.id_token.clone();
        self.iso.allowed.retain(|(id, _)| *id != key);
        if let Some(allowed) = allowed {
            let allowed = energy_transfers(allowed.iter().map(String::as_str));
            self.iso.allowed.push_back((key, allowed));
            while self.iso.allowed.len() > MAX_ALLOWED {
                self.iso.allowed.pop_front();
            }
        }
    }

    fn iso_allowed_for(&self, token: Option<&IdTokenRef>) -> Vec<String> {
        token
            .and_then(|token| {
                self.iso
                    .allowed
                    .iter()
                    .rev()
                    .find(|(id, _)| *id == token.id_token)
            })
            .map(|(_, allowed)| allowed.clone())
            .unwrap_or_default()
    }

    // ---- Q01.FR.02 ------------------------------------------------------------------

    /// The `additionalInfo` the token of an ISO 15118-20 transaction on `evse` carries on OCPP
    /// 2.1 with `V2XChargingCtrlr.Enabled` (Q01.FR.02).
    pub(super) fn iso_token_info(&self, evse: u32) -> Option<AdditionalInfo> {
        let ev = self.iso_ev(evse)?;
        let ready = self.protocol() == Protocol::V21
            && ev.iso15118 == EvIso15118::Iso20
            && self.iso_v2x_enabled(evse)
            && self.iso_plugged(evse);
        ready.then(|| AdditionalInfo {
            additional_id_token: evccid(&self.config.charge_point_id, evse, ev.iso15118),
            kind: "EVCCID".to_owned(),
            custom_data: None,
        })
    }

    // ---- charging needs -------------------------------------------------------------

    /// A `TransactionEvent` of `evse` was queued: when it made the transaction send its token
    /// with the EV connected, the EV hands over its charging needs (once per transaction).
    pub(super) fn iso_after_tx_event(&mut self, evse: u32) {
        let Some(ev) = self.iso_ev(evse) else {
            return;
        };
        let now = self.clock.now_utc();
        let offline = self.link.conn.is_none();
        let allowed = self.iso_allowed_for(self.active_tx(evse).and_then(|tx| tx.token.as_ref()));
        let Some(tx) = self.active_tx_mut(evse) else {
            return;
        };
        if !(tx.token_sent && tx.ev_connected)
            || tx
                .iso15118
                .as_ref()
                .is_some_and(|iso| iso.needs_at.is_some())
        {
            return;
        }
        let iso = tx.iso15118.get_or_insert_with(IsoTx::default);
        iso.needs_at = Some(now);
        iso.needs_offline = offline;
        iso.needs_pending = true;
        // A list the CSMS sent for this transaction (NotifyAllowedEnergyTransfer) wins over
        // the one of the token's Authorize answer.
        if iso.allowed_energy_transfer.is_empty() {
            iso.allowed_energy_transfer = allowed;
        }
        iso.departure = ev
            .departure_s
            .and_then(|s| now.checked_add_signed(TimeDelta::seconds(i64::from(s))));
        self.mark_dirty();
        self.iso_flush_needs();
    }

    /// Sends the charging needs that wait, each once the events of its transaction are
    /// delivered. Called after a delivered `TransactionEvent` and after a (re)connect.
    pub(super) fn iso_flush_needs(&mut self) {
        if self.link.conn.is_none()
            || self
                .may_send("NotifyEVChargingNeeds", Origin2::Station)
                .is_err()
        {
            return;
        }
        let ready: Vec<u32> = self
            .active_tx_evses()
            .into_iter()
            .filter(|evse| {
                self.active_tx(*evse).is_some_and(|tx| {
                    tx.iso15118.as_ref().is_some_and(|iso| iso.needs_pending)
                        && !self.queue_has_messages_for(Some(&tx.id.0))
                })
            })
            .collect();
        for evse in ready {
            self.iso_send_needs(evse, None);
        }
    }

    fn iso_needs_input(&self, evse: u32) -> Option<NeedsInput> {
        let ev = self.iso_ev(evse)?;
        let tx = self.active_tx(evse)?;
        let iso = tx.iso15118.as_ref()?;
        // The SoC follows the energy the EV keeps: imported minus exported.
        let soc = (f64::from(ev.initial_soc)
            + 100.0 * (tx.energy_wh - tx.export_wh) / f64::from(ev.battery_wh))
        .clamp(0.0, 100.0);
        Some(NeedsInput {
            protocol: self.protocol(),
            ev,
            evse,
            soc,
            target_soc: iso.target_soc.unwrap_or(ev.target_soc),
            nominal_power_w: self.config.nominal_power_w,
            voltage_v: self.config.voltage_v,
            phases: self.config.phases.clamp(1, 3),
            max_schedule_tuples: u32::try_from(self.smart_period_limit()).unwrap_or(u32::MAX),
            departure: iso.departure,
            timestamp: iso.needs_at.filter(|_| iso.needs_offline),
            v2x_enabled: self.iso_v2x_enabled(evse),
            allowed: iso.allowed_energy_transfer.clone(),
        })
    }

    /// Sends `NotifyEVChargingNeeds` for the transaction on `evse`.
    fn iso_send_needs(&mut self, evse: u32, reply: Option<Reply2>) {
        let Some(input) = self.iso_needs_input(evse) else {
            if let Some(reply) = reply {
                let _ = reply.send(Err(not_iso(evse)));
            }
            return;
        };
        let payload = input.payload();
        let tx_id = self.active_tx(evse).map(|tx| tx.id.0.clone());
        if let Some(iso) = self.active_tx_mut(evse).and_then(|tx| tx.iso15118.as_mut()) {
            iso.needs_pending = false;
            iso.needs_status = Some("Pending".to_owned());
            iso.requested_energy_transfer = Some(input.requested().to_owned());
        }
        self.mark_dirty();
        self.call_raw(
            Origin2::Station,
            "NotifyEVChargingNeeds",
            payload,
            true,
            Box::new(move |actor, result| {
                actor.iso_on_needs_answer(evse, tx_id.as_deref(), &result);
                if let Some(reply) = reply {
                    let _ = reply.send(
                        result
                            .map(|payload| Outcome2::Response { payload })
                            .map_err(call_failure),
                    );
                }
            }),
        );
    }

    fn iso_on_needs_answer(
        &mut self,
        evse: u32,
        tx_id: Option<&str>,
        result: &Result<Value, CallError>,
    ) {
        let same_tx = self
            .active_tx(evse)
            .is_some_and(|tx| Some(tx.id.0.as_str()) == tx_id);
        if !same_tx {
            return;
        }
        let status = match result {
            Ok(answer) => answer
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("Rejected")
                .to_owned(),
            Err(
                CallError::Closed { .. }
                | CallError::NotConnected
                | CallError::NotRegistered { .. },
            ) => {
                // Not answered: sent again on the next connection.
                if let Some(iso) = self.active_tx_mut(evse).and_then(|tx| tx.iso15118.as_mut()) {
                    iso.needs_pending = true;
                    iso.needs_offline = true;
                    iso.needs_status = None;
                }
                self.mark_dirty();
                return;
            }
            Err(error) => {
                self.log(
                    LogLevel::Warn,
                    format!("NotifyEVChargingNeeds on EVSE {evse} failed: {error}"),
                );
                "Failed".to_owned()
            }
        };
        self.log(
            LogLevel::Info,
            format!("NotifyEVChargingNeeds on EVSE {evse}: {status}"),
        );
        if let Some(iso) = self.active_tx_mut(evse).and_then(|tx| tx.iso15118.as_mut()) {
            iso.needs_status = Some(status.clone());
        }
        self.mark_dirty();
        // K18.FR.23, K19.FR.16, Q01.FR.06: no service renegotiation is offered (Q01.FR.05).
        // Only an ISO 15118-20 session ends: for ISO 15118-2, Rejected means no schedule comes
        // (K15.FR.04), as on 2.0.1.
        let v2x_session = self.protocol() == Protocol::V21
            && self
                .iso_ev(evse)
                .is_some_and(|ev| ev.iso15118 == EvIso15118::Iso20);
        if status == "Rejected" && v2x_session {
            self.log(
                LogLevel::Warn,
                format!("EVSE {evse}: the CSMS rejected the requested energy transfer"),
            );
            if let Err(error) = self.end_transaction(
                evse,
                StopReason::ReqEnergyTransferRejected,
                TriggerReason::AbnormalCondition,
            ) {
                self.log(LogLevel::Warn, format!("transaction not ended: {error}"));
            }
        }
    }

    /// `Command2::EvChargingNeeds`: the EV announces a new departure time or target SoC and
    /// sends its needs again (K20.FR.01). Completes with the answer; with `Done` when the
    /// needs wait for the connection or for the transaction's events.
    pub(super) fn cmd_ev_charging_needs(
        &mut self,
        evse: u32,
        departure_s: Option<u32>,
        target_soc: Option<u8>,
        reply: Reply2,
    ) {
        if let Err(error) = self.check_ev_charging_needs(evse, target_soc) {
            let _ = reply.send(Err(error));
            return;
        }
        self.settle_tx_meters();
        let was_full = self.iso_target_stopped(evse);
        let now = self.clock.now_utc();
        let offline = self.link.conn.is_none();
        let allowed = self.iso_allowed_for(self.active_tx(evse).and_then(|tx| tx.token.as_ref()));
        if let Some(tx) = self.active_tx_mut(evse) {
            let iso = tx.iso15118.get_or_insert_with(IsoTx::default);
            if iso.allowed_energy_transfer.is_empty() {
                iso.allowed_energy_transfer = allowed;
            }
            if let Some(target) = target_soc {
                iso.target_soc = Some(target);
            }
            if let Some(seconds) = departure_s {
                iso.departure = now.checked_add_signed(TimeDelta::seconds(i64::from(seconds)));
            }
            iso.needs_at = Some(now);
            iso.needs_offline = offline;
            iso.needs_pending = true;
        }
        self.mark_dirty();
        // A higher target lets an EV that stopped at the old one charge again.
        if was_full && !self.iso_target_stopped(evse) {
            self.set_charging_state_internal(
                evse,
                ChargingState::Charging,
                TriggerReason::ChargingStateChanged,
            );
        }
        let waits = self
            .active_tx(evse)
            .is_some_and(|tx| self.queue_has_messages_for(Some(&tx.id.0)));
        if offline
            || waits
            || self
                .may_send("NotifyEVChargingNeeds", Origin2::Station)
                .is_err()
        {
            let _ = reply.send(Ok(Outcome2::Done));
            return;
        }
        self.iso_send_needs(evse, Some(reply));
    }

    fn check_ev_charging_needs(
        &self,
        evse: u32,
        target_soc: Option<u8>,
    ) -> Result<(), StationError> {
        if self.evse(evse).is_none() {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        }
        if target_soc.is_some_and(|soc| soc == 0 || soc > 100) {
            return Err(StationError::InvalidArgument(
                "target_soc must be 1 to 100".to_owned(),
            ));
        }
        if self.slot_holds_battery(evse) {
            return Err(StationError::InvalidState {
                connector: None,
                reason: format!("EVSE {evse} holds a swap battery, which does not speak ISO 15118"),
            });
        }
        if self.iso_ev(evse).is_none() {
            return Err(StationError::InvalidState {
                connector: None,
                reason:
                    "the EV does not speak ISO 15118: set --ev-iso15118 and ISO15118Ctrlr.Enabled"
                        .to_owned(),
            });
        }
        match self.active_tx(evse) {
            // The first needs follow the token (K15.FR.16, K18.FR.16); before it went out there
            // is nothing to renegotiate.
            Some(tx) if tx.ev_connected && !tx.token_sent => Err(StationError::InvalidState {
                connector: None,
                reason: format!(
                    "the transaction on EVSE {evse} has not sent its idToken yet: authorize first"
                ),
            }),
            Some(tx) if tx.ev_connected => Ok(()),
            _ => Err(not_iso(evse)),
        }
    }

    /// The transaction on `evse` is suspended because the EV reached its target.
    fn iso_target_stopped(&self, evse: u32) -> bool {
        self.active_tx(evse)
            .is_some_and(|tx| tx.charging_state == ChargingState::SuspendedEv)
            && self.ev_charge(evse).is_some_and(EvCharge::target_reached)
    }

    // ---- EV schedule ------------------------------------------------------------------

    /// A `TxProfile` was accepted for the transaction on `evse`: once its needs went out, the
    /// EV reports the schedule it follows with `NotifyEVChargingSchedule`.
    pub(super) fn iso_after_tx_profile(&mut self, evse: u32, profile: &Value) {
        let Some(ev) = self.iso_ev(evse) else {
            return;
        };
        let negotiated = self
            .active_tx(evse)
            .and_then(|tx| tx.iso15118.as_ref())
            .is_some_and(|iso| iso.needs_status.is_some());
        let Some(first) = first_schedule(profile).filter(|_| negotiated) else {
            return;
        };
        let Ok(first) = serde_json::from_value::<ChargingSchedule>(first.clone()) else {
            return;
        };
        let protocol = self.protocol();
        let dynamic = protocol == Protocol::V21
            && ev.iso15118 == EvIso15118::Iso20
            && ev.control_mode == EvControlMode::Dynamic;
        let schedule = if dynamic {
            // K19.FR.10: the EV follows the CSMS schedule.
            first_schedule(profile).cloned()
        } else {
            self.iso_ev_schedule(evse, &first)
        };
        let Some(schedule) = schedule else {
            return;
        };
        let payload = schedule_payload(protocol, evse, schedule, first.id, self.clock.now_utc());
        self.call_raw(
            Origin2::Station,
            "NotifyEVChargingSchedule",
            payload,
            true,
            Box::new(move |actor, result| {
                let text = match result {
                    Ok(answer) => answer
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_owned(),
                    Err(error) => format!("failed: {error}"),
                };
                actor.log(
                    LogLevel::Info,
                    format!("NotifyEVChargingSchedule on EVSE {evse}: {text}"),
                );
            }),
        );
    }

    /// The composite schedule of `evse` in the unit and the length of `selected`.
    fn iso_ev_schedule(&self, evse: u32, selected: &ChargingSchedule) -> Option<Value> {
        let duration = selected
            .duration
            .filter(|duration| *duration > 0)
            .unwrap_or(DEFAULT_SCHEDULE_S)
            .min(MAX_COMPOSITE_DURATION_S);
        let unit: ChargingRateUnit = selected.charging_rate_unit;
        let composite = self.sc_ev_schedule(evse, duration, unit)?;
        let mut periods = composite.charging_schedule_period;
        periods.truncate(MAX_COMPOSITE_PERIODS);
        let schedule = ChargingSchedule {
            id: selected.id,
            start_schedule: Some(composite.schedule_start),
            duration: Some(composite.duration),
            charging_rate_unit: composite.charging_rate_unit,
            charging_schedule_period: periods,
            min_charging_rate: None,
            custom_data: None,
        };
        serde_json::to_value(schedule).ok()
    }

    // ---- views ----------------------------------------------------------------------

    /// The value of a `ConnectedEV` variable of `evse`.
    pub(super) fn connected_ev_value(&self, evse: u32, var: ConnectedEvVar) -> String {
        let ev = self.iso_ev(evse).filter(|_| self.iso_plugged(evse));
        let Some(ev) = ev else {
            return if var == ConnectedEvVar::Available {
                "false".to_owned()
            } else {
                String::new()
            };
        };
        let agreed = if ev.iso15118 == EvIso15118::Iso20 && self.protocol() == Protocol::V21 {
            PROTOCOL_20
        } else {
            PROTOCOL_2
        };
        match var {
            ConnectedEvVar::Available => "true".to_owned(),
            ConnectedEvVar::VehicleId => evccid(&self.config.charge_point_id, evse, ev.iso15118),
            ConnectedEvVar::ProtocolAgreed => agreed.to_owned(),
            ConnectedEvVar::ProtocolSupportedByEv(1) => match ev.iso15118 {
                EvIso15118::Iso20 => PROTOCOL_20.to_owned(),
                EvIso15118::Iso2 | EvIso15118::None => PROTOCOL_2.to_owned(),
            },
            ConnectedEvVar::ProtocolSupportedByEv(_) => match ev.iso15118 {
                EvIso15118::Iso20 => PROTOCOL_2.to_owned(),
                EvIso15118::Iso2 | EvIso15118::None => String::new(),
            },
            ConnectedEvVar::VehicleCertificate => String::new(),
        }
    }

    /// Mirrors the needs status of every transaction into the snapshot.
    pub(super) fn refresh_iso_views(&mut self) {
        let statuses: Vec<Option<String>> = self
            .state
            .evses
            .iter()
            .map(|entry| {
                self.active_tx(entry.id)
                    .and_then(|tx| tx.iso15118.as_ref())
                    .and_then(|iso| iso.needs_status.clone())
            })
            .collect();
        for (entry, status) in self.state.evses.iter_mut().zip(statuses) {
            entry.ev_needs_status = status;
        }
    }
}

fn not_iso(evse: u32) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: format!("no ISO 15118 transaction with a connected EV on EVSE {evse}"),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::ocpp::schema::SchemaRegistry;

    fn input(protocol: Protocol, iso: EvIso15118) -> NeedsInput {
        NeedsInput {
            protocol,
            ev: EvConfig {
                initial_soc: 20,
                target_soc: 80,
                iso15118: iso,
                ..EvConfig::new(60_000)
            },
            evse: 1,
            soc: 20.0,
            target_soc: 80,
            nominal_power_w: 11_000,
            voltage_v: 230,
            phases: 3,
            max_schedule_tuples: 24,
            departure: None,
            timestamp: None,
            v2x_enabled: false,
            allowed: Vec::new(),
        }
    }

    fn at(second: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + second, 0).unwrap()
    }

    fn valid(protocol: Protocol, action: &str, payload: &Value) {
        SchemaRegistry::for_protocol(protocol)
            .unwrap()
            .validate_request(action, payload)
            .unwrap_or_else(|error| panic!("{action} {payload}: {error:?}"));
    }

    #[test]
    fn iso_15118_2_needs_carry_ac_parameters_on_both_versions() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut needs = input(protocol, EvIso15118::Iso2);
            needs.departure = Some(at(3600));
            let payload = needs.payload();
            valid(protocol, "NotifyEVChargingNeeds", &payload);
            assert_eq!(payload["evseId"], 1);
            assert_eq!(payload["maxScheduleTuples"], 24);
            let charging = &payload["chargingNeeds"];
            assert_eq!(charging["requestedEnergyTransfer"], "AC_three_phase");
            assert_eq!(charging["departureTime"], "2027-01-15T09:00:00Z");
            assert_eq!(
                charging["acChargingParameters"],
                json!({"energyAmount": 36_000, "evMinCurrent": 6, "evMaxCurrent": 16, "evMaxVoltage": 230})
            );
            assert!(charging.get("v2xChargingParameters").is_none());
            assert!(charging.get("controlMode").is_none());
            assert_eq!(
                charging.get("availableEnergyTransfer").is_some(),
                protocol == Protocol::V21
            );
        }
    }

    #[test]
    fn iso_15118_20_needs_carry_v2x_parameters_on_2_1_only() {
        let mut needs = input(Protocol::V21, EvIso15118::Iso20);
        needs.soc = 30.0;
        needs.ev.min_soc = 40;
        needs.ev.control_mode = EvControlMode::Dynamic;
        needs.timestamp = Some(at(0));
        let payload = needs.payload();
        valid(Protocol::V21, "NotifyEVChargingNeeds", &payload);
        let charging = &payload["chargingNeeds"];
        assert!(charging.get("acChargingParameters").is_none());
        assert_eq!(charging["controlMode"], "DynamicControl");
        assert_eq!(
            charging["availableEnergyTransfer"],
            json!(["AC_three_phase"])
        );
        let v2x = &charging["v2xChargingParameters"];
        assert_eq!(v2x["evTargetEnergyRequest"], 30_000.0);
        assert_eq!(v2x["evMinEnergyRequest"], 6_000.0);
        assert_eq!(v2x["evMaxEnergyRequest"], 42_000.0);
        assert_eq!(v2x["maxChargePower"], 11_000);
        assert_eq!(v2x["targetSoC"], 80);
        assert!(v2x.get("maxDischargePower").is_none());
        assert_eq!(payload["timestamp"], "2027-01-15T08:00:00Z");
        // 2.0.1 has no ISO 15118-20 form and no timestamp: the EV falls back to -2.
        let mut old = needs.clone();
        old.protocol = Protocol::V201;
        let payload = old.payload();
        valid(Protocol::V201, "NotifyEVChargingNeeds", &payload);
        assert!(payload.get("timestamp").is_none());
        assert!(
            payload["chargingNeeds"]
                .get("acChargingParameters")
                .is_some()
        );
    }

    #[test]
    fn a_bidirectional_ev_requests_ac_bpt_only_when_allowed_and_enabled() {
        let mut needs = input(Protocol::V21, EvIso15118::Iso20);
        needs.ev.max_discharge_w = Some(5000);
        needs.ev.min_soc = 10;
        let charging = needs.payload()["chargingNeeds"].clone();
        assert_eq!(charging["requestedEnergyTransfer"], "AC_three_phase");
        assert_eq!(
            charging["availableEnergyTransfer"],
            json!(["AC_three_phase", "AC_BPT"])
        );
        let v2x = &charging["v2xChargingParameters"];
        assert_eq!(v2x["maxDischargePower"], 5000);
        assert_eq!(v2x["evMinV2XEnergyRequest"], -6_000.0);
        assert_eq!(v2x["evMaxV2XEnergyRequest"], 48_000.0);
        needs.allowed = vec!["AC_BPT".to_owned()];
        assert_eq!(needs.requested(), "AC_three_phase");
        needs.v2x_enabled = true;
        assert_eq!(needs.requested(), "AC_BPT");
        valid(Protocol::V21, "NotifyEVChargingNeeds", &needs.payload());
        // A single-phase station charges with AC_single_phase.
        needs.phases = 1;
        needs.allowed.clear();
        assert_eq!(needs.requested(), "AC_single_phase");
    }

    #[test]
    fn schedule_payloads_match_the_schemas() {
        let schedule = json!({
            "id": 7,
            "chargingRateUnit": "W",
            "startSchedule": "2027-01-15T08:00:00Z",
            "duration": 3600,
            "chargingSchedulePeriod": [{"startPeriod": 0, "limit": 3000.0}],
        });
        let payload = schedule_payload(Protocol::V21, 1, schedule.clone(), 7, at(0));
        valid(Protocol::V21, "NotifyEVChargingSchedule", &payload);
        assert_eq!(payload["selectedChargingScheduleId"], 7);
        let payload = schedule_payload(Protocol::V201, 1, schedule, 7, at(0));
        valid(Protocol::V201, "NotifyEVChargingSchedule", &payload);
        assert!(payload.get("selectedChargingScheduleId").is_none());
    }

    #[test]
    fn the_transaction_state_round_trips_and_stays_small() {
        assert_eq!(serde_json::to_value(IsoTx::default()).unwrap(), json!({}));
        let state = IsoTx {
            needs_at: Some(at(0)),
            needs_offline: true,
            needs_pending: false,
            needs_status: Some("Accepted".to_owned()),
            requested_energy_transfer: Some("AC_three_phase".to_owned()),
            allowed_energy_transfer: vec!["AC_BPT".to_owned()],
            target_soc: Some(70),
            departure: Some(at(3600)),
        };
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<IsoTx>(&text).unwrap(), state);
        // Missing fields take their defaults.
        assert_eq!(
            serde_json::from_value::<IsoTx>(json!({"needs_status": "Rejected"})).unwrap(),
            IsoTx {
                needs_status: Some("Rejected".to_owned()),
                ..IsoTx::default()
            }
        );
    }

    #[test]
    fn needs_unanswered_before_a_restart_are_sent_again() {
        let mut state = IsoTx {
            needs_at: Some(at(0)),
            needs_status: Some("Pending".to_owned()),
            requested_energy_transfer: Some("AC_BPT".to_owned()),
            ..IsoTx::default()
        };
        state.resume_unanswered();
        assert!(state.needs_pending && state.needs_offline);
        assert_eq!(state.needs_status, None);
        // An answered request stays as it is.
        let mut answered = IsoTx {
            needs_at: Some(at(0)),
            needs_status: Some("Accepted".to_owned()),
            ..IsoTx::default()
        };
        let before = answered.clone();
        answered.resume_unanswered();
        assert_eq!(answered, before);
    }

    #[test]
    fn allowed_energy_transfers_are_bounded_and_unique() {
        let many: Vec<String> = (0..100).map(|i| format!("T{i}")).collect();
        let kept = energy_transfers(many.iter().map(String::as_str));
        assert_eq!(kept.len(), MAX_TRANSFERS);
        assert_eq!(kept.first().map(String::as_str), Some("T0"));
        assert_eq!(
            energy_transfers(["AC_BPT", "AC_three_phase", "AC_BPT"]),
            ["AC_BPT", "AC_three_phase"]
        );
    }

    #[test]
    fn evccids_are_stable_and_shaped_per_version() {
        let two = evccid("CP-001", 1, EvIso15118::Iso2);
        assert_eq!(two.len(), 12);
        assert!(two.starts_with("02") && two.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(two, evccid("CP-001", 1, EvIso15118::Iso2));
        assert_ne!(two, evccid("CP-001", 2, EvIso15118::Iso2));
        let twenty = evccid("CP-001", 1, EvIso15118::Iso20);
        assert_eq!(twenty.len(), 17);
        assert!(twenty.starts_with("KRB"));
    }
}
