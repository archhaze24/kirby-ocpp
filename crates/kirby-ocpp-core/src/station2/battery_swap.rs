//! OCPP 2.1 battery swap (S01 to S04): the station is a battery swap station whose EVSEs are
//! battery slots.
//!
//! The mode is on while `BatterySwapCtrlr.Enabled` is `true` (an emulator variable, `false`
//! by default); `TxStartPoint` and `TxStopPoint` then read `EVConnected` and are read-only
//! (S04.FR.08/09). A battery in a slot is an EV plugged into its connector: the connector is
//! `Occupied` while a battery is in, `Available` while the slot is empty. Each battery has a
//! serial number, a state of charge, a state of health and a capacity; they are persisted.
//!
//! * A battery put into a slot (by the operator, [`Command2::BatteryIn`], or by a driver
//!   during a swap) is reported with `NotifyEvent` `AvailabilityState` `Occupied` and charged
//!   in a transaction of its own: `Started` with `CablePluggedIn`, `EVConnected` and the token
//!   `BatterySwapCtrlr.IdToken` (`Central`), or `""` with `NoAuthorization` when that is
//!   empty (S04.FR.01-03). The SoC grows with the energy, is sent as a `SoC` meter value
//!   (S04.FR.04) and makes the battery eligible for a swap at `TargetSoc` (S04.FR.05). At
//!   `MaxSoc` energy stops: `Updated` with `SuspendedEVSE` and `EnergyLimitReached`; the
//!   transaction stays (S04.FR.06). Taking the battery out ends it with `EVCommunicationLost`,
//!   `EVDisconnected` and `Idle` (S04.FR.07). After a reboot each slot with a battery starts
//!   a new transaction (S04.FR.11).
//! * A swap ([`Command2::BatterySwap`]) is authorized locally with `Authorize` (S01) or by the
//!   CSMS with `RequestBatterySwap` (S02, `Rejected` with `NoBatteryAvailable` when no battery
//!   is eligible). Without a battery inserted within `Timeout[In]` the authorization ends
//!   (S01.FR.02, S02.FR.05). The driver's batteries go into empty slots (`BatterySwap`
//!   `BatteryIn`, S03.FR.01/02), as many charged batteries are offered and taken out
//!   (`BatteryOut`, S03.FR.03/04), or reported with `BatteryOutTimeout` after `Timeout[Out]`
//!   (S03.FR.06). One swap runs at a time.
//!
//! `BatterySwap` and `NotifyEvent` requests go out in order; `BatterySwap` waits while the
//! station is offline (at most [`MAX_OUTBOX`] requests, the oldest dropped first) and
//! survives a restart.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::actor::{Station2Actor, TimerKey2};
use super::authorization::AuthDecision;
use super::command::{Command2, Outcome2};
use super::device_model::{BATTERY_SWAP, DeviceModel, Dflt, SetFailure, VarSpec};
use super::link::sanitize;
use super::tariff::NEXT_EVENT_ID;
use super::types::{IdTokenRef, Origin2, Reply2};
use crate::config::EvConfig;
use crate::error::{CallError, StationError};
use crate::ocpp::Protocol;
use crate::ocpp::frame::ErrorCode;
use crate::ocpp::responder::ReplyHandle;
use crate::ocpp::v2::messages::{ConnectorStatus, Mutability, TriggerReason};
use crate::ocpp::v2::types::{ChargingState, Component, IdTokenType, StopReason, Variable};
use crate::platform::time::{self, Instant};
use crate::station::LogLevel;

/// The CSMS action that asks for a swap.
pub(super) const REQUEST_BATTERY_SWAP: &str = "RequestBatterySwap";
const BATTERY_SWAP_ACTION: &str = "BatterySwap";
const NOTIFY_EVENT: &str = "NotifyEvent";
/// Most `BatterySwap` and `NotifyEvent` requests waiting to be sent.
pub(super) const MAX_OUTBOX: usize = 64;
/// Longest battery serial number (the schema limit).
const MAX_SERIAL: usize = 50;
/// The capacity of a battery that names none and of a station without `--ev-battery-wh`.
const DEFAULT_BATTERY_WH: u32 = 2_000;
const NO_BATTERY: &str = "NoBatteryAvailable";

/// A `BatteryCartridge` variable of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CartridgeVar {
    Available,
    Soc,
    Soh,
    WorkingMode,
}

/// A battery put into a slot: by the operator ([`Command2::BatteryIn`]) or by a driver during
/// a swap ([`Command2::BatterySwap`]).
///
/// [`Command2::BatteryIn`]: super::Command2::BatteryIn
/// [`Command2::BatterySwap`]: super::Command2::BatterySwap
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatteryInput {
    /// 1 to 50 characters.
    pub serial: String,
    /// State of charge, 0 to 100.
    pub soc: u8,
    /// State of health, 0 to 100 (default 100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soh: Option<u8>,
    /// Default: `--ev-battery-wh`, else 2000 Wh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_wh: Option<u32>,
}

/// A battery in a slot, as the state file keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredBattery {
    pub evse: u32,
    pub serial: String,
    pub soc: u8,
    pub soh: u8,
    pub capacity_wh: u32,
}

/// The battery swap state of the state file (format version 5).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BatterySwapPersist {
    /// The batteries in the slots, one per EVSE at most.
    pub batteries: Vec<StoredBattery>,
    /// The `requestId` of the next swap authorized at the station.
    pub next_request_id: i32,
    /// `BatterySwap` requests not delivered yet, oldest first.
    pub pending: Vec<Value>,
    /// The swap whose batteries were offered and not taken yet: the next start reports them
    /// with `BatteryOutTimeout`.
    pub offered: Option<OfferedSwap>,
}

/// A swap in its offered phase, as the state file keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfferedSwap {
    pub request_id: i32,
    /// The `IdTokenType` of the swap, as sent in `BatterySwap`.
    pub id_token: Value,
    /// The slots of the offered batteries.
    pub slots: Vec<u32>,
}

/// A battery in a slot, as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryView {
    pub evse: u32,
    pub serial: String,
    pub soc: u8,
    pub soh: u8,
    pub capacity_wh: u32,
    /// Charged to `TargetSoc` in a usable slot, and not just returned by the driver.
    pub eligible: bool,
}

