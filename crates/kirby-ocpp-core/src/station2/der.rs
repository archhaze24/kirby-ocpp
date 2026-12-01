//! OCPP 2.1 DER control (R04, R05, R01.FR.03): the store of DER controls with its supersede
//! rules, `SetDERControl`, `GetDERControl` (with `ReportDERControl`), `ClearDERControl`,
//! `NotifyDERStartStop` at the start and end of scheduled controls, and `NotifyDERAlarm`
//! for simulated grid events (the `der_alarm` command).
//!
//! The station keeps the controls as received and reports them back; they do not change the
//! power it draws. Only `ACDERCtrlr` is exposed (the station has no DC inverter), and its
//! read-only `ModesSupported` decides which control types are supported.

use std::collections::VecDeque;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::actor::{Station2Actor, TimerKey2};
use super::calls::call_failure;
use super::command::Outcome2;
use super::snapshot::{DerAlarmView, DerControlView};
use super::types::{ItemsPer, Origin2, Reply2};
use crate::error::{CallError, StationError};
use crate::ocpp::Protocol;
use crate::ocpp::action::Action;
use crate::ocpp::responder::Responder;
use crate::ocpp::schema::SchemaRegistry;
use crate::ocpp::v2::messages::{
    ClearDerControl, ClearDerControlRequest, ClearDerControlResponse, DerControlStatus,
    GetDerControl, GetDerControlRequest, GetDerControlResponse, NotifyDerAlarm,
    NotifyDerAlarmRequest, NotifyDerStartStop, NotifyDerStartStopRequest, ReportDerControl,
    ReportDerControlRequest, SetDerControl, SetDerControlRequest, SetDerControlResponse,
};
use crate::ocpp::v2::types::StatusInfo;
use crate::station::LogLevel;

/// `ACDERCtrlr.ModesSupported`: the control types the station accepts.
pub(super) const MODES_SUPPORTED: &str =
    "FreqWatt,FreqDroop,LimitMaxDischarge,Gradients,EnterService";
/// Every `DERControlEnumType` value (the values list of `ModesSupported`).
pub(super) const CONTROL_TYPES: &str = "EnterService,FreqDroop,FreqWatt,FixedPFAbsorb,\
FixedPFInject,FixedVar,Gradients,HFMustTrip,HFMayTrip,HVMustTrip,HVMomCess,HVMayTrip,\
LimitMaxDischarge,LFMustTrip,LVMustTrip,LVMomCess,LVMayTrip,PowerMonitoringMustTrip,VoltVar,\
VoltWatt,WattPF,WattVar";
/// [`CONTROL_TYPES`] as a list.
pub(crate) const DER_CONTROL_TYPES: [&str; 22] = [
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
/// Every `GridEventFaultEnumType` value.
pub(crate) const GRID_EVENT_FAULTS: [&str; 11] = [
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
/// The most controls the station stores; more are refused with `OutOfMemory`.
pub(super) const MAX_CONTROLS: usize = 24;
/// Longest `extraInfo` of `NotifyDERAlarm` (the schema limit).
const MAX_EXTRA_INFO: usize = 200;
/// Start and stop notifications kept while they cannot be sent; the oldest go first.
const OUTBOX_LIMIT: usize = 32;
/// The request fields that carry a control, in schema order.
const FIELDS: [&str; 8] = [
    "curve",
    "enterService",
    "fixedPFAbsorb",
    "fixedPFInject",
    "fixedVar",
    "freqDroop",
    "gradient",
    "limitMaxDischarge",
];

/// Whether `text` is a `DERControlEnumType` value.
pub(crate) fn is_control_type(text: &str) -> bool {
    DER_CONTROL_TYPES.contains(&text)
}

fn is_supported(control_type: &str) -> bool {
    MODES_SUPPORTED.split(',').any(|mode| mode == control_type)
}

/// The request field that holds a control of `control_type` (R04.FR.16).
fn control_field(control_type: &str) -> &'static str {
    match control_type {
        "FixedPFAbsorb" => "fixedPFAbsorb",
        "FixedPFInject" => "fixedPFInject",
        "FixedVar" => "fixedVar",
        "LimitMaxDischarge" => "limitMaxDischarge",
        "FreqDroop" => "freqDroop",
        "EnterService" => "enterService",
        "Gradients" => "gradient",
        _ => "curve",
    }
}

/// One stored DER control.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct DerControl {
    pub id: String,
    pub control_type: String,
    pub is_default: bool,
    pub is_superseded: bool,
    /// The control object as received.
    pub body: Value,
    pub priority: i64,
    pub start: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
    /// `NotifyDERStartStop` with `started = true` was reported (scheduled controls).
    pub started: bool,
    /// Scheduled controls this one supersedes when it starts (R04.FR.07).
    pub supersedes_at_start: Vec<String>,
}

