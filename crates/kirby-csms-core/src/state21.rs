//! What an OCPP 2.1 station reports about its payment terminal, its DER controls, its
//! periodic event streams and its battery swaps, folded from `NotifySettlement`,
//! `VatNumberValidation`, `NotifyDERAlarm`, `NotifyDERStartStop`, `OpenPeriodicEventStream`,
//! `ClosePeriodicEventStream` (and the answer to the CSMS's `AdjustPeriodicEventStream`) and
//! `BatterySwap` into [`State21`] (`state.v2.v21` in the API).
//!
//! Like the rest of the fold it never trusts the station: a payload without the required
//! members folds nothing, strings are cut to their schema maximum and enumerations that are
//! not known are not stored, and every list is bounded (the oldest entry goes first).

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

/// Settlements and VAT numbers kept, newest last.
pub const MAX_PAYMENT_RECORDS: usize = 16;
/// Running DER controls kept.
pub const MAX_DER_RECORDS: usize = 32;
/// Open periodic event streams kept.
pub const MAX_EVENT_STREAMS: usize = 64;
/// `BatterySwap` events kept, newest last.
pub const MAX_BATTERY_SWAPS: usize = 16;
/// Batteries kept per `BatterySwap` event (the first ones of `batteryData`).
pub const MAX_SWAP_BATTERIES: usize = 16;

const MAX_PSP_REF_LEN: usize = 255;
const MAX_TRANSACTION_ID_LEN: usize = 36;
const MAX_VAT_NUMBER_LEN: usize = 20;
const MAX_CONTROL_ID_LEN: usize = 36;
/// `NotifyDERStartStop.supersededIds` holds at most this many ids.
const MAX_SUPERSEDED_IDS: usize = 24;
const MAX_ID_TOKEN_LEN: usize = 255;
const MAX_TOKEN_TYPE_LEN: usize = 20;
const MAX_SERIAL_LEN: usize = 50;

const SWAP_EVENTS: [&str; 3] = ["BatteryIn", "BatteryOut", "BatteryOutTimeout"];

const SETTLEMENT_STATUSES: [&str; 4] = ["Settled", "Canceled", "Rejected", "Failed"];
const VAT_STATUSES: [&str; 2] = ["Accepted", "Rejected"];
const DER_CONTROL_TYPES: [&str; 22] = [
    "EnterService",
    "FreqDroop",
    "FreqWatt",
    "FixedPFAbsorb",
    "FixedPFInject",
    "FixedVar",
    "Gradients",
    "HFMustTrip",
    "HFMayTrip",
    "HVMustTrip",
    "HVMomCess",
    "HVMayTrip",
    "LimitMaxDischarge",
    "LFMustTrip",
    "LVMustTrip",
    "LVMomCess",
    "LVMayTrip",
    "PowerMonitoringMustTrip",
    "VoltVar",
    "VoltWatt",
    "WattPF",
    "WattVar",
];
const GRID_EVENT_FAULTS: [&str; 11] = [
    "CurrentImbalance",
    "LocalEmergency",
    "LowInputPower",
    "OverCurrent",
    "OverFrequency",
    "OverVoltage",
    "PhaseRotation",
    "RemoteEmergency",
    "UnderFrequency",
    "UnderVoltage",
    "VoltageImbalance",
];

/// The OCPP 2.1 payment, DER and event stream reports of a station. Empty for 2.0.1.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct State21 {
    /// The last `NotifySettlement` reports, newest last.
    pub settlements: Vec<Settlement21>,
    /// The last `VatNumberValidation` requests with the answer, newest last.
    pub vat_numbers: Vec<VatNumber21>,
    /// The DER alarm in force: the last `NotifyDERAlarm` without `alarmEnded`. A station has
    /// one alarm; another control takes it over without the first one ending (R05.FR.03/04),
    /// and any `alarmEnded` report clears it.
    pub der_alarm: Option<DerAlarm21>,
    /// Ids of the scheduled DER controls that started and have not stopped or been
    /// superseded (`NotifyDERStartStop`), in start order.
    pub der_running: Vec<String>,
    /// Periodic event streams that were opened (and accepted) and not closed, by stream id.
    pub event_streams: Vec<EventStream21>,
    /// The last `BatterySwap` events of a battery swap station, newest last.
    pub battery_swaps: Vec<BatterySwap21>,
}

