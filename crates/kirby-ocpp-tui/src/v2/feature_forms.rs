//! Forms and outcomes of the certificate, DER, event stream, payment and dynamic external
//! limit actions of the OCPP 2.x UI. [`super::forms::plan`] hands the forms it does not know
//! to [`plan`]; [`super::update2`] hands answers to [`response`].

use std::collections::BTreeMap;

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::{CertificateAction, ChargingRateUnit};
use kirby_ocpp_core::ocpp::v2::types::{Component, Evse, Variable};
use kirby_ocpp_core::station2::{
    CertificateRequestKind, Command2, SettlementOutcome, Snapshot2, TransactionLimit2,
};
use serde_json::Value;

use super::actions::ActionId2;
use super::app::{App2, Effect2, Mode2};
use super::forms::{
    FieldProblem, Planned, number, optional, optional_positive_f64, optional_positive_i64,
    selected, text,
};
use crate::app::{Detail, NoticeLevel};
use crate::forms::{Field, FieldKind, FieldValue, Form, FormKind};
use crate::text::{sanitize, truncate};

/// Names of the generic forms (the `kind` of [`crate::forms::Submitted::Generic`]).
const REQUEST_CERTIFICATE: &str = "request_certificate";
const EV_CERTIFICATE: &str = "ev_certificate";
const DER_ALARM: &str = "der_alarm";
const UPDATE_EXTERNAL_LIMIT: &str = "update_external_limit";
const PAY_BY_CARD: &str = "pay_by_card";
const VAT_NUMBER: &str = "validate_vat_number";
const WEB_PAYMENT_URL: &str = "web_payment_url";
const OPEN_EVENT_STREAM: &str = "open_event_stream";
const CLOSE_EVENT_STREAM: &str = "close_event_stream";

/// Labels of the sends whose answers [`response`] words.
const PAY_LABEL: &str = "pay by card";
const URL_LABEL: &str = "web payment URL";
const OPEN_LABEL: &str = "open event stream";
const STATUS_LABELS: [&str; 2] = ["request certificate", "validate VAT number"];