impl DerControl {
    /// When a scheduled control ends; an end past the last representable date saturates to
    /// it, so such a control never ends.
    fn end(&self) -> Option<DateTime<Utc>> {
        let start = self.start?;
        let millis = self.duration_s? * 1000.0;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the duration is checked to be positive and finite; huge values saturate"
        )]
        let millis = millis.min(9.0e15) as i64;
        Some(
            start
                .checked_add_signed(chrono::Duration::milliseconds(millis))
                .unwrap_or(DateTime::<Utc>::MAX_UTC),
        )
    }

    /// A scheduled control in its time window that nothing superseded.
    fn is_running(&self, now: DateTime<Utc>) -> bool {
        !self.is_default
            && !self.is_superseded
            && self.start.is_some_and(|start| start <= now)
            && self.end().is_none_or(|end| now < end)
    }

    /// The `SetDERControlRequest` that installs this control again.
    fn request(&self) -> Value {
        let mut request = json!({
            "isDefault": self.is_default,
            "controlId": self.id,
            "controlType": self.control_type,
        });
        if let Some(object) = request.as_object_mut() {
            object.insert(
                control_field(&self.control_type).to_owned(),
                self.body.clone(),
            );
        }
        request
    }

    /// The `*GetType` entry of `ReportDERControl` and the array it goes into.
    fn report_entry(&self) -> (&'static str, Value) {
        let field = control_field(&self.control_type);
        let entry = match field {
            "curve" => json!({
                "id": self.id, "curveType": self.control_type, "isDefault": self.is_default,
                "isSuperseded": self.is_superseded, "curve": self.body,
            }),
            "enterService" | "gradient" => json!({"id": self.id, field: self.body}),
            "fixedPFAbsorb" | "fixedPFInject" => json!({
                "id": self.id, "isDefault": self.is_default,
                "isSuperseded": self.is_superseded, "fixedPF": self.body,
            }),
            _ => json!({
                "id": self.id, "isDefault": self.is_default,
                "isSuperseded": self.is_superseded, field: self.body,
            }),
        };
        (field, entry)
    }
}

/// Why a request is refused: the status and the `statusInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refusal {
    pub status: DerControlStatus,
    pub reason: &'static str,
    pub info: String,
}

fn refuse(status: DerControlStatus, reason: &'static str, info: impl Into<String>) -> Refusal {
    Refusal {
        status,
        reason,
        info: info.into(),
    }
}

fn status_info(reason: &str, info: &str) -> StatusInfo {
    StatusInfo {
        reason_code: reason.to_owned(),
        additional_info: Some(info.chars().take(1024).collect()),
        custom_data: None,
    }
}

/// The control fields of a request, by name.
fn bodies(request: &SetDerControlRequest) -> [(&'static str, Option<&Value>); 8] {
    [
        (FIELDS[0], request.curve.as_ref()),
        (FIELDS[1], request.enter_service.as_ref()),
        (FIELDS[2], request.fixed_pf_absorb.as_ref()),
        (FIELDS[3], request.fixed_pf_inject.as_ref()),
        (FIELDS[4], request.fixed_var.as_ref()),
        (FIELDS[5], request.freq_droop.as_ref()),
        (FIELDS[6], request.gradient.as_ref()),
        (FIELDS[7], request.limit_max_discharge.as_ref()),
    ]
}

/// Checks a `SetDERControlRequest` (R04.FR.01, FR.13, FR.15, FR.17) and builds the control.
pub(super) fn check_request(request: &SetDerControlRequest) -> Result<DerControl, Refusal> {
    use DerControlStatus::{NotSupported, Rejected};
    let kind = request.control_type.as_str();
    if !is_supported(kind) {
        return Err(refuse(
            NotSupported,
            "UnsupportedParam",
            format!("{kind} is not in ACDERCtrlr.ModesSupported"),
        ));
    }
    let given: Vec<(&str, &Value)> = bodies(request)
        .into_iter()
        .filter_map(|(name, body)| body.map(|body| (name, body)))
        .collect();
    let expected = control_field(kind);
    let body = match given.as_slice() {
        [(name, body)] if *name == expected => *body,
        [] => {
            return Err(refuse(
                Rejected,
                "MissingParam",
                format!("{kind} needs the field {expected}"),
            ));
        }
        _ => {
            return Err(refuse(
                Rejected,
                "InvalidValue",
                format!("{kind} takes exactly one control, in the field {expected}"),
            ));
        }
    };
    let priority = body
        .get("priority")
        .and_then(Value::as_i64)
        .ok_or_else(|| refuse(Rejected, "InvalidValue", "priority is not an integer"))?;
    let start = match body.get("startTime") {
        None => None,
        Some(text) => Some(
            serde_json::from_value::<DateTime<Utc>>(text.clone())
                .map_err(|_| refuse(Rejected, "InvalidValue", "startTime is not a date-time"))?,
        ),
    };
    let duration_s = body.get("duration").map(Value::as_f64);
    if request.is_default && (start.is_some() || duration_s.is_some()) {
        return Err(refuse(
            Rejected,
            "InvalidValue",
            "a default control has no startTime or duration",
        ));
    }
    if !request.is_default && matches!(kind, "EnterService" | "Gradients") {
        return Err(refuse(
            Rejected,
            "InvalidValue",
            format!("{kind} exists only as a default control"),
        ));
    }
    let duration_s = match duration_s {
        None => None,
        Some(Some(seconds)) if seconds.is_finite() && seconds > 0.0 => Some(seconds),
        Some(_) => {
            return Err(refuse(
                Rejected,
                "InvalidValue",
                "duration must be positive",
            ));
        }
    };
    if !request.is_default && (start.is_none() || duration_s.is_none()) {
        return Err(refuse(
            Rejected,
            "MissingParam",
            "a scheduled control needs startTime and duration",
        ));
    }
    Ok(DerControl {
        id: request.control_id.clone(),
        control_type: kind.to_owned(),
        is_default: request.is_default,
        is_superseded: false,
        body: body.clone(),
        priority,
        start,
        duration_s,
        started: false,
        supersedes_at_start: Vec::new(),
    })
}

/// The DER alarm in force (R05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DerAlarm {
    pub control_type: String,
    pub grid_event_fault: String,
    pub since: DateTime<Utc>,
}