/// One `BatterySwap` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BatterySwap21 {
    /// `BatteryIn`, `BatteryOut` or `BatteryOutTimeout`.
    pub event_type: String,
    pub request_id: i64,
    pub id_token: String,
    /// The `IdTokenEnumType` of the token, as sent.
    pub token_type: String,
    /// The batteries of the event, at most [`MAX_SWAP_BATTERIES`].
    pub batteries: Vec<SwapBattery21>,
    /// When the CSMS received the event.
    pub at: DateTime<Utc>,
}

/// One battery of a `BatterySwap` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SwapBattery21 {
    pub evse: i64,
    pub serial: String,
    /// State of charge, percent.
    pub soc: f64,
    /// State of health, percent.
    pub soh: f64,
}

/// One `NotifySettlement`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Settlement21 {
    pub psp_ref: String,
    /// `Settled`, `Canceled`, `Rejected` or `Failed`.
    pub status: String,
    pub amount: f64,
    pub transaction_id: Option<String>,
    /// When the CSMS received it.
    pub at: DateTime<Utc>,
}

/// One `VatNumberValidation` and its answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VatNumber21 {
    pub vat_number: String,
    pub evse: Option<i64>,
    /// The answer: `Accepted` or `Rejected`; `null` when the answer had neither.
    pub status: Option<String>,
    pub at: DateTime<Utc>,
}

/// A DER alarm in force.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DerAlarm21 {
    pub control_type: String,
    pub grid_event_fault: Option<String>,
    /// When the CSMS received the alarm.
    pub since: DateTime<Utc>,
}

/// An open periodic event stream.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventStream21 {
    pub id: i64,
    pub variable_monitoring_id: i64,
    pub interval: Option<i64>,
    pub values: Option<i64>,
    pub opened_at: DateTime<Utc>,
}

/// A decoded CALL of this module, with what its answer said.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Call21 {
    Settlement {
        psp_ref: String,
        status: String,
        amount: f64,
        transaction_id: Option<String>,
    },
    Vat {
        vat_number: String,
        evse: Option<i64>,
        status: Option<String>,
    },
    DerAlarm {
        control_type: String,
        grid_event_fault: Option<String>,
        ended: bool,
    },
    DerStartStop {
        control_id: String,
        started: bool,
        /// `supersededIds`: controls that stop because this one starts (R04.FR.21).
        superseded: Vec<String>,
    },
    OpenStream(EventStreamParams),
    CloseStream {
        id: i64,
    },
    BatterySwap {
        event_type: String,
        request_id: i64,
        id_token: String,
        token_type: String,
        batteries: Vec<SwapBattery21>,
    },
}

/// The finite number `key` of `object`.
fn finite(object: &Value, key: &str) -> Option<f64> {
    object.get(key)?.as_f64().filter(|n| n.is_finite())
}

/// One entry of `batteryData`; `None` without the members the schema requires.
fn swap_battery(data: &Value) -> Option<SwapBattery21> {
    Some(SwapBattery21 {
        evse: data.get("evseId")?.as_i64()?,
        serial: cut(data.get("serialNumber")?, MAX_SERIAL_LEN)?,
        soc: finite(data, "soC")?,
        soh: finite(data, "soH")?,
    })
}