/// The swap in progress, as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwapView {
    pub request_id: i32,
    /// Asked for with `RequestBatterySwap`.
    pub remote: bool,
    /// `waiting_for_batteries` or `offered`.
    pub phase: String,
    /// The slots the driver's batteries went into.
    pub inserted: Vec<u32>,
    /// The slots of the batteries offered in exchange.
    pub offered: Vec<u32>,
    /// When `Timeout[In]` or `Timeout[Out]` ends the phase; none without a timeout.
    pub until: Option<DateTime<Utc>>,
}

/// The battery swap part of the snapshot.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BatterySwapView {
    /// `BatterySwapCtrlr.Enabled` on an OCPP 2.1 station.
    pub enabled: bool,
    pub batteries: Vec<BatteryView>,
    pub swap: Option<SwapView>,
    /// `BatterySwap` and `NotifyEvent` requests waiting to be sent.
    pub pending_messages: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    WaitingIn,
    Offered(Vec<u32>),
}

#[derive(Debug, Clone)]
struct Session {
    request_id: i32,
    token: IdTokenRef,
    remote: bool,
    phase: Phase,
    inserted: Vec<u32>,
    until: Option<(Instant, DateTime<Utc>)>,
}

#[derive(Debug, Clone)]
struct Outgoing {
    seq: u64,
    action: &'static str,
    payload: Value,
}

/// The batteries, the swap in progress and the requests to send.
#[derive(Debug, Default)]
pub(crate) struct SwapState {
    batteries: BTreeMap<u32, StoredBattery>,
    next_request_id: i32,
    session: Option<Session>,
    outbox: VecDeque<Outgoing>,
    /// Requests handed to the connection and not answered yet, by `seq`: the state file
    /// keeps them until the answer.
    in_flight: BTreeMap<u64, Outgoing>,
    next_seq: u64,
}

/// What a `battery_swap` command asks for.
struct SwapRequest {
    token: Option<IdTokenRef>,
    batteries: Vec<BatteryInput>,
    take: bool,
}

fn battery_data(battery: &StoredBattery) -> Value {
    json!({
        "evseId": battery.evse,
        "serialNumber": battery.serial,
        "soC": battery.soc,
        "soH": battery.soh,
    })
}

fn rejected(reason: &str, info: &str) -> Outcome2 {
    Outcome2::Response {
        payload: json!({"status": "Rejected", "reason": reason, "info": info}),
    }
}

fn invalid_state(reason: impl Into<String>) -> StationError {
    StationError::InvalidState {
        connector: None,
        reason: reason.into(),
    }
}

impl DeviceModel {
    /// `BatterySwapCtrlr.Enabled` (an OCPP 2.1 variable; always off on 2.0.1).
    pub(super) fn swap_mode(&self) -> bool {
        self.station_text(BATTERY_SWAP, "Enabled", None) == "true"
    }

    /// `TxStartPoint` and `TxStopPoint` of a swap station: read-only `EVConnected`
    /// (S04.FR.08/09).
    pub(super) fn swap_point_spec(&self, spec: &VarSpec) -> Option<VarSpec> {
        if spec.component != "TxCtrlr"
            || !matches!(spec.variable, "TxStartPoint" | "TxStopPoint")
            || !self.swap_mode()
        {
            return None;
        }
        let mut fixed = *spec;
        fixed.mutability = Mutability::ReadOnly;
        fixed.values_list = Some("EVConnected");
        fixed.default = Dflt::Fixed("EVConnected");
        Some(fixed)
    }

    /// S04.FR.10: `MaxSoc` stays at or above `TargetSoc`.
    pub(super) fn check_swap_soc(&self, spec: &VarSpec, value: &str) -> Result<(), SetFailure> {
        if spec.component != BATTERY_SWAP {
            return Ok(());
        }
        let value: u32 = value.parse().unwrap_or(0);
        let target = self.uint(BATTERY_SWAP, "TargetSoc", None);
        let max = self.uint(BATTERY_SWAP, "MaxSoc", None);
        let info = match spec.variable {
            "TargetSoc" if value > max => format!("TargetSoc must not exceed MaxSoc ({max})"),
            "MaxSoc" if value < target => format!("MaxSoc must not be below TargetSoc ({target})"),
            _ => return Ok(()),
        };
        Err(SetFailure::Rejected {
            reason: "ValueOutOfRange",
            info,
        })
    }
}

impl Station2Actor {
    // ---- configuration -----------------------------------------------------------------

    fn require_swap(&self) -> Result<(), StationError> {
        if self.protocol() != Protocol::V21 {
            return Err(invalid_state("battery swap requires OCPP 2.1"));
        }
        if !self.dm.swap_mode() {
            return Err(invalid_state(
                "the station is not a battery swap station (BatterySwapCtrlr.Enabled)",
            ));
        }
        Ok(())
    }

    fn swap_soc(&self, variable: &str) -> u8 {
        u8::try_from(self.dm.uint(BATTERY_SWAP, variable, None).min(100)).unwrap_or(100)
    }

    /// The timeout of `instance` (`In` or `Out`); `None` for 0 (no timeout).
    fn swap_timeout(&self, instance: &str) -> Option<Duration> {
        let secs = self.dm.uint(BATTERY_SWAP, "Timeout", Some(instance));
        (secs > 0).then(|| Duration::from_secs(u64::from(secs)))
    }

    /// The token of the charging transactions (S04.FR.02/03).
    fn slot_token(&self) -> IdTokenRef {
        let token = self.dm.station_text(BATTERY_SWAP, "IdToken", None);
        if token.is_empty() {
            IdTokenRef::new("", IdTokenType::NoAuthorization)
        } else {
            IdTokenRef::new(token, IdTokenType::Central)
        }
    }

    /// `PlugIn` and `Unplug` act on cables; a swap station has battery slots.
    pub(super) fn swap_refuses_cable(&self) -> Result<(), StationError> {
        if self.protocol() == Protocol::V21 && self.dm.swap_mode() {
            return Err(invalid_state(
                "the station is a battery swap station: use battery_in, battery_out or battery_swap",
            ));
        }
        Ok(())
    }