/// The DER controls of the station and the notifications waiting to be sent.
#[derive(Debug, Default)]
pub(crate) struct DerState {
    pub(super) controls: Vec<DerControl>,
    pub(super) alarm: Option<DerAlarm>,
    outbox: VecDeque<NotifyDerStartStopRequest>,
    reports: VecDeque<ReportDerControlRequest>,
}

impl DerState {
    /// Installs a checked control by the supersede rules R04.FR.02-08 and returns the
    /// `supersededIds` of the answer. A lower `priority` value wins; on a tie the newer
    /// control wins. A control with the id of a stored one replaces it.
    pub(super) fn install(
        &mut self,
        mut control: DerControl,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, Refusal> {
        let replaced = self
            .controls
            .iter()
            .position(|stored| stored.id == control.id)
            .map(|index| (index, self.controls.remove(index)));
        if self.controls.len() >= MAX_CONTROLS {
            if let Some((index, stored)) = replaced {
                self.controls.insert(index, stored);
            }
            return Err(refuse(
                DerControlStatus::Rejected,
                "OutOfMemory",
                format!("at most {MAX_CONTROLS} DER controls can be stored"),
            ));
        }
        let rivals: Vec<usize> = self
            .controls
            .iter()
            .enumerate()
            .filter(|(_, stored)| {
                stored.control_type == control.control_type
                    && stored.is_default == control.is_default
                    && !stored.is_superseded
            })
            .map(|(index, _)| index)
            .collect();
        let mut superseded = Vec::new();
        if rivals
            .iter()
            .any(|&index| self.controls[index].priority < control.priority)
        {
            // FR.08: a stored control with a lower priority value keeps running.
            control.is_superseded = true;
            superseded.push(control.id.clone());
        } else {
            for index in rivals {
                let stored = &mut self.controls[index];
                if stored.is_running(now) {
                    // FR.07: it runs until the new control starts.
                    control.supersedes_at_start.push(stored.id.clone());
                } else {
                    // FR.03, FR.06.
                    stored.is_superseded = true;
                    superseded.push(stored.id.clone());
                }
            }
        }
        self.controls.push(control);
        Ok(superseded)
    }

    /// Starts and ends the scheduled controls that are due at `now` (FR.07, FR.10, FR.20-22)
    /// and returns the notifications to send, in order.
    pub(super) fn tick(&mut self, now: DateTime<Utc>) -> Vec<NotifyDerStartStopRequest> {
        let mut notes = Vec::new();
        let mut due: Vec<usize> = (0..self.controls.len())
            .filter(|&index| {
                let control = &self.controls[index];
                !control.is_default
                    && !control.is_superseded
                    && !control.started
                    && control.start.is_some_and(|start| start <= now)
                    && control.end().is_some_and(|end| now < end)
            })
            .collect();
        due.sort_by_key(|&index| self.controls[index].start);
        for index in due {
            let ids = std::mem::take(&mut self.controls[index].supersedes_at_start);
            let mut superseded = Vec::new();
            for id in ids {
                if let Some(other) = self
                    .controls
                    .iter_mut()
                    .find(|other| other.id == id && !other.is_superseded)
                {
                    other.is_superseded = true;
                    superseded.push(id);
                }
            }
            let control = &mut self.controls[index];
            control.started = true;
            notes.push(NotifyDerStartStopRequest {
                control_id: control.id.clone(),
                started: true,
                timestamp: now,
                superseded_ids: (!superseded.is_empty()).then_some(superseded),
                custom_data: None,
            });
        }
        let mut kept = Vec::with_capacity(self.controls.len());
        for control in std::mem::take(&mut self.controls) {
            let ended = !control.is_default && control.end().is_none_or(|end| end <= now);
            if !ended {
                kept.push(control);
                continue;
            }
            if control.started && !control.is_superseded {
                notes.push(NotifyDerStartStopRequest {
                    control_id: control.id.clone(),
                    started: false,
                    timestamp: now,
                    superseded_ids: None,
                    custom_data: None,
                });
            }
        }
        self.controls = kept;
        notes
    }

    /// The next moment a scheduled control starts or ends.
    pub(super) fn next_change(&self) -> Option<DateTime<Utc>> {
        self.controls
            .iter()
            .filter(|control| !control.is_default)
            .flat_map(|control| {
                let start = (!control.is_superseded && !control.started)
                    .then_some(control.start)
                    .flatten();
                [start, control.end()]
            })
            .flatten()
            .min()
    }

    /// The control that runs for `control_type` at `now`: a running scheduled control, else
    /// the default one (FR.09, FR.11).
    pub(super) fn active(&self, control_type: &str, now: DateTime<Utc>) -> Option<&DerControl> {
        let of_type = || {
            self.controls
                .iter()
                .filter(move |control| control.control_type == control_type)
        };
        of_type()
            .filter(|control| control.is_running(now))
            .min_by_key(|control| control.priority)
            .or_else(|| {
                of_type()
                    .filter(|control| control.is_default && !control.is_superseded)
                    .min_by_key(|control| control.priority)
            })
    }

    /// The controls that match the filters of `GetDERControlRequest` (absent filters match
    /// everything, FR.30).
    fn matching(&self, request: &GetDerControlRequest) -> Vec<&DerControl> {
        self.controls
            .iter()
            .filter(|control| {
                request
                    .is_default
                    .is_none_or(|flag| flag == control.is_default)
                    && request
                        .control_type
                        .as_deref()
                        .is_none_or(|kind| kind == control.control_type)
                    && request
                        .control_id
                        .as_deref()
                        .is_none_or(|id| id == control.id)
            })
            .collect()
    }

    /// Clears what `ClearDERControlRequest` selects (FR.41-46).
    pub(super) fn clear(&mut self, request: &ClearDerControlRequest) -> DerControlStatus {
        let selected = |control: &DerControl| {
            control.is_default == request.is_default
                && request
                    .control_type
                    .as_deref()
                    .is_none_or(|kind| kind == control.control_type)
                && request
                    .control_id
                    .as_deref()
                    .is_none_or(|id| id == control.id)
        };
        if request.control_id.is_none()
            && let Some(kind) = request.control_type.as_deref()
            && !is_supported(kind)
        {
            return DerControlStatus::NotSupported;
        }
        let before = self.controls.len();
        self.controls.retain(|control| !selected(control));
        let cleared = before - self.controls.len();
        if cleared > 0 || (request.control_type.is_none() && request.control_id.is_none()) {
            DerControlStatus::Accepted
        } else {
            DerControlStatus::NotFound
        }
    }
}

/// The `ReportDERControl` messages for `controls`, at most `per_message` controls each, with
/// `tbc` on all but the last (FR.31, FR.32).
pub(super) fn report_requests(
    controls: &[&DerControl],
    request_id: i32,
    per_message: usize,
) -> Vec<ReportDerControlRequest> {
    let chunks: Vec<_> = controls.chunks(per_message.max(1)).collect();
    let total = chunks.len();
    chunks
        .into_iter()
        .enumerate()
        .map(|(index, chunk)| {
            let mut report = ReportDerControlRequest {
                request_id,
                tbc: (index + 1 < total).then_some(true),
                curve: None,
                enter_service: None,
                fixed_pf_absorb: None,
                fixed_pf_inject: None,
                fixed_var: None,
                freq_droop: None,
                gradient: None,
                limit_max_discharge: None,
                custom_data: None,
            };
            for control in chunk {
                let (field, entry) = control.report_entry();
                let list = match field {
                    "curve" => &mut report.curve,
                    "enterService" => &mut report.enter_service,
                    "fixedPFAbsorb" => &mut report.fixed_pf_absorb,
                    "fixedPFInject" => &mut report.fixed_pf_inject,
                    "fixedVar" => &mut report.fixed_var,
                    "freqDroop" => &mut report.freq_droop,
                    "gradient" => &mut report.gradient,
                    _ => &mut report.limit_max_discharge,
                };
                list.get_or_insert_with(Vec::new).push(entry);
            }
            report
        })
        .collect()
}

/// Reads one persisted control: `{"request": SetDERControlRequest, "isSuperseded",
/// "started", "supersedesAtStart"}`. `None` for an entry that no longer validates.
fn read_entry(entry: &Value) -> Option<DerControl> {
    let request = entry.get("request")?;
    SchemaRegistry::for_protocol(Protocol::V21)
        .ok()?
        .validate_request(SetDerControl::NAME, request)
        .ok()?;
    let typed: SetDerControlRequest = serde_json::from_value(request.clone()).ok()?;
    let mut control = check_request(&typed).ok()?;
    control.is_superseded = entry.get("isSuperseded")?.as_bool()?;
    control.started = entry.get("started")?.as_bool()?;
    control.supersedes_at_start = entry
        .get("supersedesAtStart")?
        .as_array()?
        .iter()
        .take(MAX_CONTROLS)
        .map(|id| id.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    Some(control)
}

fn entry_of(control: &DerControl) -> Value {
    json!({
        "request": control.request(),
        "isSuperseded": control.is_superseded,
        "started": control.started,
        "supersedesAtStart": control.supersedes_at_start,
    })
}

impl Station2Actor {
    /// The controls for the state file (R01.FR.03).
    pub(super) fn persist_der_controls(&self) -> Vec<Value> {
        self.der.controls.iter().map(entry_of).collect()
    }

    /// Restores the persisted controls; each entry is checked on its own and a bad one is
    /// dropped with a warning.
    pub(super) fn restore_der_controls(&mut self, entries: Vec<Value>) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        for entry in entries {
            match read_entry(&entry) {
                Some(control)
                    if self.der.controls.len() < MAX_CONTROLS
                        && self
                            .der
                            .controls
                            .iter()
                            .all(|stored| stored.id != control.id) =>
                {
                    self.der.controls.push(control);
                }
                _ => self.log(
                    LogLevel::Warn,
                    "invalid stored DER control dropped".to_owned(),
                ),
            }
        }
        self.arm_der_timer();
    }

    /// A scheduled control starts or ends.
    pub(super) fn on_der_timer(&mut self) {
        let stored = self.der.controls.len();
        let notes = self.der.tick(self.clock.now_utc());
        // A control that started, ended or expired unstarted changes the state file.
        if !notes.is_empty() || self.der.controls.len() != stored {
            self.mark_dirty();
        }
        for note in notes {
            let state = if note.started { "started" } else { "ended" };
            self.log(
                LogLevel::Info,
                format!(
                    "DER control {} {state}",
                    super::link::sanitize(&note.control_id)
                ),
            );
            self.der.outbox.push_back(note);
            if self.der.outbox.len() > OUTBOX_LIMIT {
                self.der.outbox.pop_front();
            }
        }
        self.flush_der_notifications();
        self.arm_der_timer();
    }

    fn arm_der_timer(&mut self) {
        match self.der.next_change() {
            Some(at) => {
                let delay = (at - self.clock.now_utc())
                    .to_std()
                    .unwrap_or(Duration::ZERO);
                self.timers.set(TimerKey2::DerSchedule, delay);
            }
            None => {
                self.timers.cancel(&TimerKey2::DerSchedule);
            }
        }
    }

    /// Sends the start and stop notifications that are waiting; called after an accepted
    /// boot and after a reconnect.
    pub(super) fn flush_der_notifications(&mut self) {
        if self.link.conn.is_none()
            || self
                .may_send(NotifyDerStartStop::NAME, Origin2::Station)
                .is_err()
        {
            return;
        }
        for note in std::mem::take(&mut self.der.outbox) {
            let retry = note.clone();
            self.call::<NotifyDerStartStop>(Origin2::Station, &note, move |actor, result| {
                if matches!(
                    result,
                    Err(CallError::Closed { .. }
                        | CallError::NotConnected
                        | CallError::NotRegistered { .. })
                ) && actor.der.outbox.len() < OUTBOX_LIMIT
                {
                    actor.der.outbox.push_back(retry);
                }
            });
        }
    }

    /// Sends the queued `ReportDERControl` messages, in order.
    pub(super) fn on_der_report_timer(&mut self) {
        for report in std::mem::take(&mut self.der.reports) {
            self.call::<ReportDerControl>(Origin2::Triggered, &report, |actor, result| {
                if let Err(error) = result {
                    actor.log(
                        LogLevel::Warn,
                        format!("ReportDERControl failed, the report is incomplete: {error}"),
                    );
                }
            });
        }
    }

    /// `Command2::DerAlarm` (R05): a simulated grid event makes the station deviate because
    /// of the active control of `control_type`, or (`ended`) no longer.
    pub(super) fn cmd_der_alarm(
        &mut self,
        control_type: &str,
        grid_event_fault: &str,
        ended: bool,
        extra_info: Option<String>,
        reply: Reply2,
    ) {
        if let Err(error) =
            self.check_der_alarm(control_type, grid_event_fault, ended, extra_info.as_deref())
        {
            let _ = reply.send(Err(error));
            return;
        }
        let now = self.clock.now_utc();
        let request = NotifyDerAlarmRequest {
            control_type: control_type.to_owned(),
            grid_event_fault: Some(grid_event_fault.to_owned()),
            alarm_ended: ended.then_some(true),
            timestamp: now,
            extra_info,
            custom_data: None,
        };
        let alarm = (!ended).then(|| DerAlarm {
            control_type: control_type.to_owned(),
            grid_event_fault: grid_event_fault.to_owned(),
            since: now,
        });
        self.call::<NotifyDerAlarm>(Origin2::Station, &request, move |actor, result| {
            let answer = result
                .map(|response| {
                    // R05.FR.03/04: a new alarm takes over without ending the old one.
                    actor.der.alarm = alarm;
                    Outcome2::Response {
                        payload: serde_json::to_value(&response).unwrap_or(Value::Null),
                    }
                })
                .map_err(call_failure);
            let _ = reply.send(answer);
        });
    }

    fn check_der_alarm(
        &self,
        control_type: &str,
        grid_event_fault: &str,
        ended: bool,
        extra_info: Option<&str>,
    ) -> Result<(), StationError> {
        let invalid = |text: String| Err(StationError::InvalidArgument(text));
        if self.protocol() != Protocol::V21 {
            return invalid("DER control requires OCPP 2.1".to_owned());
        }
        if !is_control_type(control_type) {
            return invalid(format!(
                "unknown DER control type {}",
                super::link::sanitize(control_type)
            ));
        }
        if !GRID_EVENT_FAULTS.contains(&grid_event_fault) {
            return invalid(format!(
                "unknown grid event fault {}",
                super::link::sanitize(grid_event_fault)
            ));
        }
        if extra_info.is_some_and(|text| text.chars().count() > MAX_EXTRA_INFO) {
            return invalid(format!(
                "extra_info has more than {MAX_EXTRA_INFO} characters"
            ));
        }
        let state = |reason: String| {
            Err(StationError::InvalidState {
                connector: None,
                reason,
            })
        };
        if ended {
            if self
                .der
                .alarm
                .as_ref()
                .is_none_or(|alarm| alarm.control_type != control_type)
            {
                return state(format!("no DER alarm of {control_type} is in force"));
            }
        } else if self
            .der
            .active(control_type, self.clock.now_utc())
            .is_none()
        {
            return state(format!("no DER control of {control_type} is active"));
        }
        Ok(())
    }

    /// Refreshes the DER rows of the snapshot.
    pub(super) fn refresh_der_view(&mut self) {
        let now = self.clock.now_utc();
        let views: Vec<DerControlView> = self
            .der
            .controls
            .iter()
            .map(|control| DerControlView {
                id: control.id.clone(),
                control_type: control.control_type.clone(),
                is_default: control.is_default,
                is_superseded: control.is_superseded,
                active: self
                    .der
                    .active(&control.control_type, now)
                    .is_some_and(|active| active.id == control.id),
                priority: control.priority,
                start_time: control.start,
                duration_s: control.duration_s,
            })
            .collect();
        if self.state.der_controls != views {
            self.state.der_controls = views;
        }
        let alarm = self.der.alarm.as_ref().map(|alarm| DerAlarmView {
            control_type: alarm.control_type.clone(),
            grid_event_fault: alarm.grid_event_fault.clone(),
            since: alarm.since,
        });
        if self.state.der_alarm != alarm {
            self.state.der_alarm = alarm;
        }
    }
}

/// `SetDERControl` (R04.FR.01-17).
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn set_der_control(
    actor: &mut Station2Actor,
    responder: Responder<SetDerControl>,
    request: SetDerControlRequest,
) {
    let now = actor.clock.now_utc();
    let outcome = check_request(&request).and_then(|control| actor.der.install(control, now));
    let response = match outcome {
        Ok(superseded) => {
            actor.log(
                LogLevel::Info,
                format!(
                    "DER control {} ({}) installed",
                    super::link::sanitize(&request.control_id),
                    request.control_type
                ),
            );
            SetDerControlResponse {
                status: DerControlStatus::Accepted,
                status_info: None,
                superseded_ids: (!superseded.is_empty()).then_some(superseded),
                custom_data: None,
            }
        }
        Err(refusal) => SetDerControlResponse {
            status: refusal.status,
            status_info: Some(status_info(refusal.reason, &refusal.info)),
            superseded_ids: None,
            custom_data: None,
        },
    };
    let accepted = response.status == DerControlStatus::Accepted;
    actor.respond(responder, response);
    if accepted {
        actor.flush_now();
        // A control whose start time has passed starts at once.
        actor.arm_der_timer();
    }
}

/// `GetDERControl` (R04.FR.30-37).
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn get_der_control(
    actor: &mut Station2Actor,
    responder: Responder<GetDerControl>,
    request: GetDerControlRequest,
) {
    let respond = |actor: &Station2Actor, responder, status, info: Option<StatusInfo>| {
        actor.respond(
            responder,
            GetDerControlResponse {
                status,
                status_info: info,
                custom_data: None,
            },
        );
    };
    if let Some(kind) = request.control_type.as_deref()
        && !is_supported(kind)
    {
        let info = status_info("UnsupportedParam", "the control type is not supported");
        respond(actor, responder, DerControlStatus::NotSupported, Some(info));
        return;
    }
    let matching = actor.der.matching(&request);
    if matching.is_empty() {
        let info = status_info("NotFound", "no DER control matches");
        respond(actor, responder, DerControlStatus::NotFound, Some(info));
        return;
    }
    let per_message = actor
        .items_per_message(ItemsPer::GetReport)
        .min(MAX_CONTROLS);
    let reports = report_requests(&matching, request.request_id, per_message);
    actor.der.reports.extend(reports);
    respond(actor, responder, DerControlStatus::Accepted, None);
    // The reports follow the answer.
    actor.timers.set(TimerKey2::DerReport, Duration::ZERO);
}

/// `ClearDERControl` (R04.FR.41-46).
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(super) fn clear_der_control(
    actor: &mut Station2Actor,
    responder: Responder<ClearDerControl>,
    request: ClearDerControlRequest,
) {
    let status = actor.der.clear(&request);
    let info = match status {
        DerControlStatus::NotFound => Some(status_info("NotFound", "no DER control matches")),
        DerControlStatus::NotSupported => Some(status_info(
            "UnsupportedParam",
            "the control type is not supported",
        )),
        _ => None,
    };
    actor.respond(
        responder,
        ClearDerControlResponse {
            status,
            status_info: info,
            custom_data: None,
        },
    );
    if status == DerControlStatus::Accepted {
        actor.flush_now();
        actor.arm_der_timer();
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(second: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + chrono::Duration::seconds(second)
    }

    fn request(value: Value) -> SetDerControlRequest {
        serde_json::from_value(value).unwrap()
    }

    fn droop(id: &str, default: bool, priority: i64, window: Option<(i64, f64)>) -> DerControl {
        let mut body = json!({"priority": priority, "overFreq": 50.5, "underFreq": 49.5,
            "overDroop": 0.05, "underDroop": 0.05, "responseTime": 10});
        if let Some((start, duration)) = window {
            body["startTime"] = json!(at(start));
            body["duration"] = json!(duration);
        }
        check_request(&request(json!({
            "isDefault": default, "controlId": id, "controlType": "FreqDroop", "freqDroop": body
        })))
        .unwrap()
    }

    fn status_of(value: Value) -> Result<(), (DerControlStatus, &'static str)> {
        check_request(&request(value))
            .map(drop)
            .map_err(|refusal| (refusal.status, refusal.reason))
    }

    #[test]
    fn the_value_lists_match_the_schema() {
        assert_eq!(DER_CONTROL_TYPES.join(","), CONTROL_TYPES);
        let schema: Value = serde_json::from_str(include_str!(
            "../../schemas/ocpp21/NotifyDERAlarmRequest.json"
        ))
        .unwrap();
        let enums = |name: &str| -> Vec<String> {
            serde_json::from_value(schema["definitions"][name]["enum"].clone()).unwrap()
        };
        assert_eq!(enums("DERControlEnumType"), DER_CONTROL_TYPES);
        assert_eq!(enums("GridEventFaultEnumType"), GRID_EVENT_FAULTS);
        assert!(MODES_SUPPORTED.split(',').all(is_control_type));
    }

    #[test]
    fn requests_are_checked_in_the_order_of_the_rules() {
        use DerControlStatus::{NotSupported, Rejected};
        let curve = json!({"priority": 1, "yUnit": "PctMaxW", "curveData": [{"x": 1, "y": 2}]});
        // FR.01: not in ModesSupported.
        assert_eq!(
            status_of(
                json!({"isDefault": true, "controlId": "a", "controlType": "VoltVar", "curve": curve})
            ),
            Err((NotSupported, "UnsupportedParam"))
        );
        // FR.17: the wrong field, or two of them.
        assert_eq!(
            status_of(
                json!({"isDefault": true, "controlId": "a", "controlType": "FreqDroop", "curve": curve})
            ),
            Err((Rejected, "InvalidValue"))
        );
        assert_eq!(
            status_of(
                json!({"isDefault": true, "controlId": "a", "controlType": "FreqWatt",
                "curve": curve, "gradient": {"priority": 1, "gradient": 1, "softGradient": 1}})
            ),
            Err((Rejected, "InvalidValue"))
        );
        assert_eq!(
            status_of(json!({"isDefault": true, "controlId": "a", "controlType": "FreqWatt"})),
            Err((Rejected, "MissingParam"))
        );
        // FR.13: a default with a time window.
        let mut timed = curve.clone();
        timed["startTime"] = json!(at(0));
        assert_eq!(
            status_of(
                json!({"isDefault": true, "controlId": "a", "controlType": "FreqWatt", "curve": timed})
            ),
            Err((Rejected, "InvalidValue"))
        );
        // FR.15: EnterService and Gradients are defaults only.
        let gradient = json!({"priority": 1, "gradient": 1, "softGradient": 1});
        assert_eq!(
            status_of(
                json!({"isDefault": false, "controlId": "a", "controlType": "Gradients", "gradient": gradient})
            ),
            Err((Rejected, "InvalidValue"))
        );
        // A scheduled control needs both startTime and duration.
        assert_eq!(
            status_of(
                json!({"isDefault": false, "controlId": "a", "controlType": "FreqWatt", "curve": timed})
            ),
            Err((Rejected, "MissingParam"))
        );
        timed["duration"] = json!(0);
        assert_eq!(
            status_of(
                json!({"isDefault": false, "controlId": "a", "controlType": "FreqWatt", "curve": timed})
            ),
            Err((Rejected, "InvalidValue"))
        );
        timed["duration"] = json!(900);
        assert_eq!(
            status_of(
                json!({"isDefault": false, "controlId": "a", "controlType": "FreqWatt", "curve": timed})
            ),
            Ok(())
        );
        assert_eq!(
            status_of(
                json!({"isDefault": true, "controlId": "g", "controlType": "Gradients", "gradient": gradient})
            ),
            Ok(())
        );
    }

    #[test]
    fn defaults_supersede_by_priority() {
        let mut store = DerState::default();
        // FR.02.
        assert_eq!(store.install(droop("a", true, 5, None), at(0)), Ok(vec![]));
        // FR.03: a lower priority value supersedes the stored default.
        assert_eq!(
            store.install(droop("b", true, 3, None), at(0)),
            Ok(vec!["a".to_owned()])
        );
        // A higher value is superseded at once.
        assert_eq!(
            store.install(droop("c", true, 4, None), at(0)),
            Ok(vec!["c".to_owned()])
        );
        let superseded: Vec<_> = store.controls.iter().map(|c| c.is_superseded).collect();
        assert_eq!(superseded, [true, false, true]);
        assert_eq!(
            store.active("FreqDroop", at(0)).map(|c| c.id.as_str()),
            Some("b")
        );
        // The same id replaces the stored control.
        assert_eq!(store.install(droop("b", true, 9, None), at(0)), Ok(vec![]));
        assert_eq!(store.controls.len(), 3);
    }

    #[test]
    fn scheduled_controls_follow_fr_05_to_fr_08() {
        let mut store = DerState::default();
        // FR.05 and FR.06: a pending control is superseded at once.
        assert_eq!(
            store.install(droop("s1", false, 5, Some((100, 10.0))), at(0)),
            Ok(vec![])
        );
        assert_eq!(
            store.install(droop("s2", false, 4, Some((200, 10.0))), at(0)),
            Ok(vec!["s1".to_owned()])
        );
        // The running control: FR.08 keeps it, FR.07 replaces it at the new start.
        store.tick(at(200));
        assert!(store.controls.iter().any(|c| c.id == "s2" && c.started));
        assert_eq!(
            store.install(droop("s3", false, 6, Some((205, 10.0))), at(201)),
            Ok(vec!["s3".to_owned()])
        );
        assert_eq!(
            store.install(droop("s4", false, 2, Some((205, 10.0))), at(201)),
            Ok(vec![])
        );
        assert_eq!(
            store.active("FreqDroop", at(203)).map(|c| c.id.as_str()),
            Some("s2")
        );
        let notes = store.tick(at(205));
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].control_id, "s4");
        assert_eq!(notes[0].superseded_ids, Some(vec!["s2".to_owned()]));
        assert_eq!(
            store.active("FreqDroop", at(206)).map(|c| c.id.as_str()),
            Some("s4")
        );
        // FR.10, FR.22: s2 ends without a stop (it was superseded), s4 reports its end; the
        // superseded s1 and s3 are deleted after their windows too.
        let notes = store.tick(at(215));
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].started && notes[0].control_id == "s4");
        assert_eq!(store.controls.len(), 0);
        assert_eq!(store.next_change(), None);
    }

    #[test]
    fn a_window_past_the_last_date_never_ends() {
        let mut store = DerState::default();
        // The end of a 1e13 s window does not fit a date: the control starts and keeps running.
        store
            .install(droop("long", false, 1, Some((10, 1.0e13))), at(0))
            .unwrap();
        assert_eq!(store.tick(at(5)).len(), 0);
        assert_eq!(store.controls.len(), 1);
        assert_eq!(store.next_change(), Some(at(10)));
        let notes = store.tick(at(10));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].started && notes[0].control_id == "long");
        assert_eq!(store.next_change(), Some(DateTime::<Utc>::MAX_UTC));
        assert_eq!(
            store
                .active("FreqDroop", at(1_000_000))
                .map(|c| c.id.as_str()),
            Some("long")
        );
        assert_eq!(store.tick(at(1_000_000)).len(), 0);
        assert_eq!(store.controls.len(), 1);
    }

    #[test]
    fn the_default_runs_when_no_scheduled_control_does() {
        let mut store = DerState::default();
        store.install(droop("d", true, 1, None), at(0)).unwrap();
        // FR.04: a default does not supersede a scheduled control.
        assert_eq!(
            store.install(droop("s", false, 9, Some((10, 5.0))), at(0)),
            Ok(vec![])
        );
        assert_eq!(store.next_change(), Some(at(10)));
        assert_eq!(
            store.active("FreqDroop", at(5)).map(|c| c.id.as_str()),
            Some("d")
        );
        let notes = store.tick(at(10));
        assert!(notes[0].started && notes[0].superseded_ids.is_none());
        assert_eq!(store.next_change(), Some(at(15)));
        assert_eq!(
            store.active("FreqDroop", at(12)).map(|c| c.id.as_str()),
            Some("s")
        );
        store.tick(at(15));
        assert_eq!(
            store.active("FreqDroop", at(16)).map(|c| c.id.as_str()),
            Some("d")
        );
        // A window that passed before it started is deleted without notifications.
        store
            .install(droop("late", false, 1, Some((20, 1.0))), at(0))
            .unwrap();
        assert_eq!(store.tick(at(30)).len(), 0);
        assert_eq!(store.controls.len(), 1);
    }

    #[test]
    fn the_store_is_bounded() {
        let mut store = DerState::default();
        for n in 0..MAX_CONTROLS {
            store
                .install(droop(&format!("c{n}"), true, 1, None), at(0))
                .unwrap();
        }
        let refusal = store
            .install(droop("extra", true, 1, None), at(0))
            .unwrap_err();
        assert_eq!(refusal.reason, "OutOfMemory");
        // Replacing a stored id still works when full.
        assert!(store.install(droop("c3", true, 0, None), at(0)).is_ok());
        assert_eq!(store.controls.len(), MAX_CONTROLS);
    }

    #[test]
    fn clear_follows_fr_41_to_46() {
        use DerControlStatus::{Accepted, NotFound, NotSupported};
        let mut store = DerState::default();
        store.install(droop("d", true, 1, None), at(0)).unwrap();
        store
            .install(droop("s", false, 1, Some((10, 5.0))), at(0))
            .unwrap();
        let clear = |default, kind: Option<&str>, id: Option<&str>| ClearDerControlRequest {
            is_default: default,
            control_type: kind.map(str::to_owned),
            control_id: id.map(str::to_owned),
            custom_data: None,
        };
        assert_eq!(
            store.clear(&clear(true, Some("VoltVar"), None)),
            NotSupported
        );
        assert_eq!(store.clear(&clear(true, Some("FreqWatt"), None)), NotFound);
        assert_eq!(store.clear(&clear(false, None, Some("d"))), NotFound);
        assert_eq!(store.clear(&clear(true, None, Some("d"))), Accepted);
        assert_eq!(store.clear(&clear(true, None, None)), Accepted);
        assert_eq!(
            store.clear(&clear(false, Some("FreqDroop"), None)),
            Accepted
        );
        assert_eq!(store.controls.len(), 0);
    }

    #[test]
    fn reports_group_by_field_and_chunk_with_tbc() {
        let mut store = DerState::default();
        store.install(droop("d", true, 1, None), at(0)).unwrap();
        let curve = json!({"priority": 1, "yUnit": "PctMaxW", "curveData": [{"x": 1, "y": 2}]});
        let watt = check_request(&request(json!({"isDefault": true, "controlId": "w",
            "controlType": "FreqWatt", "curve": curve})))
        .unwrap();
        store.install(watt, at(0)).unwrap();
        let service = check_request(&request(json!({"isDefault": true, "controlId": "e",
            "controlType": "EnterService", "enterService": {"priority": 1, "highVoltage": 250,
            "lowVoltage": 210, "highFreq": 50.5, "lowFreq": 49.5}})))
        .unwrap();
        store.install(service, at(0)).unwrap();
        let all: Vec<&DerControl> = store.controls.iter().collect();
        let registry = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        let one = report_requests(&all, 7, 24);
        assert_eq!(one.len(), 1);
        let payload = serde_json::to_value(&one[0]).unwrap();
        registry
            .validate_request(ReportDerControl::NAME, &payload)
            .unwrap();
        assert_eq!(payload["curve"][0]["curveType"], "FreqWatt");
        assert_eq!(
            payload["enterService"][0],
            json!({"id": "e", "enterService": all[2].body})
        );
        assert_eq!(payload["freqDroop"][0]["isSuperseded"], false);
        assert!(payload.get("tbc").is_none());
        let chunked = report_requests(&all, 7, 2);
        assert_eq!(chunked.len(), 2);
        assert_eq!((chunked[0].tbc, chunked[1].tbc), (Some(true), None));
        assert!(chunked.iter().all(|report| report.request_id == 7));
    }

    #[test]
    fn persisted_entries_round_trip_and_bad_ones_are_dropped() {
        let mut control = droop("s", false, 2, Some((10, 5.0)));
        control.started = true;
        control.supersedes_at_start = vec!["x".to_owned()];
        let entry = entry_of(&control);
        assert_eq!(read_entry(&entry), Some(control));
        let mut bad = entry.clone();
        bad["request"]["controlType"] = json!("Nope");
        assert_eq!(read_entry(&bad), None);
        let mut unsupported = entry;
        unsupported["request"]["controlType"] = json!("VoltVar");
        assert_eq!(read_entry(&unsupported), None);
    }
}
