//! Forms and outcomes of the battery swap actions (OCPP 2.1) and of the ISO 15118 charging
//! needs (OCPP 2.0.1 and 2.1). [`super::feature_forms`] hands them the actions, the forms and
//! the answers it does not know.

use kirby_ocpp_core::ocpp::v2::messages::ConnectorStatus;
use kirby_ocpp_core::station2::{BatteryInput, BatteryView, Command2, Snapshot2};
use serde_json::Value;

use super::actions::ActionId2;
use super::app::{App2, Mode2};
use super::forms::{
    FieldProblem, Planned, number, optional, selected, text, token_type, token_type_field,
};
use crate::app::NoticeLevel;
use crate::forms::{Field, FieldKind, FieldValue, Form, ID_TOKEN_MAX_V21};
use crate::text::{sanitize, truncate};

/// Names of the generic forms (the `kind` of [`crate::forms::Submitted::Generic`]).
const BATTERY_IN: &str = "battery_in";
const BATTERY_OUT: &str = "battery_out";
const BATTERY_SWAP: &str = "battery_swap";
const EV_NEEDS: &str = "ev_charging_needs";

/// Labels of the sends whose answers [`response`] words.
const IN_LABEL: &str = "battery in";
const OUT_LABEL: &str = "battery out";
const SWAP_LABEL: &str = "battery swap";
const NEEDS_LABEL: &str = "EV charging needs";

/// Longest battery serial number (the schema limit).
const SERIAL_MAX: usize = 50;
/// Why battery in cannot run: no slot can take a battery.
pub(super) const NO_EMPTY_SLOT: &str = "no slot can take a battery (all full or busy)";

/// Characters of a serial number in a select or a notice.
const SERIAL_SHOWN: usize = 24;

/// The battery in slot `evse`.
fn battery(snap: &Snapshot2, evse: u32) -> Option<&BatteryView> {
    snap.battery_swap.batteries.iter().find(|b| b.evse == evse)
}

/// `EVSE 2` for an empty slot, `EVSE 1: BAT-0001 95%` for one with a battery.
fn slot_option(evse: u32, battery: Option<&BatteryView>) -> String {
    match battery {
        Some(b) => format!(
            "EVSE {evse}: {} {}%",
            truncate(&sanitize(&b.serial), SERIAL_SHOWN),
            b.soc
        ),
        None => format!("EVSE {evse}"),
    }
}