    /// Turning `BatterySwapCtrlr.Enabled` on while an EVSE has a cable EV or a transaction is
    /// refused: a swap station takes no cables and fixes the stop point, so that EVSE could
    /// not be freed. Returns why, `None` when the change may go ahead.
    pub(super) fn swap_enable_refusal(
        &self,
        component: &Component,
        variable: &Variable,
        value: &str,
    ) -> Option<String> {
        let unnamed = |instance: Option<&String>| instance.is_none_or(String::is_empty);
        let enabling = self.protocol() == Protocol::V21
            && component.name == BATTERY_SWAP
            && component.evse.is_none()
            && unnamed(component.instance.as_ref())
            && variable.name == "Enabled"
            && unnamed(variable.instance.as_ref())
            && value == "true"
            && !self.dm.swap_mode();
        if !enabling {
            return None;
        }
        let busy = self.evses.iter().map(|e| e.id).find(|&evse| {
            self.active_tx(evse).is_some()
                || self
                    .evse(evse)
                    .is_some_and(|e| e.connectors.iter().any(|c| c.ev_connected))
        })?;
        Some(format!(
            "EVSE {busy} has a cable EV or a transaction: unplug the EV and let the transaction \
             end first"
        ))
    }

    // ---- batteries ---------------------------------------------------------------------

    /// The SoC of the battery in `evse` now.
    fn slot_soc(&self, evse: u32) -> Option<u8> {
        let battery = self.swap.batteries.get(&evse)?;
        Some(self.battery_tx_soc(evse).unwrap_or(battery.soc))
    }

    fn battery_now(&self, evse: u32) -> Option<StoredBattery> {
        let mut battery = self.swap.batteries.get(&evse)?.clone();
        battery.soc = self.slot_soc(evse).unwrap_or(battery.soc);
        Some(battery)
    }

    /// The charging transaction of `evse` ended: the battery keeps the SoC it reached.
    pub(super) fn battery_charged_to(&mut self, evse: u32, soc: u8) {
        if let Some(battery) = self.swap.batteries.get_mut(&evse) {
            battery.soc = soc;
        }
    }

    fn eligible(&self, evse: u32) -> bool {
        let returned = self
            .swap
            .session
            .as_ref()
            .is_some_and(|session| session.inserted.contains(&evse));
        !returned
            && self.connector_status(evse, 1) == Some(ConnectorStatus::Occupied)
            && self
                .slot_soc(evse)
                .is_some_and(|soc| soc >= self.swap_soc("TargetSoc"))
    }

    /// The slots with a battery that can be swapped, highest SoC first.
    fn eligible_slots(&self) -> Vec<u32> {
        let mut slots: Vec<(u8, u32)> = self
            .swap
            .batteries
            .keys()
            .filter(|evse| self.eligible(**evse))
            .filter_map(|evse| Some((self.slot_soc(*evse)?, *evse)))
            .collect();
        slots.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        slots.into_iter().map(|(_, evse)| evse).collect()
    }

    /// The slots a battery can go into, in id order.
    fn empty_slots(&self) -> Vec<u32> {
        self.evses
            .iter()
            .map(|e| e.id)
            .filter(|evse| {
                !self.swap.batteries.contains_key(evse)
                    && self.active_tx(*evse).is_none()
                    && self.connector_status(*evse, 1) == Some(ConnectorStatus::Available)
            })
            .collect()
    }

    fn check_input(&self, input: &BatteryInput) -> Result<(), StationError> {
        let length = input.serial.chars().count();
        if length == 0 || length > MAX_SERIAL {
            return Err(StationError::InvalidArgument(format!(
                "`serial` needs 1 to {MAX_SERIAL} characters"
            )));
        }
        if input.soc > 100 || input.soh.is_some_and(|soh| soh > 100) {
            return Err(StationError::InvalidArgument(
                "`soc` and `soh` are 0 to 100".to_owned(),
            ));
        }
        if input.capacity_wh == Some(0) {
            return Err(StationError::InvalidArgument(
                "`capacity_wh` must be 1 or more".to_owned(),
            ));
        }
        if let Some((evse, _)) = self
            .swap
            .batteries
            .iter()
            .find(|(_, battery)| battery.serial == input.serial)
        {
            return Err(StationError::InvalidArgument(format!(
                "battery {} is already in slot {evse}",
                sanitize(&input.serial)
            )));
        }
        Ok(())
    }

    fn stored(&self, evse: u32, input: BatteryInput) -> StoredBattery {
        StoredBattery {
            evse,
            serial: input.serial,
            soc: input.soc,
            soh: input.soh.unwrap_or(100),
            capacity_wh: input.capacity_wh.unwrap_or_else(|| {
                self.config
                    .ev
                    .map_or(DEFAULT_BATTERY_WH, |ev| ev.battery_wh.max(1))
            }),
        }
    }

    /// A swap battery sits in slot `evse` or charges in its transaction: the EV model of the
    /// station is not connected there.
    pub(super) fn slot_holds_battery(&self, evse: u32) -> bool {
        self.swap.batteries.contains_key(&evse)
            || self.active_tx(evse).is_some_and(|tx| tx.battery.is_some())
    }

    /// Puts `battery` into its (empty) slot: the connector becomes occupied.
    fn seat_battery(&mut self, battery: StoredBattery) -> Result<(), StationError> {
        let evse = battery.evse;
        self.plug(evse, true)?;
        self.log(
            LogLevel::Info,
            format!(
                "battery {} put into slot {evse} at {}%",
                sanitize(&battery.serial),
                battery.soc
            ),
        );
        self.swap.batteries.insert(evse, battery);
        self.mark_dirty();
        Ok(())
    }

    /// Starts the charging transaction of the battery in `evse` (S04.FR.01-03).
    fn start_slot_charging(&mut self, evse: u32) {
        let Some(battery) = self.swap.batteries.get(&evse) else {
            return;
        };
        // A swapped battery is not an ISO 15118 EV and does not discharge.
        let ev = EvConfig {
            initial_soc: battery.soc,
            target_soc: self.swap_soc("MaxSoc"),
            ..EvConfig::new(battery.capacity_wh.max(1))
        };
        let token = self.slot_token();
        if let Err(error) = self.begin_battery_transaction(evse, token, ev) {
            self.log(
                LogLevel::Warn,
                format!("slot {evse}: charging transaction not started: {error}"),
            );
        }
    }