/// A `BatterySwap` request.
fn battery_swap(request: &Value) -> Option<Call21> {
    let token = request.get("idToken")?;
    Some(Call21::BatterySwap {
        event_type: known(request.get("eventType")?, &SWAP_EVENTS)?,
        request_id: request.get("requestId")?.as_i64()?,
        id_token: cut(token.get("idToken")?, MAX_ID_TOKEN_LEN)?,
        token_type: cut(token.get("type")?, MAX_TOKEN_TYPE_LEN)?,
        batteries: request
            .get("batteryData")?
            .as_array()?
            .iter()
            .take(MAX_SWAP_BATTERIES)
            .filter_map(swap_battery)
            .collect(),
    })
}

/// The members of `OpenPeriodicEventStream` the fold keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EventStreamParams {
    id: i64,
    variable_monitoring_id: i64,
    interval: Option<i64>,
    values: Option<i64>,
}

/// The first `max` characters of a string member.
fn cut(value: &Value, max: usize) -> Option<String> {
    Some(value.as_str()?.chars().take(max).collect())
}

/// A string member that must be one of `known`.
fn known(value: &Value, known: &[&'static str]) -> Option<String> {
    let text = value.as_str()?;
    known.iter().find(|k| **k == text).map(|k| (*k).to_owned())
}

/// Whether an answer says `Accepted`.
fn accepted(response: &Value) -> bool {
    response.get("status").and_then(Value::as_str) == Some("Accepted")
}

impl Call21 {
    /// Decodes `action`; `None` for another action or a payload without what the fold needs.
    pub(crate) fn decode(action: &str, request: &Value, response: &Value) -> Option<Self> {
        Some(match action {
            "NotifySettlement" => Self::Settlement {
                psp_ref: cut(request.get("pspRef")?, MAX_PSP_REF_LEN)?,
                status: known(request.get("status")?, &SETTLEMENT_STATUSES)?,
                amount: request
                    .get("settlementAmount")?
                    .as_f64()
                    .filter(|n| n.is_finite())?,
                transaction_id: request
                    .get("transactionId")
                    .and_then(|id| cut(id, MAX_TRANSACTION_ID_LEN)),
            },
            "VatNumberValidation" => Self::Vat {
                vat_number: cut(request.get("vatNumber")?, MAX_VAT_NUMBER_LEN)?,
                evse: request.get("evseId").and_then(Value::as_i64),
                status: response.get("status").and_then(|s| known(s, &VAT_STATUSES)),
            },
            "NotifyDERAlarm" => Self::DerAlarm {
                control_type: known(request.get("controlType")?, &DER_CONTROL_TYPES)?,
                grid_event_fault: request
                    .get("gridEventFault")
                    .and_then(|f| known(f, &GRID_EVENT_FAULTS)),
                ended: request
                    .get("alarmEnded")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
            "NotifyDERStartStop" => Self::DerStartStop {
                control_id: cut(request.get("controlId")?, MAX_CONTROL_ID_LEN)?,
                started: request.get("started")?.as_bool()?,
                superseded: request
                    .get("supersededIds")
                    .and_then(Value::as_array)
                    .map(|ids| {
                        ids.iter()
                            .take(MAX_SUPERSEDED_IDS)
                            .filter_map(|id| cut(id, MAX_CONTROL_ID_LEN))
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "OpenPeriodicEventStream" if accepted(response) => {
                let data = request.get("constantStreamData")?;
                let params = data.get("params");
                Self::OpenStream(EventStreamParams {
                    id: data.get("id")?.as_i64()?,
                    variable_monitoring_id: data.get("variableMonitoringId")?.as_i64()?,
                    interval: params
                        .and_then(|p| p.get("interval"))
                        .and_then(Value::as_i64),
                    values: params.and_then(|p| p.get("values")).and_then(Value::as_i64),
                })
            }
            "ClosePeriodicEventStream" => Self::CloseStream {
                id: request.get("id")?.as_i64()?,
            },
            "BatterySwap" => battery_swap(request)?,
            _ => return None,
        })
    }
}

/// Appends `item`, dropping the oldest entries past `max`.
fn push_bounded<T>(list: &mut Vec<T>, item: T, max: usize) {
    list.push(item);
    if list.len() > max {
        let extra = list.len() - max;
        list.drain(..extra);
    }
}

impl State21 {
    /// Folds one call; whether the state changed.
    pub(crate) fn fold(&mut self, call: Call21, now: DateTime<Utc>) -> bool {
        match call {
            Call21::Settlement {
                psp_ref,
                status,
                amount,
                transaction_id,
            } => {
                let record = Settlement21 {
                    psp_ref,
                    status,
                    amount,
                    transaction_id,
                    at: now,
                };
                push_bounded(&mut self.settlements, record, MAX_PAYMENT_RECORDS);
                true
            }
            Call21::Vat {
                vat_number,
                evse,
                status,
            } => {
                let record = VatNumber21 {
                    vat_number,
                    evse,
                    status,
                    at: now,
                };
                push_bounded(&mut self.vat_numbers, record, MAX_PAYMENT_RECORDS);
                true
            }
            Call21::DerAlarm {
                control_type,
                grid_event_fault,
                ended,
            } => {
                if ended {
                    return self.der_alarm.take().is_some();
                }
                self.der_alarm = Some(DerAlarm21 {
                    control_type,
                    grid_event_fault,
                    since: now,
                });
                true
            }
            Call21::DerStartStop {
                control_id,
                started,
                superseded,
            } => self.der_start_stop(control_id, started, &superseded),
            Call21::OpenStream(p) => {
                self.event_streams.retain(|s| s.id != p.id);
                let stream = EventStream21 {
                    id: p.id,
                    variable_monitoring_id: p.variable_monitoring_id,
                    interval: p.interval,
                    values: p.values,
                    opened_at: now,
                };
                push_bounded(&mut self.event_streams, stream, MAX_EVENT_STREAMS);
                true
            }
            Call21::CloseStream { id } => {
                let before = self.event_streams.len();
                self.event_streams.retain(|s| s.id != id);
                self.event_streams.len() != before
            }
            Call21::BatterySwap {
                event_type,
                request_id,
                id_token,
                token_type,
                batteries,
            } => {
                let event = BatterySwap21 {
                    event_type,
                    request_id,
                    id_token,
                    token_type,
                    batteries,
                    at: now,
                };
                push_bounded(&mut self.battery_swaps, event, MAX_BATTERY_SWAPS);
                true
            }
        }
    }

    /// A control started or stopped; a starting one removes the controls it supersedes.
    fn der_start_stop(&mut self, control_id: String, started: bool, superseded: &[String]) -> bool {
        let before = self.der_running.len();
        if started {
            self.der_running.retain(|id| !superseded.contains(id));
        }
        let dropped = self.der_running.len() != before;
        let known = self.der_running.contains(&control_id);
        match (started, known) {
            (true, false) => {
                push_bounded(&mut self.der_running, control_id, MAX_DER_RECORDS);
                true
            }
            (false, true) => {
                self.der_running.retain(|id| *id != control_id);
                true
            }
            _ => dropped,
        }
    }

    /// Folds the answer to an `AdjustPeriodicEventStream` of the CSMS: when accepted, the
    /// stream takes the `interval` and `values` the request names and keeps the others.
    /// `None` when nothing changed.
    pub(crate) fn adjust_stream(&mut self, request: &Value, response: &Value) -> Option<()> {
        if !accepted(response) {
            return None;
        }
        let id = request.get("id")?.as_i64()?;
        let params = request.get("params")?;
        let read = |key: &str| match params.get(key) {
            None => Ok(None),
            Some(value) => value.as_i64().map(Some).ok_or(()),
        };
        let (interval, values) = (read("interval").ok()?, read("values").ok()?);
        let stream = self.event_streams.iter_mut().find(|s| s.id == id)?;
        let before = (stream.interval, stream.values);
        stream.interval = interval.or(stream.interval);
        stream.values = values.or(stream.values);
        (before != (stream.interval, stream.values)).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fold(state: &mut State21, action: &str, request: &Value, response: &Value) -> bool {
        Call21::decode(action, request, response).is_some_and(|call| state.fold(call, Utc::now()))
    }

    #[test]
    fn settlements_and_vat_numbers_are_kept_newest_last_and_bounded() {
        let mut s = State21::default();
        for i in 0..(MAX_PAYMENT_RECORDS + 3) {
            let request = json!({
                "pspRef": format!("PSP-{i}"),
                "status": "Settled",
                "settlementAmount": 12.5,
                "settlementTime": "2026-01-01T00:00:00Z",
                "transactionId": "tx-1",
            });
            assert!(fold(&mut s, "NotifySettlement", &request, &json!({})));
        }
        assert_eq!(s.settlements.len(), MAX_PAYMENT_RECORDS);
        assert_eq!(
            s.settlements.last().map(|r| r.psp_ref.as_str()),
            Some("PSP-18")
        );
        assert_eq!(s.settlements[0].psp_ref, "PSP-3");
        // Unknown status or a missing amount fold nothing.
        let bad = json!({"pspRef": "X", "status": "Paid", "settlementAmount": 1});
        assert!(!fold(&mut s, "NotifySettlement", &bad, &json!({})));
        let bad = json!({"pspRef": "X", "status": "Settled"});
        assert!(!fold(&mut s, "NotifySettlement", &bad, &json!({})));
        let long = "V".repeat(5000);
        assert!(fold(
            &mut s,
            "VatNumberValidation",
            &json!({"vatNumber": long, "evseId": 1}),
            &json!({"status": "Accepted", "vatNumber": "V"}),
        ));
        let vat = &s.vat_numbers[0];
        assert_eq!(vat.vat_number.chars().count(), MAX_VAT_NUMBER_LEN);
        assert_eq!(vat.evse, Some(1));
        assert_eq!(vat.status.as_deref(), Some("Accepted"));
    }

    fn alarm(control_type: &str, fault: &str, ended: bool) -> Value {
        json!({"controlType": control_type, "gridEventFault": fault, "alarmEnded": ended,
            "timestamp": "2026-01-01T00:00:00Z"})
    }

    fn alarm_in_force(s: &State21) -> Option<(&str, Option<&str>)> {
        s.der_alarm
            .as_ref()
            .map(|a| (a.control_type.as_str(), a.grid_event_fault.as_deref()))
    }

    #[test]
    fn a_der_alarm_is_in_force_until_alarm_ended() {
        let mut s = State21::default();
        let starts = alarm("FreqDroop", "OverFrequency", false);
        assert!(fold(&mut s, "NotifyDERAlarm", &starts, &json!({})));
        assert_eq!(
            alarm_in_force(&s),
            Some(("FreqDroop", Some("OverFrequency")))
        );
        let ends = alarm("FreqDroop", "OverFrequency", true);
        assert!(fold(&mut s, "NotifyDERAlarm", &ends, &json!({})));
        assert_eq!(s.der_alarm, None);
        assert!(!fold(&mut s, "NotifyDERAlarm", &ends, &json!({})));
        let unknown = alarm("NoSuchType", "OverFrequency", false);
        assert!(!fold(&mut s, "NotifyDERAlarm", &unknown, &json!({})));
        assert_eq!(s.der_alarm, None);
    }

    /// R05.FR.03/04: there is one alarm; another control takes it over without the first
    /// one ending, and the end of the alarm names the control that took over.
    #[test]
    fn a_takeover_replaces_the_alarm_and_its_end_clears_it() {
        let mut s = State21::default();
        let first = alarm("FreqDroop", "OverFrequency", false);
        assert!(fold(&mut s, "NotifyDERAlarm", &first, &json!({})));
        let takeover = alarm("Gradients", "OverVoltage", false);
        assert!(fold(&mut s, "NotifyDERAlarm", &takeover, &json!({})));
        assert_eq!(alarm_in_force(&s), Some(("Gradients", Some("OverVoltage"))));
        let ends = alarm("Gradients", "OverVoltage", true);
        assert!(fold(&mut s, "NotifyDERAlarm", &ends, &json!({})));
        assert_eq!(s.der_alarm, None);
    }

    /// R04.FR.21: a control that starts names the controls it supersedes, which stop
    /// without a `started = false` of their own.
    #[test]
    fn a_starting_control_removes_the_ones_it_supersedes() {
        let mut s = State21::default();
        let start = |id: &str| json!({"controlId": id, "started": true, "timestamp": "2026-01-01T00:00:00Z"});
        assert!(fold(&mut s, "NotifyDERStartStop", &start("B"), &json!({})));
        assert!(fold(&mut s, "NotifyDERStartStop", &start("C"), &json!({})));
        let supersedes = json!({"controlId": "A", "started": true,
            "timestamp": "2026-01-01T00:00:00Z", "supersededIds": ["B", "X"]});
        assert!(fold(&mut s, "NotifyDERStartStop", &supersedes, &json!({})));
        assert_eq!(s.der_running, ["C", "A"]);
        // Superseding alone is a change even when the starting control is already listed.
        let again = json!({"controlId": "A", "started": true,
            "timestamp": "2026-01-01T00:00:00Z", "supersededIds": ["C"]});
        assert!(fold(&mut s, "NotifyDERStartStop", &again, &json!({})));
        assert_eq!(s.der_running, ["A"]);
        let stop = json!({"controlId": "A", "started": false, "timestamp": "2026-01-01T00:00:00Z"});
        assert!(fold(&mut s, "NotifyDERStartStop", &stop, &json!({})));
        assert_eq!(s.der_running, Vec::<String>::new());
        // A huge list is read only up to the schema's 24 entries, each cut to 36 characters.
        let call = Call21::decode(
            "NotifyDERStartStop",
            &json!({"controlId": "A", "started": true, "timestamp": "2026-01-01T00:00:00Z",
                "supersededIds": vec!["Y".repeat(500); 1000]}),
            &json!({}),
        );
        let Some(Call21::DerStartStop { superseded, .. }) = call else {
            panic!("{call:?}");
        };
        assert_eq!(superseded.len(), MAX_SUPERSEDED_IDS);
        assert!(superseded.iter().all(|id| id.len() == MAX_CONTROL_ID_LEN));
    }

    #[test]
    fn der_start_stop_tracks_the_running_controls() {
        let mut s = State21::default();
        let event = |id: &str, started: bool| json!({"controlId": id, "started": started, "timestamp": "2026-01-01T00:00:00Z"});
        assert!(fold(
            &mut s,
            "NotifyDERStartStop",
            &event("A", true),
            &json!({})
        ));
        assert!(!fold(
            &mut s,
            "NotifyDERStartStop",
            &event("A", true),
            &json!({})
        ));
        assert!(fold(
            &mut s,
            "NotifyDERStartStop",
            &event("B", true),
            &json!({})
        ));
        assert!(fold(
            &mut s,
            "NotifyDERStartStop",
            &event("A", false),
            &json!({})
        ));
        assert_eq!(s.der_running, ["B"]);
        for i in 0..100 {
            fold(
                &mut s,
                "NotifyDERStartStop",
                &event(&format!("C{i}"), true),
                &json!({}),
            );
        }
        assert_eq!(s.der_running.len(), MAX_DER_RECORDS);
    }

    #[test]
    fn accepted_streams_are_kept_until_closed() {
        let mut s = State21::default();
        let open = |id: i64| {
            json!({"constantStreamData": {"id": id, "variableMonitoringId": id + 10,
                "params": {"interval": 60}}})
        };
        let accepted = json!({"status": "Accepted"});
        assert!(fold(&mut s, "OpenPeriodicEventStream", &open(1), &accepted));
        assert!(!fold(
            &mut s,
            "OpenPeriodicEventStream",
            &open(2),
            &json!({"status": "Rejected"})
        ));
        assert_eq!(s.event_streams.len(), 1);
        let stream = &s.event_streams[0];
        assert_eq!(
            (
                stream.id,
                stream.variable_monitoring_id,
                stream.interval,
                stream.values
            ),
            (1, 11, Some(60), None)
        );
        assert!(fold(
            &mut s,
            "ClosePeriodicEventStream",
            &json!({"id": 1}),
            &json!({})
        ));
        assert_eq!(s.event_streams, []);
        for id in 0..200 {
            fold(&mut s, "OpenPeriodicEventStream", &open(id), &accepted);
        }
        assert_eq!(s.event_streams.len(), MAX_EVENT_STREAMS);
    }

    /// N14: an accepted `AdjustPeriodicEventStream` of the CSMS changes the parameters it
    /// names and keeps the others.
    #[test]
    fn an_accepted_adjust_changes_the_stream_parameters() {
        use kirby_ocpp_core::ocpp::Protocol;
        let mut state = crate::state::StationState::default();
        let now = Utc::now();
        let open = json!({"constantStreamData": {"id": 1, "variableMonitoringId": 11,
            "params": {"interval": 60, "values": 5}}});
        let accepted = json!({"status": "Accepted"});
        assert!(state.apply_v2(
            Protocol::V21,
            "OpenPeriodicEventStream",
            &open,
            &accepted,
            now,
            10
        ));
        let params = |state: &crate::state::StationState| {
            state
                .v2
                .as_deref()
                .and_then(|v2| v2.v21.event_streams.first())
                .map(|s| (s.interval, s.values))
        };
        let adjust = json!({"id": 1, "params": {"interval": 30}});
        assert!(!state.apply_result(
            Protocol::V21,
            "AdjustPeriodicEventStream",
            &adjust,
            &json!({"status": "Rejected"}),
            now
        ));
        assert_eq!(params(&state), Some((Some(60), Some(5))));
        assert!(state.apply_result(
            Protocol::V21,
            "AdjustPeriodicEventStream",
            &adjust,
            &accepted,
            now
        ));
        assert_eq!(params(&state), Some((Some(30), Some(5))));
        // An unknown stream, a 2.0.1 session or a malformed request change nothing.
        let other = json!({"id": 2, "params": {"interval": 10}});
        assert!(!state.apply_result(
            Protocol::V21,
            "AdjustPeriodicEventStream",
            &other,
            &accepted,
            now
        ));
        assert!(!state.apply_result(
            Protocol::V201,
            "AdjustPeriodicEventStream",
            &json!({"id": 1, "params": {"values": 9}}),
            &accepted,
            now
        ));
        assert!(!state.apply_result(
            Protocol::V21,
            "AdjustPeriodicEventStream",
            &json!({"id": 1, "params": {"values": "9"}}),
            &accepted,
            now
        ));
        assert_eq!(params(&state), Some((Some(30), Some(5))));
    }

    #[test]
    fn only_a_2_1_session_folds_them_into_the_v2_section() {
        use kirby_ocpp_core::ocpp::Protocol;
        let mut state = crate::state::StationState::default();
        let request =
            json!({"controlId": "A", "started": true, "timestamp": "2026-01-01T00:00:00Z"});
        let now = Utc::now();
        assert!(!state.apply_v2(
            Protocol::V201,
            "NotifyDERStartStop",
            &request,
            &json!({}),
            now,
            10
        ));
        assert!(state.v2.is_none());
        assert!(state.apply_v2(
            Protocol::V21,
            "NotifyDERStartStop",
            &request,
            &json!({}),
            now,
            10
        ));
        let v2 = state.v2.as_deref().expect("v2 section");
        assert_eq!(v2.protocol, "ocpp2.1");
        assert_eq!(v2.v21.der_running, ["A"]);
    }

    #[test]
    fn the_shape_always_has_every_list() {
        let shape = serde_json::to_value(State21::default()).unwrap();
        assert_eq!(
            shape,
            json!({"settlements": [], "vat_numbers": [], "der_alarm": null, "der_running": [],
                "event_streams": [], "battery_swaps": []})
        );
    }

    fn swap(event: &str, request_id: i64, batteries: Value) -> Value {
        let mut request = json!({"eventType": event, "requestId": request_id,
            "idToken": {"idToken": "DRIVER-1", "type": "ISO14443"}});
        request["batteryData"] = batteries;
        request
    }

    #[test]
    fn battery_swaps_are_kept_newest_last_and_bounded() {
        let mut s = State21::default();
        let returned = json!([{"evseId": 2, "serialNumber": "BAT-0100", "soC": 12, "soH": 98.5}]);
        assert!(fold(
            &mut s,
            "BatterySwap",
            &swap("BatteryIn", 3, returned),
            &json!({})
        ));
        let event = &s.battery_swaps[0];
        assert_eq!(
            (
                event.event_type.as_str(),
                event.request_id,
                event.id_token.as_str(),
                event.token_type.as_str()
            ),
            ("BatteryIn", 3, "DRIVER-1", "ISO14443")
        );
        assert_eq!(
            event.batteries,
            [SwapBattery21 {
                evse: 2,
                serial: "BAT-0100".to_owned(),
                soc: 12.0,
                soh: 98.5,
            }]
        );
        // An unknown event or a request without a token folds nothing; a malformed battery
        // is skipped, a long serial cut.
        assert!(!fold(
            &mut s,
            "BatterySwap",
            &swap("BatteryLost", 3, json!([])),
            &json!({})
        ));
        let no_token = json!({"eventType": "BatteryOut", "requestId": 3, "batteryData": []});
        assert!(!fold(&mut s, "BatterySwap", &no_token, &json!({})));
        let mixed = json!([{"evseId": 1, "serialNumber": "S".repeat(500), "soC": 95, "soH": 100},
            {"evseId": 1, "serialNumber": "X"}]);
        assert!(fold(
            &mut s,
            "BatterySwap",
            &swap("BatteryOut", 3, mixed),
            &json!({})
        ));
        let out = &s.battery_swaps[1].batteries;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].serial.chars().count(), MAX_SERIAL_LEN);
        // Bounded: the newest events and the first batteries of each.
        let many: Vec<Value> = (0..100)
            .map(|i| json!({"evseId": i, "serialNumber": "B", "soC": 1, "soH": 1}))
            .collect();
        for id in 0..40 {
            fold(
                &mut s,
                "BatterySwap",
                &swap("BatteryIn", id, json!(many)),
                &json!({}),
            );
        }
        assert_eq!(s.battery_swaps.len(), MAX_BATTERY_SWAPS);
        assert_eq!(s.battery_swaps.last().map(|e| e.request_id), Some(39));
        assert!(
            s.battery_swaps
                .iter()
                .all(|e| e.batteries.len() <= MAX_SWAP_BATTERIES)
        );
    }

    #[test]
    fn battery_swaps_fold_only_on_a_2_1_session() {
        use kirby_ocpp_core::ocpp::Protocol;
        let mut state = crate::state::StationState::default();
        let request = swap("BatteryIn", 1, json!([]));
        let now = Utc::now();
        assert!(!state.apply_v2(Protocol::V201, "BatterySwap", &request, &json!({}), now, 10));
        assert!(state.apply_v2(Protocol::V21, "BatterySwap", &request, &json!({}), now, 10));
        let v2 = state.v2.as_deref().expect("v2 section");
        assert_eq!(v2.v21.battery_swaps.len(), 1);
    }
}