/// The slot an option of [`slot_option`] names.
fn slot_of(option: &str) -> Option<u32> {
    let rest = option.strip_prefix("EVSE ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The slots a battery can go into, like the station decides: no battery, no transaction and
/// connector 1 `Available` (not faulted, reserved or inoperative).
pub(super) fn empty_slots(snap: &Snapshot2) -> Vec<u32> {
    snap.evses
        .iter()
        .filter(|e| {
            battery(snap, e.id).is_none()
                && e.transaction.is_none()
                && e.connectors
                    .iter()
                    .any(|c| c.id == 1 && c.status == ConnectorStatus::Available)
        })
        .map(|e| e.id)
        .collect()
}

/// The first serial number `prefix` followed by four digits (from `first` up) that no slot
/// holds: the station refuses a serial that is already in a slot.
fn free_serial(snap: &Snapshot2, prefix: &str, first: u32) -> String {
    let held = |serial: &str| {
        snap.battery_swap
            .batteries
            .iter()
            .any(|b| b.serial == serial)
    };
    // One more candidate than there are batteries always holds a free one.
    let count = u32::try_from(snap.battery_swap.batteries.len()).unwrap_or(u32::MAX);
    (first..=first.saturating_add(count))
        .map(|n| format!("{prefix}{n:04}"))
        .find(|serial| !held(serial))
        .unwrap_or_default()
}

/// A select of the slots with a battery (`full`) or of those that can take one, on the
/// selected EVSE when it is one of them.
fn slot_field(snap: &Snapshot2, evse: u32, full: bool) -> Field {
    let slots: Vec<u32> = if full {
        snap.evses
            .iter()
            .map(|e| e.id)
            .filter(|id| battery(snap, *id).is_some())
            .collect()
    } else {
        empty_slots(snap)
    };
    let options = slots
        .iter()
        .map(|id| slot_option(*id, battery(snap, *id)))
        .collect();
    let mut field = Field::new("slot", FieldKind::Select, "").with_options(options);
    if let Some(i) = slots.iter().position(|id| *id == evse) {
        field.option = i;
    }
    field
}

/// The operator puts a battery into an empty slot; it opens on the selected EVSE (or the
/// first empty slot) with a serial number made from the slot and a charged battery.
pub(super) fn battery_in_form(snap: &Snapshot2, evse: u32) -> Form {
    let slot = slot_field(snap, evse, false);
    let serial = slot
        .options
        .get(slot.option)
        .and_then(|o| slot_of(o))
        .map_or_else(String::new, |id| free_serial(snap, "BAT-", id));
    Form::generic(
        BATTERY_IN,
        "Battery in",
        vec![
            slot,
            Field::new("serial number (1-50 characters)", FieldKind::Text, &serial)
                .with_max_chars(SERIAL_MAX),
            Field::new("SoC, % (0-100)", FieldKind::Text, "95"),
            Field::new(
                "SoH, % (optional, default 100)",
                FieldKind::OptionalText,
                "",
            ),
            // The default is `--ev-battery-wh`, else 2000 Wh.
            Field::new("capacity, Wh (optional)", FieldKind::OptionalText, ""),
        ],
        1,
    )
}

/// The operator takes a battery out; it opens on the selected EVSE (or the first full slot).
pub(super) fn battery_out_form(snap: &Snapshot2, evse: u32) -> Form {
    Form::generic(
        BATTERY_OUT,
        "Battery out",
        vec![slot_field(snap, evse, true)],
        1,
    )
}

/// A driver swaps batteries: an optional token (authorizes at the station), one returned
/// battery, and whether the offered batteries are taken. Without a swap in progress the
/// token opens on the one used last; once batteries are offered the form opens on taking
/// them.
pub(super) fn battery_swap_form(snap: &Snapshot2, last_token: &str) -> Form {
    let phase = snap.battery_swap.swap.as_ref().map(|s| s.phase.as_str());
    let token = if phase.is_none() { last_token } else { "" };
    let serial = if phase == Some("offered") {
        String::new()
    } else {
        free_serial(snap, "BAT-", 100)
    };
    Form::generic(
        BATTERY_SWAP,
        "Battery swap",
        vec![
            // Empty for a swap that `RequestBatterySwap` of the CSMS authorized.
            Field::new(
                "idToken (empty: swap of the CSMS)",
                FieldKind::OptionalText,
                token,
            )
            .with_max_chars(ID_TOKEN_MAX_V21),
            token_type_field(),
            Field::new(
                "returned battery serial (optional)",
                FieldKind::OptionalText,
                &serial,
            )
            .with_max_chars(SERIAL_MAX),
            Field::new("returned battery SoC, %", FieldKind::OptionalText, "12"),
            Field::new(
                "returned battery SoH, % (optional)",
                FieldKind::OptionalText,
                "",
            ),
            Field::new("take the offered batteries", FieldKind::Select, "").with_options(vec![
                "yes".to_owned(),
                "no, BatteryOutTimeout follows".to_owned(),
            ]),
        ],
        1,
    )
}

/// The ISO 15118 EV announces a new departure time and/or target SoC.
pub(super) fn ev_needs_form(evse: u32, max_evse: u32) -> Form {
    Form::generic(
        EV_NEEDS,
        "EV charging needs",
        vec![
            Field::new("EVSE", FieldKind::Evse, &evse.to_string()),
            Field::new("departure in, s (optional)", FieldKind::OptionalText, ""),
            Field::new(
                "target SoC, % (optional, 1-100)",
                FieldKind::OptionalText,
                "",
            ),
        ],
        max_evse,
    )
}

/// Opens the form of `id`; `false` for an action of another module.
pub(super) fn run(app: &mut App2, id: ActionId2) -> bool {
    let max_evse = app.snapshot.evses.last().map_or(1, |e| e.id);
    let form = match id {
        ActionId2::BatteryIn => battery_in_form(&app.snapshot, app.evse),
        ActionId2::BatteryOut => battery_out_form(&app.snapshot, app.evse),
        ActionId2::BatterySwap => battery_swap_form(&app.snapshot, &app.last_token),
        ActionId2::EvChargingNeeds => ev_needs_form(app.evse, max_evse),
        _ => return false,
    };
    app.mode = Mode2::Form(form);
    true
}

/// The CALL a command of this module waits for, for the pending list (so `x` can cancel it).
pub(super) fn pending_action(command: &Command2) -> Option<&'static str> {
    match command {
        // A swap waits for the CSMS only through the `Authorize` of its token: the `BatterySwap`
        // events go out after the answer, so a token-less swap waits for no CALL.
        Command2::BatterySwap {
            id_token: Some(_), ..
        } => Some("Authorize"),
        Command2::EvChargingNeeds { .. } => Some("NotifyEVChargingNeeds"),
        _ => None,
    }
}

/// A percentage 0 to 100 (`min` and up); `None` for an empty optional field.
fn percent(
    values: &[FieldValue],
    i: usize,
    what: &str,
    min: u8,
) -> Result<Option<u8>, FieldProblem> {
    let raw = text(values, i).trim();
    if raw.is_empty() {
        return Ok(None);
    }
    match raw.parse::<u8>() {
        Ok(n) if (min..=100).contains(&n) => Ok(Some(n)),
        _ => Err((i, format!("{what} must be a whole number, {min} to 100"))),
    }
}

/// The slot of the select at `i`.
fn picked_slot(values: &[FieldValue], i: usize, none: &str) -> Result<u32, FieldProblem> {
    slot_of(selected(values, i).1).ok_or_else(|| (i, none.to_owned()))
}

fn plan_battery_in(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let evse = picked_slot(values, 0, NO_EMPTY_SLOT)?;
    let serial = text(values, 1).trim().to_owned();
    if serial.is_empty() {
        return Err((1, "the serial number needs 1 to 50 characters".to_owned()));
    }
    let soc = percent(values, 2, "SoC", 0)?.ok_or_else(|| (2, "give the SoC".to_owned()))?;
    let capacity_wh = match text(values, 4).trim() {
        "" => None,
        raw => match raw.parse::<u32>() {
            Ok(n) if n > 0 => Some(n),
            _ => return Err((4, "capacity must be a whole number above 0".to_owned())),
        },
    };
    Ok(Planned::one(
        IN_LABEL,
        Command2::BatteryIn {
            evse,
            serial,
            soc,
            soh: percent(values, 3, "SoH", 0)?,
            capacity_wh,
        },
        false,
    ))
}

fn plan_battery_swap(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let id_token = optional(text(values, 0).trim());
    let token_type = match &id_token {
        Some(_) => Some(
            token_type(selected(values, 1).1)
                .ok_or_else(|| (1, "unknown token type".to_owned()))?,
        ),
        None => None,
    };
    let mut batteries = Vec::new();
    if let Some(serial) = optional(text(values, 2).trim()) {
        let soc = percent(values, 3, "SoC", 0)?
            .ok_or_else(|| (3, "give the SoC of the returned battery".to_owned()))?;
        batteries.push(BatteryInput {
            serial,
            soc,
            soh: percent(values, 4, "SoH", 0)?,
            capacity_wh: None,
        });
    }
    let take = selected(values, 5).0 == 0;
    if id_token.is_none() && batteries.is_empty() && !take {
        return Err((
            5,
            "nothing to do: give a token, a battery or take the offered ones".to_owned(),
        ));
    }
    Ok(Planned::one(
        SWAP_LABEL,
        Command2::BatterySwap {
            id_token,
            token_type,
            batteries,
            take,
        },
        false,
    ))
}

fn plan_ev_needs(values: &[FieldValue]) -> Result<Planned, FieldProblem> {
    let evse: u32 = number(values, 0, "EVSE")?;
    let departure_s = match text(values, 1).trim() {
        "" => None,
        raw => Some(
            raw.parse::<u32>()
                .map_err(|_| (1, "departure must be a whole number of seconds".to_owned()))?,
        ),
    };
    Ok(Planned::one(
        NEEDS_LABEL,
        Command2::EvChargingNeeds {
            evse,
            departure_s,
            target_soc: percent(values, 2, "target SoC", 1)?,
        },
        false,
    ))
}

/// Turns the values of a form of this module into the command to send; `None` for a form of
/// another module.
pub(super) fn plan(kind: &str, values: &[FieldValue]) -> Option<Result<Planned, FieldProblem>> {
    Some(match kind {
        BATTERY_IN => plan_battery_in(values),
        BATTERY_OUT => picked_slot(values, 0, "no slot has a battery")
            .map(|evse| Planned::one(OUT_LABEL, Command2::BatteryOut { evse }, false)),
        BATTERY_SWAP => plan_battery_swap(values),
        EV_NEEDS => plan_ev_needs(values),
        _ => return None,
    })
}

fn str_of(payload: &Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map_or_else(|| "?".to_owned(), |s| truncate(&sanitize(s), SERIAL_SHOWN))
}

fn u64_of(payload: &Value, key: &str) -> u64 {
    payload.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// `BAT-0001 (EVSE 1)` for each battery of `in` or `out` of a swap answer, at most four.
fn batteries_of(payload: &Value, key: &str) -> String {
    let list = payload.get(key).and_then(Value::as_array);
    let shown: Vec<String> = list
        .into_iter()
        .flatten()
        .take(4)
        .map(|b| format!("{} (EVSE {})", str_of(b, "serial"), u64_of(b, "evse")))
        .collect();
    if shown.is_empty() {
        "none".to_owned()
    } else {
        shown.join(", ")
    }
}

/// The notice of a `battery_swap` answer.
fn swap_text(payload: &Value) -> (NoticeLevel, String) {
    let status = str_of(payload, "status");
    if status != "Accepted" {
        let reason = str_of(payload, "reason");
        let info = payload
            .get("info")
            .and_then(Value::as_str)
            .map_or_else(String::new, |i| format!(": {}", truncate(&sanitize(i), 60)));
        return (
            NoticeLevel::Error,
            format!("battery swap {status}, {reason}{info}"),
        );
    }
    let id = payload
        .get("request_id")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let text = match payload.get("phase").and_then(Value::as_str) {
        Some("waiting_for_batteries") => {
            format!("battery swap #{id} authorized: return the batteries with s")
        }
        Some("offered") => format!(
            "battery swap #{id}: {} offered; s takes them",
            batteries_of(payload, "out")
        ),
        _ => format!(
            "battery swap #{id} done: in {}, out {}",
            batteries_of(payload, "in"),
            batteries_of(payload, "out")
        ),
    };
    (NoticeLevel::Success, text)
}

/// Words the answer of a send of this module; `false` leaves it to the general texts.
pub(super) fn response(app: &mut App2, label: &str, payload: &Value) -> bool {
    let (level, text) = match label {
        IN_LABEL => (
            NoticeLevel::Success,
            format!(
                "battery in EVSE {}: transaction {} charges it",
                u64_of(payload, "evse"),
                str_of(payload, "transaction_id")
            ),
        ),
        OUT_LABEL => (
            NoticeLevel::Success,
            format!(
                "battery {} ({}%) out of EVSE {}",
                str_of(payload, "serial"),
                u64_of(payload, "soc"),
                u64_of(payload, "evse")
            ),
        ),
        SWAP_LABEL => swap_text(payload),
        NEEDS_LABEL => {
            let status = str_of(payload, "status");
            let level = match status.as_str() {
                "Accepted" | "Processing" => NoticeLevel::Success,
                // The profiles in force stay.
                "NoChargingProfile" => NoticeLevel::Info,
                _ => NoticeLevel::Error,
            };
            (level, format!("EV charging needs: {status}"))
        }
        _ => return false,
    };
    app.notify(level, text);
    true
}