/// `GridEventFaultEnumType` of OCPP 2.1, in schema order.
pub(super) const GRID_EVENT_FAULTS: [&str; 11] = [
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

/// Schema limits.
const NAME_MAX: usize = 50;
const EXTRA_INFO_MAX: usize = 200;
const PSP_REF_MAX: usize = 255;
const VAT_NUMBER_MAX: usize = 20;
const SCHEMA_VERSION_MAX: usize = 50;
const EXI_MAX_V201: usize = 5600;
const EXI_MAX_V21: usize = 11_000;
/// The longest sampling period of a monitor, in seconds, and the most values per message.
const SAMPLE_MAX_S: u32 = 86_400;
const VALUES_MAX: u32 = 1000;

/// The certificate kinds of `SignCertificate`, in menu order.
const CERTIFICATE_KINDS: [(CertificateRequestKind, &str); 3] = [
    (
        CertificateRequestKind::ChargingStation,
        "ChargingStationCertificate",
    ),
    (CertificateRequestKind::V2g, "V2GCertificate"),
    (
        CertificateRequestKind::Combined,
        "combined (one certificate for both)",
    ),
];

const SETTLEMENTS: [(SettlementOutcome, &str); 3] = [
    (SettlementOutcome::Settled, "Settled"),
    (SettlementOutcome::Rejected, "Rejected"),
    (SettlementOutcome::Failed, "Failed"),
];

fn options(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// The `EVSE` select of the forms that may leave the EVSE to the station.
fn evse_or_any(evse: u32, any: &str) -> Field {
    let mut field = Field::new("EVSE", FieldKind::Select, "")
        .with_options(vec![format!("EVSE {evse} (selected)"), any.to_owned()]);
    if evse == 0 {
        field.option = 1;
    }
    field
}

/// `SignCertificate`: which certificate to request.
pub(super) fn request_certificate_form() -> Form {
    let names: Vec<&str> = CERTIFICATE_KINDS.iter().map(|(_, name)| *name).collect();
    Form::generic(
        REQUEST_CERTIFICATE,
        "Request certificate",
        vec![Field::new("certificate type", FieldKind::Select, "").with_options(options(&names))],
        1,
    )
}

/// `Get15118EVCertificate`: the action, the EXI request of the EV and, on 2.1, the number of
/// contract certificate chains (ISO 15118-20).
pub(super) fn ev_certificate_form(protocol: Protocol) -> Form {
    let exi_max = if protocol == Protocol::V21 {
        EXI_MAX_V21
    } else {
        EXI_MAX_V201
    };
    let mut fields = vec![
        Field::new("action", FieldKind::Select, "").with_options(options(&["Install", "Update"])),
        Field::new("EXI request (base64)", FieldKind::Text, "").with_max_chars(exi_max),
        Field::new("schema version (optional)", FieldKind::OptionalText, "")
            .with_max_chars(SCHEMA_VERSION_MAX),
    ];
    if protocol == Protocol::V21 {
        fields.push(Field::new(
            "max chains (optional, ISO 15118-20)",
            FieldKind::OptionalText,
            "",
        ));
    }
    Form::generic(EV_CERTIFICATE, "EV contract certificate", fields, 1)
}

/// The control types a DER alarm can name: those of the active controls, and the type of the
/// alarm in force, without repeats.
fn alarm_types(snap: &Snapshot2) -> Vec<String> {
    let mut types: Vec<String> = Vec::new();
    let alarm = snap.der_alarm.as_ref().map(|a| a.control_type.as_str());
    let active = snap
        .der_controls
        .iter()
        .filter(|c| c.active)
        .map(|c| c.control_type.as_str());
    for name in alarm.into_iter().chain(active) {
        let name = sanitize(name);
        if !types.contains(&name) {
            types.push(name);
        }
    }
    types
}

/// `NotifyDERAlarm`: the control type (an active one), the grid event, start or end, and an
/// optional text. With an alarm in force the form opens on its type and its end.
pub(super) fn der_alarm_form(snap: &Snapshot2) -> Form {
    let mut fault = Field::new("grid event fault", FieldKind::Select, "")
        .with_options(options(&GRID_EVENT_FAULTS));
    let mut report = Field::new("report", FieldKind::Select, "")
        .with_options(options(&["the alarm starts", "the alarm ends"]));
    if let Some(alarm) = &snap.der_alarm {
        if let Some(i) = GRID_EVENT_FAULTS
            .iter()
            .position(|f| *f == alarm.grid_event_fault)
        {
            fault.option = i;
        }
        report.option = 1;
    }
    Form::generic(
        DER_ALARM,
        "DER alarm",
        vec![
            Field::new("control type", FieldKind::Select, "").with_options(alarm_types(snap)),
            fault,
            report,
            Field::new(
                "extra info (optional, at most 200 characters)",
                FieldKind::OptionalText,
                "",
            )
            .with_max_chars(EXTRA_INFO_MAX),
        ],
        1,
    )
}

/// The external system updates a Dynamic limit (K29).
pub(super) fn update_external_limit_form(max_evse: u32) -> Form {
    Form::generic(
        UPDATE_EXTERNAL_LIMIT,
        "Update external limit",
        vec![
            Field::new("EVSE (0 = whole station)", FieldKind::StationEvse, "0"),
            Field::new("profile id (optional)", FieldKind::OptionalText, ""),
            Field::new(
                "limit (optional, empty renews the profile)",
                FieldKind::OptionalText,
                "11000",
            ),
            Field::new("unit", FieldKind::Select, "").with_options(options(&[
                "the profile's (W for a new one)",
                "W",
                "A",
            ])),
            Field::new("local generation", FieldKind::Select, "")
                .with_options(options(&["no", "yes"])),
            // For a profile with `operationMode` `ExternalSetpoint`, in its unit.
            Field::new(
                "setpoint (optional, <0 discharges)",
                FieldKind::OptionalText,
                "",
            ),
        ],
        max_evse,
    )
}

/// The driver pays at the payment terminal (C18). The card details are the simulated ones.
pub(super) fn pay_by_card_form(evse: u32) -> Form {
    let names: Vec<&str> = SETTLEMENTS.iter().map(|(_, name)| *name).collect();
    Form::generic(
        PAY_BY_CARD,
        "Pay by card",
        vec![
            evse_or_any(evse, "any (the station picks one)"),
            Field::new(
                "PSP reference (optional, generated when empty)",
                FieldKind::OptionalText,
                "",
            )
            .with_max_chars(PSP_REF_MAX),
            Field::new("settlement", FieldKind::Select, "").with_options(options(&names)),
        ],
        1,
    )
}

/// `VatNumberValidation`.
pub(super) fn vat_number_form(evse: u32) -> Form {
    Form::generic(
        VAT_NUMBER,
        "Validate VAT number",
        vec![
            Field::new("VAT number (1-20 characters)", FieldKind::Text, "")
                .with_max_chars(VAT_NUMBER_MAX),
            evse_or_any(evse, "any (the card payment of any EVSE)"),
        ],
        1,
    )
}

/// The URL of the dynamic QR code of an EVSE (C25); every limit is optional.
pub(super) fn web_payment_url_form(evse: u32, max_evse: u32) -> Form {
    Form::generic(
        WEB_PAYMENT_URL,
        "Web payment URL",
        vec![
            Field::new("EVSE", FieldKind::Evse, &evse.to_string()),
            Field::new("max energy, kWh (optional)", FieldKind::OptionalText, ""),
            Field::new("max time, s (optional)", FieldKind::OptionalText, ""),
            Field::new("max cost (optional)", FieldKind::OptionalText, ""),
        ],
        max_evse,
    )
}

/// A hardwired monitor with a periodic event stream; it opens on the power of the selected
/// EVSE, sampled every 5 s and sent every minute.
pub(super) fn open_event_stream_form(evse: u32) -> Form {
    let evse_text = if evse == 0 {
        String::new()
    } else {
        evse.to_string()
    };
    Form::generic(
        OPEN_EVENT_STREAM,
        "Open event stream",
        vec![
            Field::new("component", FieldKind::Text, "EVSE").with_max_chars(NAME_MAX),
            Field::new("variable", FieldKind::Text, "Power").with_max_chars(NAME_MAX),
            Field::new("EVSE (optional)", FieldKind::OptionalText, &evse_text),
            Field::new(
                "connector (optional, needs an EVSE)",
                FieldKind::OptionalText,
                "",
            ),
            Field::new("variable instance (optional)", FieldKind::OptionalText, "")
                .with_max_chars(NAME_MAX),
            Field::new("sample every, s (1-86400)", FieldKind::Text, "5"),
            Field::new("send every, s (optional)", FieldKind::OptionalText, "60"),
            Field::new(
                "values per message (optional, at most 1000)",
                FieldKind::OptionalText,
                "",
            ),
        ],
        1,
    )
}

/// One stream of the close form: `1: EVSE.Power (open)`.
fn stream_option(id: u32, component: &str, variable: &str, state: &str) -> String {
    format!(
        "{id}: {}.{} ({})",
        sanitize(component),
        sanitize(variable),
        sanitize(state)
    )
}

/// The `monitor` choice that fits stream `pick` of the close form: "remove it" for a
/// monitor without an open stream (the only choice that works for it), else "keep it".
fn monitor_choice(snap: &Snapshot2, id: u32) -> usize {
    usize::from(
        snap.event_streams
            .iter()
            .any(|s| s.id == id && s.state == "monitor"),
    )
}

/// The stream id of an option of [`stream_option`].
fn stream_id(option: &str) -> Option<u32> {
    option
        .split_once(':')
        .and_then(|(id, _)| id.parse::<u32>().ok())
}

/// Keeps the fields of a form that depend on another one in step after a key: the `monitor`
/// choice of the close form follows the picked stream, looked up by id (the snapshot may
/// have changed since the form opened). `before` is the option of the first field before
/// the key.
pub(super) fn follow_pick(form: &mut Form, snap: &Snapshot2, before: Option<usize>) {
    if form.kind != FormKind::Generic(CLOSE_EVENT_STREAM) {
        return;
    }
    let Some(field) = form.fields.first() else {
        return;
    };
    if Some(field.option) == before {
        return;
    }
    let Some(id) = field.options.get(field.option).and_then(|o| stream_id(o)) else {
        return;
    };
    if let Some(monitor) = form.fields.get_mut(1) {
        monitor.option = monitor_choice(snap, id);
    }
}

/// Flush and close a periodic event stream; the `monitor` choice opens on (and follows) the
/// one that works for the picked stream.
pub(super) fn close_event_stream_form(snap: &Snapshot2) -> Form {
    let streams: Vec<String> = snap
        .event_streams
        .iter()
        .map(|s| stream_option(s.id, &s.component, &s.variable, &s.state))
        .collect();
    let mut monitor = Field::new("monitor", FieldKind::Select, "").with_options(options(&[
        "keep it (reports with NotifyEvent)",
        "remove it",
    ]));
    if let Some(first) = snap.event_streams.first() {
        monitor.option = monitor_choice(snap, first.id);
    }
    Form::generic(
        CLOSE_EVENT_STREAM,
        "Close event stream",
        vec![
            Field::new("stream", FieldKind::Select, "").with_options(streams),
            monitor,
        ],
        1,
    )
}

/// Runs one of the actions of this module (or of [`super::ev_forms`]): opens its form or
/// sends its command.
pub(super) fn run(app: &mut App2, id: ActionId2, fx: &mut Vec<Effect2>) {
    if super::ev_forms::run(app, id) {
        return;
    }
    let evse = app.evse;
    let max_evse = app.snapshot.evses.last().map_or(1, |e| e.id);
    let form = match id {
        ActionId2::RequestCertificate => request_certificate_form(),
        ActionId2::CertificateStatus => {
            fx.push(Effect2::Send {
                label: "certificate status".to_owned(),
                commands: vec![Command2::CertificateStatus],
                show_response: true,
            });
            return;
        }
        ActionId2::EvCertificate => ev_certificate_form(app.protocol),
        ActionId2::DerAlarm => der_alarm_form(&app.snapshot),
        ActionId2::UpdateExternalLimit => update_external_limit_form(max_evse),
        ActionId2::PayByCard => pay_by_card_form(evse),
        ActionId2::ValidateVatNumber => vat_number_form(evse),
        ActionId2::WebPaymentUrl => web_payment_url_form(evse, max_evse),
        ActionId2::OpenEventStream => open_event_stream_form(evse),
        ActionId2::CloseEventStream => close_event_stream_form(&app.snapshot),
        _ => return,
    };
    app.mode = Mode2::Form(form);
}

/// The CALL a command of this module waits for, for the pending list (so `x` can cancel it).
pub(super) fn pending_action(command: &Command2) -> Option<&'static str> {
    Some(match command {
        Command2::RequestCertificate { .. } => "SignCertificate",
        Command2::CertificateStatus => "GetCertificateStatus",
        Command2::EvCertificate { .. } => "Get15118EVCertificate",
        Command2::DerAlarm { .. } => "NotifyDERAlarm",
        Command2::OpenEventStream { .. } => "OpenPeriodicEventStream",
        Command2::CloseEventStream { .. } => "ClosePeriodicEventStream",
        Command2::ValidateVatNumber { .. } => "VatNumberValidation",
        // These wait for a CALL only in some cases (`AuthorizeDirectPayment`, an external
        // limit the CSMS is told about); cancelling when none is unanswered changes nothing.
        Command2::PayByCard { .. } => "Authorize",
        Command2::SetExternalLimit { .. } | Command2::UpdateExternalLimit { .. } => {
            "NotifyChargingLimit"
        }
        Command2::ClearExternalLimit { .. } => "ClearedChargingLimit",
        _ => return super::ev_forms::pending_action(command),
    })
}

/// An optional whole number of at least `min`: `None` for an empty field.
fn optional_u32(
    values: &[FieldValue],
    i: usize,
    what: &str,
    min: u32,
) -> Result<Option<u32>, FieldProblem> {
    let raw = text(values, i).trim();
    if raw.is_empty() {
        return Ok(None);
    }
    match raw.parse::<u32>() {
        Ok(n) if n >= min => Ok(Some(n)),
        _ => Err((i, format!("{what} must be a whole number, {min} or more"))),
    }
}

fn is_base64(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn plan_ev_certificate(values: &[FieldValue], protocol: Protocol) -> Result<Planned, FieldProblem> {
    let action = if selected(values, 0).0 == 1 {
        CertificateAction::Update
    } else {
        CertificateAction::Install
    };
    let exi_request = text(values, 1).trim().to_owned();
    if !is_base64(&exi_request) {
        return Err((1, "the EXI request must be base64".to_owned()));
    }
    let max_chains = if protocol == Protocol::V21 {
        optional_u32(values, 3, "max chains", 0)?
            .map(|n| i32::try_from(n).map_err(|_| (3, "max chains is too large".to_owned())))
            .transpose()?
    } else {
        None
    };
    Ok(Planned::one(
        "EV certificate",
        Command2::EvCertificate {
            action,
            exi_request,
            schema_version: optional(text(values, 2).trim()),
            max_chains,
        },
        true,
    ))
}

fn plan_der_alarm(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let control_type = selected(values, 0).1.to_owned();
    if control_type.is_empty() {
        return Err((0, "no DER control is active".to_owned()));
    }
    let grid_event_fault = selected(values, 1).1.to_owned();
    if !GRID_EVENT_FAULTS.contains(&grid_event_fault.as_str()) {
        return Err((1, "pick a grid event fault".to_owned()));
    }
    Ok(Planned::one(
        "DER alarm",
        Command2::DerAlarm {
            control_type,
            grid_event_fault,
            ended: selected(values, 2).0 == 1,
            extra_info: optional(text(values, 3).trim()),
        },
        false,
    ))
}

fn plan_update_external_limit(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let evse: u32 = number(values, 0, "EVSE")?;
    let profile_id = match text(values, 1).trim() {
        "" => None,
        raw => Some(
            raw.parse::<i32>()
                .map_err(|_| (1, "profile id must be a whole number".to_owned()))?,
        ),
    };
    let limit = match text(values, 2).trim() {
        "" => None,
        raw => match raw.parse::<f64>() {
            Ok(n) if n.is_finite() && n >= 0.0 => Some(n),
            _ => return Err((2, "limit must be a number, 0 or more".to_owned())),
        },
    };
    let unit = match selected(values, 3).0 {
        1 => Some(ChargingRateUnit::W),
        2 => Some(ChargingRateUnit::A),
        _ => None,
    };
    // Signed: a setpoint below 0 asks the EV to discharge.
    let setpoint = match text(values, 5).trim() {
        "" => None,
        raw => match raw.parse::<f64>() {
            Ok(n) if n.is_finite() => Some(n),
            _ => {
                return Err((
                    5,
                    "setpoint must be a number (below 0 discharges)".to_owned(),
                ));
            }
        },
    };
    Ok(Planned::one(
        "update external limit",
        Command2::UpdateExternalLimit {
            evse,
            profile_id,
            limit,
            unit,
            local_generation: selected(values, 4).0 == 1,
            setpoint,
        },
        false,
    ))
}

fn plan_pay_by_card(values: &[FieldValue], evse: u32) -> Planned {
    let settlement = SETTLEMENTS
        .get(selected(values, 2).0)
        .map_or_else(SettlementOutcome::default, |(s, _)| *s);
    Planned::one(
        PAY_LABEL,
        Command2::PayByCard {
            evse: (selected(values, 0).0 == 0).then_some(evse),
            psp_ref: optional(text(values, 1).trim()),
            details: BTreeMap::new(),
            settlement,
        },
        false,
    )
}

fn plan_web_payment_url(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let evse: u32 = number(values, 0, "EVSE")?;
    let limit = TransactionLimit2 {
        max_energy_wh: optional_positive_f64(values, 1, "max energy")?.map(|kwh| kwh * 1000.0),
        max_time_s: optional_positive_i64(values, 2, "max time")?,
        max_cost: optional_positive_f64(values, 3, "max cost")?,
    };
    Ok(Planned::one(
        URL_LABEL,
        Command2::WebPaymentUrl {
            evse,
            max_energy_wh: limit.max_energy_wh,
            max_time_s: limit.max_time_s,
            max_cost: limit.max_cost,
        },
        true,
    ))
}

fn plan_open_event_stream(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let evse = optional_u32(values, 2, "EVSE", 1)?;
    let connector = optional_u32(values, 3, "connector", 1)?;
    if connector.is_some() && evse.is_none() {
        return Err((3, "a connector needs an EVSE".to_owned()));
    }
    let sample_s: u32 = number(values, 5, "the sampling period")?;
    if !(1..=SAMPLE_MAX_S).contains(&sample_s) {
        return Err((5, format!("sample every 1 to {SAMPLE_MAX_S} s")));
    }
    let interval = optional_u32(values, 6, "the send period", 0)?;
    let count = optional_u32(values, 7, "values per message", 0)?;
    if count.is_some_and(|n| n > VALUES_MAX) {
        return Err((7, format!("at most {VALUES_MAX} values per message")));
    }
    if interval.unwrap_or(0) == 0 && count.unwrap_or(0) == 0 {
        return Err((
            6,
            "give a send period or values per message above 0".to_owned(),
        ));
    }
    let evse = evse
        .map(|id| {
            Ok::<_, FieldProblem>(Evse {
                id: i32::try_from(id).map_err(|_| (2, "EVSE is too large".to_owned()))?,
                connector_id: connector
                    .map(|c| i32::try_from(c).map_err(|_| (3, "connector is too large".to_owned())))
                    .transpose()?,
                custom_data: None,
            })
        })
        .transpose()?;
    Ok(Planned::one(
        OPEN_LABEL,
        Command2::OpenEventStream {
            component: Component {
                evse,
                name: text(values, 0).trim().to_owned(),
                instance: None,
                custom_data: None,
            },
            variable: Variable {
                name: text(values, 1).trim().to_owned(),
                instance: optional(text(values, 4).trim()),
                custom_data: None,
            },
            sample_s,
            interval,
            values: count,
        },
        false,
    ))
}

fn plan_close_event_stream(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let id = stream_id(selected(values, 0).1)
        .ok_or_else(|| (0, "no event stream is open".to_owned()))?;
    Ok(Planned::one(
        "close event stream",
        Command2::CloseEventStream {
            id,
            remove_monitor: selected(values, 1).0 == 1,
        },
        false,
    ))
}

/// Turns the values of a form of this module into the commands to send; `evse` is the
/// selected EVSE.
pub(super) fn plan(
    kind: &str,
    values: &[FieldValue],
    evse: u32,
    protocol: Protocol,
) -> Result<Planned, FieldProblem> {
    match kind {
        REQUEST_CERTIFICATE => {
            let certificate_type = CERTIFICATE_KINDS
                .get(selected(values, 0).0)
                .map_or_else(CertificateRequestKind::default, |(k, _)| *k);
            Ok(Planned::one(
                "request certificate",
                Command2::RequestCertificate { certificate_type },
                false,
            ))
        }
        EV_CERTIFICATE => plan_ev_certificate(values, protocol),
        DER_ALARM => plan_der_alarm(values),
        UPDATE_EXTERNAL_LIMIT => plan_update_external_limit(values),
        PAY_BY_CARD => Ok(plan_pay_by_card(values, evse)),
        VAT_NUMBER => Ok(Planned::one(
            "validate VAT number",
            Command2::ValidateVatNumber {
                vat_number: text(values, 0).trim().to_owned(),
                evse: (selected(values, 1).0 == 0).then_some(evse),
            },
            false,
        )),
        WEB_PAYMENT_URL => plan_web_payment_url(values),
        OPEN_EVENT_STREAM => plan_open_event_stream(values),
        CLOSE_EVENT_STREAM => plan_close_event_stream(values),
        _ => super::ev_forms::plan(kind, values)
            .unwrap_or_else(|| Err((0, "unknown form".to_owned()))),
    }
}

fn status_of(payload: &Value) -> Option<String> {
    payload.get("status").and_then(Value::as_str).map(sanitize)
}

fn level_of(status: &str) -> NoticeLevel {
    if status == "Accepted" {
        NoticeLevel::Success
    } else {
        NoticeLevel::Error
    }
}

/// The URL as lines of at most `width` characters (the detail view does not wrap).
fn url_lines(url: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = url.chars().collect();
    chars
        .chunks(width.max(16))
        .map(|chunk| chunk.iter().collect())
        .collect()
}

/// Words the answer of a send of this module; `false` leaves it to the general texts.
pub(super) fn response(app: &mut App2, label: &str, payload: &Value) -> bool {
    match label {
        URL_LABEL => {
            let Some(url) = payload.get("url").and_then(Value::as_str) else {
                return false;
            };
            let shown = sanitize(url);
            let width = usize::from(app.size.0.saturating_sub(6));
            let mut lines = url_lines(&shown, width);
            lines.push(String::new());
            lines.push("c or y copies the URL; Esc closes.".to_owned());
            app.mode = Mode2::Detail(Detail {
                title: "Web payment URL".to_owned(),
                lines,
                scroll: 0,
                copy: shown,
            });
            app.notify(NoticeLevel::Success, "web payment URL ready: c copies it");
            true
        }
        PAY_LABEL => {
            let status = status_of(payload).unwrap_or_else(|| "?".to_owned());
            let psp = payload
                .get("psp_ref")
                .and_then(Value::as_str)
                .map_or_else(String::new, |p| truncate(&sanitize(p), 40));
            let evse = payload.get("evse").and_then(Value::as_u64).unwrap_or(0);
            let text = match payload.get("transaction_id").and_then(Value::as_str) {
                Some(tx) if status == "Accepted" => format!(
                    "card payment {psp} accepted on EVSE {evse}; transaction {} runs",
                    sanitize(tx)
                ),
                None if status == "Accepted" => format!(
                    "card payment {psp} accepted on EVSE {evse}; the transaction starts when the EV is plugged in"
                ),
                _ => format!(
                    "card payment {psp} on EVSE {evse}: {}",
                    super::update::status_in_words(&status, Some(evse))
                ),
            };
            app.notify(level_of(&status), text);
            true
        }
        OPEN_LABEL => {
            let status = status_of(payload).unwrap_or_else(|| "?".to_owned());
            let id = payload.get("id").and_then(Value::as_u64).unwrap_or(0);
            if status == "Accepted" {
                app.notify(NoticeLevel::Success, format!("event stream {id} opened"));
            } else {
                app.notify(
                    NoticeLevel::Error,
                    format!("event stream {id}: {status}; the monitor reports with NotifyEvent"),
                );
            }
            true
        }
        _ if STATUS_LABELS.contains(&label) => match status_of(payload) {
            Some(status) => {
                app.notify(level_of(&status), format!("{label}: {status}"));
                true
            }
            None => false,
        },
        _ => super::ev_forms::response(app, label, payload),
    }
}