    /// Takes the battery out of `evse`: its transaction ends (S04.FR.07) and the connector
    /// becomes available.
    fn unseat_battery(&mut self, evse: u32) -> Option<StoredBattery> {
        let battery = self.battery_now(evse)?;
        self.swap.batteries.remove(&evse);
        if let Err(error) = self.plug(evse, false) {
            self.log(LogLevel::Warn, format!("slot {evse}: {error}"));
        }
        self.on_ev_disconnected(evse);
        if self.active_tx(evse).is_some()
            && let Err(error) = self.end_transaction(
                evse,
                StopReason::EvDisconnected,
                TriggerReason::EvCommunicationLost,
            )
        {
            self.log(LogLevel::Warn, format!("slot {evse}: {error}"));
        }
        self.after_model_change();
        self.log(
            LogLevel::Info,
            format!(
                "battery {} taken out of slot {evse} at {}%",
                sanitize(&battery.serial),
                battery.soc
            ),
        );
        self.mark_dirty();
        Some(battery)
    }

    // ---- commands --------------------------------------------------------------------------

    /// Runs `BatteryIn`, `BatteryOut` and `BatterySwap`.
    pub(super) fn execute_battery_swap(&mut self, command: Command2, reply: Reply2) {
        match command {
            Command2::BatteryIn {
                evse,
                serial,
                soc,
                soh,
                capacity_wh,
            } => {
                let input = BatteryInput {
                    serial,
                    soc,
                    soh,
                    capacity_wh,
                };
                let _ = reply.send(self.battery_in(evse, input));
            }
            Command2::BatteryOut { evse } => {
                let _ = reply.send(self.battery_out(evse));
            }
            Command2::BatterySwap {
                id_token,
                token_type,
                batteries,
                take,
            } => {
                let token = id_token
                    .map(|id| IdTokenRef::new(id, token_type.unwrap_or(IdTokenType::Iso14443)));
                let request = SwapRequest {
                    token,
                    batteries,
                    take,
                };
                self.cmd_battery_swap(request, reply);
            }
            other => {
                let _ = reply.send(Err(StationError::NotImplemented {
                    command: other.name(),
                }));
            }
        }
    }

    /// `Command2::BatteryIn`: the operator puts a battery into the empty slot `evse`.
    fn battery_in(&mut self, evse: u32, input: BatteryInput) -> Result<Outcome2, StationError> {
        self.require_swap()?;
        self.check_input(&input)?;
        if self.evse(evse).is_none() {
            return Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )));
        }
        if !self.empty_slots().contains(&evse) {
            return Err(invalid_state(format!(
                "slot {evse} cannot take a battery (it holds one, or it is not available)"
            )));
        }
        let battery = self.stored(evse, input);
        self.seat_battery(battery)?;
        self.notify_slot(evse, "Occupied");
        self.start_slot_charging(evse);
        Ok(Outcome2::Response {
            payload: json!({
                "evse": evse,
                "transaction_id": self.active_tx(evse).map(|tx| tx.id.0.clone()),
            }),
        })
    }

    /// `Command2::BatteryOut`: the operator takes the battery out of slot `evse`.
    fn battery_out(&mut self, evse: u32) -> Result<Outcome2, StationError> {
        self.require_swap()?;
        if self.swap.session.as_ref().is_some_and(|session| {
            session.inserted.contains(&evse)
                || matches!(&session.phase, Phase::Offered(slots) if slots.contains(&evse))
        }) {
            return Err(invalid_state(format!(
                "slot {evse} takes part in the battery swap in progress"
            )));
        }
        let battery = self
            .unseat_battery(evse)
            .ok_or_else(|| invalid_state(format!("slot {evse} holds no battery")))?;
        self.notify_slot(evse, "Available");
        Ok(Outcome2::Response {
            payload: json!({
                "evse": evse,
                "serial": battery.serial,
                "soc": battery.soc,
                "soh": battery.soh,
            }),
        })
    }

    // ---- swap (S01-S03) ----------------------------------------------------------------

    fn next_request_id(&mut self) -> i32 {
        let id = self.swap.next_request_id.max(1);
        self.swap.next_request_id = id.checked_add(1).unwrap_or(1);
        self.mark_dirty();
        id
    }

    fn open_session(&mut self, request_id: i32, token: IdTokenRef, remote: bool) {
        let until = self.swap_timeout("In").map(|timeout| {
            (
                time::now() + timeout,
                self.clock.now_utc() + chrono::Duration::from_std(timeout).unwrap_or_default(),
            )
        });
        self.log(
            LogLevel::Info,
            format!(
                "battery swap {request_id} authorized for {}: waiting for the batteries",
                sanitize(&token.id_token)
            ),
        );
        self.swap.session = Some(Session {
            request_id,
            token,
            remote,
            phase: Phase::WaitingIn,
            inserted: Vec::new(),
            until,
        });
        self.arm_swap_timer();
    }

    /// `Command2::BatterySwap`.
    fn cmd_battery_swap(&mut self, request: SwapRequest, reply: Reply2) {
        if let Err(error) = self.check_swap_request(&request) {
            let _ = reply.send(Err(error));
            return;
        }
        let Some(token) = request.token.clone() else {
            let answer = self.continue_swap(request.batteries, request.take);
            let _ = reply.send(answer);
            return;
        };
        // S01 error handling, S03.FR.05: refused before the driver is asked for anything.
        match self.local_swap_refusal(request.batteries.len()) {
            Ok(None) => {}
            Ok(Some(outcome)) => {
                let _ = reply.send(Ok(outcome));
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
        self.authorize_asking_csms(token.clone(), None, move |actor, decision| {
            let answer = match decision {
                AuthDecision::Accepted(..) | AuthDecision::Offline { accepted: true, .. } => {
                    if actor.swap.session.is_some() {
                        Err(invalid_state("a battery swap is in progress"))
                    } else {
                        let id = actor.next_request_id();
                        actor.open_session(id, token, false);
                        let answer = actor.continue_swap(request.batteries, request.take);
                        // The slots changed while `Authorize` was out: nothing was sent yet.
                        if answer.is_err()
                            && actor
                                .swap
                                .session
                                .as_ref()
                                .is_some_and(|session| session.phase == Phase::WaitingIn)
                        {
                            actor.abandon_swap("the batteries do not fit");
                        }
                        answer
                    }
                }
                AuthDecision::Rejected { status, .. } => Ok(rejected(&status, "not authorized")),
                AuthDecision::Offline { .. } => Ok(rejected("Invalid", "not authorized")),
            };
            let _ = reply.send(answer);
        });
    }

    /// Why a local swap of `count` batteries cannot complete, checked before `Authorize`:
    /// fewer charged batteries than returned ones (at least one) refuses it (S03.FR.05), fewer
    /// empty slots is an error.
    fn local_swap_refusal(&self, count: usize) -> Result<Option<Outcome2>, StationError> {
        let charged = self.eligible_slots().len();
        if charged == 0 {
            return Ok(Some(rejected(NO_BATTERY, "no charged battery to swap")));
        }
        if charged < count {
            return Ok(Some(rejected(NO_BATTERY, "not enough charged batteries")));
        }
        let empty = self.empty_slots().len();
        if empty < count {
            return Err(invalid_state(format!(
                "not enough empty slots for the returned batteries: {count} needed, {empty} free"
            )));
        }
        Ok(None)
    }

    fn check_swap_request(&self, request: &SwapRequest) -> Result<(), StationError> {
        self.require_swap()?;
        if request.token.is_some() && self.swap.session.is_some() {
            return Err(invalid_state("a battery swap is in progress"));
        }
        if request.batteries.len() > self.evses.len() {
            return Err(StationError::InvalidArgument(format!(
                "at most {} batteries fit into the station",
                self.evses.len()
            )));
        }
        for (index, input) in request.batteries.iter().enumerate() {
            self.check_input(input)?;
            if request.batteries[..index]
                .iter()
                .any(|other| other.serial == input.serial)
            {
                return Err(StationError::InvalidArgument(format!(
                    "battery {} is named twice",
                    sanitize(&input.serial)
                )));
            }
        }
        Ok(())
    }

    /// Goes on with the swap in progress: the batteries go in, then (with `take`) the offered
    /// ones come out.
    fn continue_swap(
        &mut self,
        batteries: Vec<BatteryInput>,
        take: bool,
    ) -> Result<Outcome2, StationError> {
        let Some(session) = &self.swap.session else {
            return Err(invalid_state(
                "no battery swap is waiting: give `id_token`, or wait for RequestBatterySwap",
            ));
        };
        let request_id = session.request_id;
        let waiting = session.phase == Phase::WaitingIn;
        let mut inserted = Vec::new();
        if !batteries.is_empty() {
            if !waiting {
                return Err(invalid_state("the batteries of this swap are already in"));
            }
            match self.swap_in(batteries)? {
                Ok(seated) => inserted = seated,
                Err(outcome) => return Ok(outcome),
            }
        } else if waiting || !take {
            return Ok(self.swap_answer(request_id, &[], &[]));
        }
        let taken = if take { self.swap_out() } else { Vec::new() };
        Ok(self.swap_answer(request_id, &inserted, &taken))
    }

    fn swap_answer(
        &self,
        request_id: i32,
        inserted: &[StoredBattery],
        taken: &[StoredBattery],
    ) -> Outcome2 {
        let phase = match self.swap.session.as_ref().map(|session| &session.phase) {
            Some(Phase::WaitingIn) => "waiting_for_batteries",
            Some(Phase::Offered(_)) => "offered",
            None => "done",
        };
        let list = |batteries: &[StoredBattery]| {
            batteries
                .iter()
                .map(|battery| {
                    json!({
                        "evse": battery.evse,
                        "serial": battery.serial,
                        "soc": battery.soc,
                        "soh": battery.soh,
                    })
                })
                .collect::<Vec<_>>()
        };
        Outcome2::Response {
            payload: json!({
                "status": "Accepted",
                "request_id": request_id,
                "phase": phase,
                "in": list(inserted),
                "out": list(taken),
            }),
        }
    }

    /// S03.FR.01/02 and S04.FR.01: the driver's batteries go into empty slots and charged ones
    /// are offered. The inner `Err` is the refusal of S03.FR.05 (the swap ends).
    fn swap_in(
        &mut self,
        batteries: Vec<BatteryInput>,
    ) -> Result<Result<Vec<StoredBattery>, Outcome2>, StationError> {
        let count = batteries.len();
        let empty = self.empty_slots();
        if empty.len() < count {
            return Err(invalid_state(format!(
                "not enough empty slots for the returned batteries: {count} needed, {} free",
                empty.len()
            )));
        }
        let charged = self.eligible_slots();
        if charged.len() < count {
            let id = self
                .swap
                .session
                .take()
                .map_or(0, |session| session.request_id);
            self.arm_swap_timer();
            self.log(
                LogLevel::Warn,
                format!("battery swap {id} refused: not enough charged batteries"),
            );
            return Ok(Err(rejected(NO_BATTERY, "not enough charged batteries")));
        }
        let seated: Vec<StoredBattery> = empty
            .iter()
            .zip(batteries)
            .map(|(evse, input)| self.stored(*evse, input))
            .collect();
        self.send_battery_swap("BatteryIn", &seated);
        let offered: Vec<u32> = charged.into_iter().take(count).collect();
        for battery in &seated {
            let evse = battery.evse;
            self.seat_battery(battery.clone())?;
            self.notify_slot(evse, "Occupied");
            self.start_slot_charging(evse);
        }
        let until = self.swap_timeout("Out").map(|timeout| {
            (
                time::now() + timeout,
                self.clock.now_utc() + chrono::Duration::from_std(timeout).unwrap_or_default(),
            )
        });
        if let Some(session) = &mut self.swap.session {
            session.inserted = seated.iter().map(|battery| battery.evse).collect();
            session.phase = Phase::Offered(offered.clone());
            session.until = until;
        }
        self.log(
            LogLevel::Info,
            format!(
                "battery swap: batteries offered in slot(s) {}",
                offered
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        self.arm_swap_timer();
        Ok(Ok(seated))
    }

    /// S03.FR.03/04: the driver takes the offered batteries; the swap ends.
    fn swap_out(&mut self) -> Vec<StoredBattery> {
        let Some(session) = self.swap.session.take() else {
            return Vec::new();
        };
        self.arm_swap_timer();
        let Phase::Offered(slots) = &session.phase else {
            self.swap.session = Some(session);
            return Vec::new();
        };
        let taken: Vec<StoredBattery> = slots
            .iter()
            .filter_map(|evse| self.unseat_battery(*evse))
            .collect();
        self.send_battery_swap_for(&session, "BatteryOut", &taken);
        for battery in &taken {
            self.notify_slot(battery.evse, "Available");
        }
        self.log(
            LogLevel::Info,
            format!("battery swap {} done", session.request_id),
        );
        taken
    }

    /// `RequestBatterySwap` (S02): `Accepted` when a charged battery is there, else
    /// `Rejected` with `NoBatteryAvailable`, or with `NotEnabled` while the mode is off.
    pub(super) fn on_request_battery_swap(&mut self, payload: &Value, reply: ReplyHandle) {
        let token = payload
            .get("idToken")
            .cloned()
            .and_then(|token| serde_json::from_value(token).ok())
            .map(IdTokenRef::from_wire);
        let request_id = payload
            .get("requestId")
            .and_then(Value::as_i64)
            .and_then(|id| i32::try_from(id).ok());
        let (Some(token), Some(request_id)) = (token, request_id) else {
            let _ = reply.reject(
                ErrorCode::TypeConstraintViolation,
                "invalid RequestBatterySwap payload",
            );
            return;
        };
        let refusal = if !self.dm.swap_mode() {
            // `BatterySwapCtrlr.Available` is true: the mode can be turned on.
            Some((
                "NotEnabled",
                "the station is not a battery swap station now (BatterySwapCtrlr.Enabled)",
            ))
        } else if self.swap.session.is_some() {
            Some((NO_BATTERY, "a battery swap is in progress"))
        } else if self.eligible_slots().is_empty() {
            Some((NO_BATTERY, "no charged battery to swap"))
        } else {
            None
        };
        let answer = match refusal {
            Some((reason, info)) => json!({
                "status": "Rejected",
                "statusInfo": {"reasonCode": reason, "additionalInfo": info},
            }),
            None => json!({"status": "Accepted"}),
        };
        if let Err(error) = reply.accept_value(answer) {
            self.log(
                LogLevel::Warn,
                format!("could not reply to {REQUEST_BATTERY_SWAP}: {error}"),
            );
        }
        match refusal {
            Some((_, info)) => self.log(
                LogLevel::Info,
                format!("{REQUEST_BATTERY_SWAP} {request_id} rejected: {info}"),
            ),
            // S02.FR.02: the requestId of the request goes on the BatterySwap requests.
            None => self.open_session(request_id, token, true),
        }
    }

    // ---- timeouts ----------------------------------------------------------------------

    fn arm_swap_timer(&mut self) {
        match self.swap.session.as_ref().and_then(|session| session.until) {
            Some((at, _)) => self.timers.set(
                TimerKey2::BatterySwap,
                at.saturating_duration_since(time::now()),
            ),
            None => {
                self.timers.cancel(&TimerKey2::BatterySwap);
            }
        }
    }

    /// `Timeout[In]` or `Timeout[Out]` ran out.
    pub(super) fn on_battery_swap_timer(&mut self) {
        let due = self
            .swap
            .session
            .as_ref()
            .and_then(|session| session.until)
            .is_some_and(|(at, _)| at <= time::now());
        if !due {
            self.arm_swap_timer();
            return;
        }
        let why = match self.swap.session.as_ref().map(|session| &session.phase) {
            Some(Phase::WaitingIn) => "no battery inserted within Timeout[In]",
            Some(Phase::Offered(_)) => "Timeout[Out] ran out",
            None => return,
        };
        self.abandon_swap(why);
    }

    /// Ends the swap in progress without the driver. A swap waiting for batteries has sent
    /// nothing yet: the authorization ends (S01.FR.02, S02.FR.05). Offered batteries that
    /// were not taken stay in their slots and are reported with `BatteryOutTimeout`
    /// (S03.FR.06), so the CSMS is not left with a `BatteryIn` without its `BatteryOut`.
    fn abandon_swap(&mut self, why: &str) {
        let Some(session) = self.swap.session.take() else {
            return;
        };
        self.arm_swap_timer();
        self.mark_dirty();
        match &session.phase {
            Phase::WaitingIn => self.log(
                LogLevel::Info,
                format!(
                    "battery swap {}: {why}: the authorization ends",
                    session.request_id
                ),
            ),
            Phase::Offered(slots) => {
                let offered: Vec<StoredBattery> = slots
                    .iter()
                    .filter_map(|evse| self.battery_now(*evse))
                    .collect();
                self.log(
                    LogLevel::Warn,
                    format!(
                        "battery swap {}: {why}: the offered batteries were not taken",
                        session.request_id
                    ),
                );
                self.send_battery_swap_for(&session, "BatteryOutTimeout", &offered);
            }
        }
    }

    /// `BatterySwapCtrlr.Enabled` changed. Turning the mode off ends the swap in progress
    /// and takes the batteries out of the slots, which end their transactions: the EVSEs
    /// are plain EVSEs again.
    pub(super) fn swap_mode_changed(&mut self) {
        if self.dm.swap_mode() {
            return;
        }
        self.abandon_swap("the battery swap station mode was turned off");
        let slots: Vec<u32> = self.swap.batteries.keys().copied().collect();
        for evse in slots {
            if self.unseat_battery(evse).is_some() {
                self.notify_slot(evse, "Available");
            }
        }
    }

    // ---- messages ----------------------------------------------------------------------

    fn send_battery_swap(&mut self, event: &str, batteries: &[StoredBattery]) {
        if let Some(session) = self.swap.session.clone() {
            self.send_battery_swap_for(&session, event, batteries);
        }
    }

    fn send_battery_swap_for(
        &mut self,
        session: &Session,
        event: &str,
        batteries: &[StoredBattery],
    ) {
        if batteries.is_empty() {
            return;
        }
        let payload = json!({
            "eventType": event,
            "requestId": session.request_id,
            "idToken": serde_json::to_value(session.token.to_wire()).unwrap_or(Value::Null),
            "batteryData": batteries.iter().map(battery_data).collect::<Vec<_>>(),
        });
        self.enqueue_swap_message(BATTERY_SWAP_ACTION, payload);
    }

    /// `NotifyEvent` `AvailabilityState` of the connector of slot `evse` (S03.FR.02/04).
    fn notify_slot(&mut self, evse: u32, state: &str) {
        let now = self
            .clock
            .now_utc()
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let payload = json!({
            "generatedAt": now,
            "seqNo": 0,
            "eventData": [{
                "eventId": NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                "timestamp": now,
                "trigger": "Delta",
                "actualValue": state,
                "eventNotificationType": "HardWiredNotification",
                "component": {"name": "Connector", "evse": {"id": evse, "connectorId": 1}},
                "variable": {"name": "AvailabilityState"},
            }],
        });
        self.enqueue_swap_message(NOTIFY_EVENT, payload);
    }

    fn enqueue_swap_message(&mut self, action: &'static str, payload: Value) {
        if self.swap.outbox.len() >= MAX_OUTBOX {
            self.swap.outbox.pop_front();
            self.log(
                LogLevel::Warn,
                format!("more than {MAX_OUTBOX} battery swap messages wait: the oldest is dropped"),
            );
        }
        let seq = self.swap.next_seq;
        self.swap.next_seq += 1;
        self.swap.outbox.push_back(Outgoing {
            seq,
            action,
            payload,
        });
        if action == BATTERY_SWAP_ACTION {
            self.mark_dirty();
        }
        self.flush_battery_swap();
    }

    /// Sends the waiting `BatterySwap` and `NotifyEvent` requests in order; called after an
    /// accepted boot and after a reconnect too.
    pub(super) fn flush_battery_swap(&mut self) {
        if self.link.conn.is_none()
            || self
                .may_send(BATTERY_SWAP_ACTION, Origin2::Station)
                .is_err()
        {
            return;
        }
        for item in std::mem::take(&mut self.swap.outbox) {
            let seq = item.seq;
            let (action, payload) = (item.action, item.payload.clone());
            self.swap.in_flight.insert(seq, item);
            self.call_raw(
                Origin2::Station,
                action,
                payload,
                true,
                Box::new(move |actor, result| {
                    let Some(retry) = actor.swap.in_flight.remove(&seq) else {
                        return;
                    };
                    match result {
                        Err(
                            CallError::Closed { .. }
                            | CallError::NotConnected
                            | CallError::NotRegistered { .. },
                        ) => {
                            // Kept for the next connection, in the order it was made.
                            let outbox = &mut actor.swap.outbox;
                            let at = outbox.partition_point(|queued| queued.seq < retry.seq);
                            if outbox.len() < MAX_OUTBOX {
                                outbox.insert(at, retry);
                            }
                        }
                        Err(error) => {
                            actor.log(
                                LogLevel::Warn,
                                format!("{} not delivered: {error}", retry.action),
                            );
                            if retry.action == BATTERY_SWAP_ACTION {
                                actor.mark_dirty();
                            }
                        }
                        Ok(_) => {
                            if retry.action == BATTERY_SWAP_ACTION {
                                actor.mark_dirty();
                            }
                        }
                    }
                }),
            );
        }
    }

    // ---- MaxSoc, device model, snapshot ------------------------------------------------

    /// `MaxSoc` changed: the charging transactions charge to the new value; a battery that
    /// was full and is below it now charges again.
    pub(super) fn swap_max_soc_changed(&mut self) {
        let max = self.swap_soc("MaxSoc");
        let slots: Vec<u32> = self.swap.batteries.keys().copied().collect();
        for evse in slots {
            let soc = self.battery_tx_soc(evse);
            let Some(tx) = self.active_tx_mut(evse) else {
                continue;
            };
            let Some(battery) = &mut tx.battery else {
                continue;
            };
            let was_full = soc.is_some_and(|soc| soc >= battery.target_soc);
            battery.target_soc = max;
            let resume = was_full
                && soc.is_some_and(|soc| soc < max)
                && tx.charging_state == ChargingState::SuspendedEvse
                && tx.limit_reached.is_none();
            if resume {
                self.set_charging_state_internal(
                    evse,
                    ChargingState::Charging,
                    TriggerReason::ChargingStateChanged,
                );
            }
        }
    }

    /// The value of a `BatteryCartridge` variable of slot `evse`.
    pub(super) fn cartridge_value(&self, kind: CartridgeVar, evse: u32) -> String {
        let battery = self.swap.batteries.get(&evse);
        match kind {
            CartridgeVar::Available => battery.is_some().to_string(),
            CartridgeVar::Soc => self.slot_soc(evse).unwrap_or(0).to_string(),
            CartridgeVar::Soh => battery.map_or(0, |battery| battery.soh).to_string(),
            CartridgeVar::WorkingMode => {
                let mode = match self.slot_soc(evse) {
                    None => "Standby",
                    Some(soc) if soc >= self.swap_soc("MaxSoc") => "Full",
                    Some(_)
                        if self
                            .active_tx(evse)
                            .is_some_and(|tx| tx.charging_state == ChargingState::Charging) =>
                    {
                        "CC"
                    }
                    Some(_) => "Ready",
                };
                mode.to_owned()
            }
        }
    }

    /// Refreshes the battery swap part of the snapshot.
    pub(super) fn refresh_battery_swap_view(&mut self) {
        let view = BatterySwapView {
            enabled: self.protocol() == Protocol::V21 && self.dm.swap_mode(),
            batteries: self
                .swap
                .batteries
                .keys()
                .filter_map(|evse| {
                    let battery = self.battery_now(*evse)?;
                    Some(BatteryView {
                        evse: battery.evse,
                        eligible: self.eligible(battery.evse),
                        serial: battery.serial,
                        soc: battery.soc,
                        soh: battery.soh,
                        capacity_wh: battery.capacity_wh,
                    })
                })
                .collect(),
            swap: self.swap.session.as_ref().map(|session| SwapView {
                request_id: session.request_id,
                remote: session.remote,
                phase: match session.phase {
                    Phase::WaitingIn => "waiting_for_batteries",
                    Phase::Offered(_) => "offered",
                }
                .to_owned(),
                inserted: session.inserted.clone(),
                offered: match &session.phase {
                    Phase::Offered(slots) => slots.clone(),
                    Phase::WaitingIn => Vec::new(),
                },
                until: session.until.map(|(_, at)| at),
            }),
            pending_messages: u32::try_from(self.swap.outbox.len()).unwrap_or(u32::MAX),
        };
        if self.state.battery_swap != view {
            self.state.battery_swap = view;
        }
    }

    // ---- state file and reboot -----------------------------------------------------------

    /// The battery swap state for the state file.
    pub(super) fn battery_swap_persist(&self) -> BatterySwapPersist {
        BatterySwapPersist {
            batteries: self
                .swap
                .batteries
                .keys()
                .filter_map(|evse| self.battery_now(*evse))
                .collect(),
            next_request_id: self.swap.next_request_id,
            pending: self.pending_battery_swaps(),
            offered: self
                .swap
                .session
                .as_ref()
                .and_then(|session| match &session.phase {
                    Phase::Offered(slots) => Some(OfferedSwap {
                        request_id: session.request_id,
                        id_token: serde_json::to_value(session.token.to_wire())
                            .unwrap_or(Value::Null),
                        slots: slots.clone(),
                    }),
                    Phase::WaitingIn => None,
                }),
        }
    }

    /// The `BatterySwap` requests not answered yet, sent or waiting, in the order they were
    /// made (at most [`MAX_OUTBOX`], the newest).
    fn pending_battery_swaps(&self) -> Vec<Value> {
        let mut pending: Vec<&Outgoing> = self
            .swap
            .in_flight
            .values()
            .chain(&self.swap.outbox)
            .filter(|item| item.action == BATTERY_SWAP_ACTION)
            .collect();
        pending.sort_by_key(|item| item.seq);
        let skip = pending.len().saturating_sub(MAX_OUTBOX);
        pending
            .into_iter()
            .skip(skip)
            .map(|item| item.payload.clone())
            .collect()
    }

    /// The persisted offered swap as a session, which the restore then ends.
    fn offered_session(&self, offered: OfferedSwap) -> Option<Session> {
        let token = serde_json::from_value(offered.id_token)
            .ok()
            .map(IdTokenRef::from_wire)?;
        let mut slots = offered.slots;
        slots.retain(|evse| self.swap.batteries.contains_key(evse));
        slots.sort_unstable();
        slots.dedup();
        Some(Session {
            request_id: offered.request_id,
            token,
            remote: false,
            phase: Phase::Offered(slots),
            inserted: Vec::new(),
            until: None,
        })
    }

    /// Takes back the persisted batteries; call it after the transactions are restored. Each
    /// slot with a battery and no resumed transaction starts a new one (S04.FR.11). Batteries
    /// are taken back only while the mode is on (turning it off takes them out).
    pub(super) fn battery_swap_restore(&mut self, persisted: BatterySwapPersist) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        self.swap.next_request_id = persisted.next_request_id;
        let batteries = if self.dm.swap_mode() {
            persisted.batteries
        } else {
            Vec::new()
        };
        for battery in batteries {
            let evse = battery.evse;
            let valid = battery.soc <= 100
                && battery.soh <= 100
                && battery.capacity_wh > 0
                && (1..=MAX_SERIAL).contains(&battery.serial.chars().count());
            if !valid || self.swap.batteries.contains_key(&evse) {
                continue;
            }
            let Some(slot) = self.evse_mut(evse) else {
                continue;
            };
            for connector in &mut slot.connectors {
                connector.ev_connected = true;
            }
            self.swap.batteries.insert(evse, battery);
        }
        let skip = persisted.pending.len().saturating_sub(MAX_OUTBOX);
        for payload in persisted.pending.into_iter().skip(skip) {
            let seq = self.swap.next_seq;
            self.swap.next_seq += 1;
            self.swap.outbox.push_back(Outgoing {
                seq,
                action: BATTERY_SWAP_ACTION,
                payload,
            });
        }
        self.swap.session = persisted
            .offered
            .and_then(|offered| self.offered_session(offered));
        if !self.swap.batteries.is_empty() {
            self.account_all_statuses();
            self.sync_evse_snapshot();
        }
        self.battery_swap_after_reboot();
    }

    /// A reboot (call it once the old link is gone): the swap in progress ends, and every
    /// slot with a battery and no transaction starts a new one (S04.FR.11).
    pub(super) fn battery_swap_after_reboot(&mut self) {
        self.abandon_swap("the station rebooted");
        if !self.dm.swap_mode() {
            return;
        }
        let slots: Vec<u32> = self
            .swap
            .batteries
            .keys()
            .copied()
            .filter(|evse| self.active_tx(*evse).is_none())
            .collect();
        for evse in slots {
            self.start_slot_charging(evse);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StationConfig;
    use crate::ocpp::v2::types::{Component, Variable};

    fn set(dm: &mut DeviceModel, component: &str, variable: &str, value: &str) -> bool {
        let component = Component {
            evse: None,
            name: component.to_owned(),
            instance: None,
            custom_data: None,
        };
        let variable = Variable {
            name: variable.to_owned(),
            instance: None,
            custom_data: None,
        };
        dm.set_value(&component, &variable, None, value).is_ok()
    }

    fn v21() -> StationConfig {
        let mut config = StationConfig::new("ws://127.0.0.1:1/ocpp");
        config.protocol = Protocol::V21;
        config
    }

    #[test]
    fn the_swap_mode_fixes_the_points_and_keeps_the_stored_ones() {
        let mut dm = DeviceModel::new(&v21());
        assert!(set(&mut dm, "TxCtrlr", "TxStartPoint", "Authorized"));
        assert!(set(&mut dm, BATTERY_SWAP, "Enabled", "true"));
        assert_eq!(
            dm.station_text("TxCtrlr", "TxStartPoint", None),
            "EVConnected"
        );
        assert!(!set(&mut dm, "TxCtrlr", "TxStartPoint", "EVConnected"));
        // A restart keeps the stored value behind the fixed one.
        let mut restored = DeviceModel::new(&v21());
        restored.restore(&dm.persist());
        assert!(restored.swap_mode());
        assert_eq!(
            restored.station_text("TxCtrlr", "TxStopPoint", None),
            "EVConnected"
        );
        assert!(set(&mut restored, BATTERY_SWAP, "Enabled", "false"));
        assert_eq!(
            restored.station_text("TxCtrlr", "TxStartPoint", None),
            "Authorized"
        );
    }

    #[test]
    fn max_soc_stays_at_or_above_target_soc() {
        let mut dm = DeviceModel::new(&v21());
        assert!(!set(&mut dm, BATTERY_SWAP, "TargetSoc", "91"));
        assert!(!set(&mut dm, BATTERY_SWAP, "MaxSoc", "79"));
        assert!(set(&mut dm, BATTERY_SWAP, "TargetSoc", "90"));
        assert!(set(&mut dm, BATTERY_SWAP, "MaxSoc", "90"));
        assert!(!set(&mut dm, BATTERY_SWAP, "MaxSoc", "101"));
    }

    #[test]
    fn a_2_0_1_station_has_no_swap_mode() {
        let mut config = v21();
        config.protocol = Protocol::V201;
        let mut dm = DeviceModel::new(&config);
        assert!(!set(&mut dm, BATTERY_SWAP, "Enabled", "true"));
        assert!(!dm.swap_mode());
    }
}
