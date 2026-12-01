//! The charging needs an ISO 15118 EV reported with `NotifyEVChargingNeeds` (OCPP 2.0.1 and
//! 2.1), folded per EVSE into [`crate::StationState2::ev_charging_needs`]
//! (`state.v2.ev_charging_needs` in the API).
//!
//! Like the rest of the fold it never trusts the station: a request without `evseId` (1 and
//! up) or a known `requestedEnergyTransfer` folds nothing, enumerations that are not known
//! are not stored, the parameters become one short text of bounded length, and at most
//! [`MAX_NEEDS_EVSES`] EVSEs are kept (one entry each, the last needs).

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use serde::Serialize;
use serde_json::Value;

/// Most EVSEs with charging needs kept (the bound of the meter readings per EVSE).
pub const MAX_NEEDS_EVSES: usize = crate::state201::MAX_METER_EVSES;
/// Most characters of the parameter summary.
pub const MAX_NEEDS_SUMMARY_LEN: usize = 160;
/// Most characters of a `departureTime` the fold reads.
const MAX_TIME_LEN: usize = 64;

const TRANSFER_MODES_201: [&str; 4] = ["DC", "AC_single_phase", "AC_two_phase", "AC_three_phase"];
const TRANSFER_MODES_21: [&str; 11] = [
    "AC_single_phase",
    "AC_two_phase",
    "AC_three_phase",
    "DC",
    "AC_BPT",
    "AC_BPT_DER",
    "AC_DER",
    "DC_BPT",
    "DC_ACDP",
    "DC_ACDP_BPT",
    "WPT",
];
const CONTROL_MODES: [&str; 2] = ["ScheduledControl", "DynamicControl"];
const NEEDS_STATUSES: [&str; 4] = ["Accepted", "Rejected", "Processing", "NoChargingProfile"];

/// The last charging needs of one EVSE.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvChargingNeeds2 {
    /// `requestedEnergyTransfer`: `AC_three_phase`, `DC`, `AC_BPT`, ...
    pub requested_energy_transfer: String,
    /// `controlMode` (OCPP 2.1): `ScheduledControl` or `DynamicControl`.
    pub control_mode: Option<String>,
    pub departure_time: Option<DateTime<Utc>>,
    /// The AC, DC and V2X parameters in one line, such as
    /// `AC 30000 Wh, 6-32 A, 230 V`; `null` when the needs carry none.
    pub parameters: Option<String>,
    /// The answer of the CSMS: `Accepted`, `Rejected`, `Processing` or `NoChargingProfile`.
    pub status: Option<String>,
    /// When the CSMS received the needs.
    pub at: DateTime<Utc>,
}

/// A decoded `NotifyEVChargingNeeds` with its answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NeedsCall {
    evse: u32,
    requested_energy_transfer: String,
    control_mode: Option<String>,
    departure_time: Option<DateTime<Utc>>,
    parameters: Option<String>,
    status: Option<String>,
}

/// A string member that must be one of `known`.
fn known(value: Option<&Value>, known: &[&'static str]) -> Option<String> {
    let text = value?.as_str()?;
    known.iter().find(|k| **k == text).map(|k| (*k).to_owned())
}

/// A number for the summary: whole numbers as they are, others with one decimal, and huge
/// ones in exponent form, so a hostile value cannot grow the text.
fn num(value: f64) -> String {
    if value.abs() >= 1e9 {
        format!("{value:.2e}")
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// The finite number `key` of `object`.
fn number(object: &Value, key: &str) -> Option<f64> {
    object.get(key)?.as_f64().filter(|n| n.is_finite())
}

/// `low-high unit`, `high unit` or nothing, after `prefix`.
fn range(out: &mut Vec<String>, prefix: &str, low: Option<f64>, high: Option<f64>, unit: &str) {
    match (low, high) {
        (Some(low), Some(high)) => out.push(format!("{prefix}{}-{} {unit}", num(low), num(high))),
        (None, Some(value)) | (Some(value), None) => {
            out.push(format!("{prefix}{} {unit}", num(value)));
        }
        (None, None) => {}
    }
}

fn single(out: &mut Vec<String>, prefix: &str, value: Option<f64>, unit: &str) {
    if let Some(value) = value {
        out.push(format!("{prefix}{}{unit}", num(value)));
    }
}

fn ac_summary(ac: &Value) -> String {
    let mut parts = Vec::new();
    single(&mut parts, "", number(ac, "energyAmount"), " Wh");
    range(
        &mut parts,
        "",
        number(ac, "evMinCurrent"),
        number(ac, "evMaxCurrent"),
        "A",
    );
    single(&mut parts, "", number(ac, "evMaxVoltage"), " V");
    format!("AC {}", parts.join(", "))
}

fn dc_summary(dc: &Value) -> String {
    let mut parts = Vec::new();
    single(&mut parts, "", number(dc, "energyAmount"), " Wh");
    single(&mut parts, "", number(dc, "evMaxCurrent"), " A");
    single(&mut parts, "", number(dc, "evMaxVoltage"), " V");
    single(&mut parts, "", number(dc, "evMaxPower"), " W");
    single(&mut parts, "SoC ", number(dc, "stateOfCharge"), "%");
    format!("DC {}", parts.join(", "))
}

fn v2x_summary(v2x: &Value) -> String {
    let mut parts = Vec::new();
    single(
        &mut parts,
        "target ",
        number(v2x, "evTargetEnergyRequest"),
        " Wh",
    );
    range(
        &mut parts,
        "charge ",
        number(v2x, "minChargePower"),
        number(v2x, "maxChargePower"),
        "W",
    );
    range(
        &mut parts,
        "discharge ",
        number(v2x, "minDischargePower"),
        number(v2x, "maxDischargePower"),
        "W",
    );
    single(&mut parts, "target SoC ", number(v2x, "targetSoC"), "%");
    format!("V2X {}", parts.join(", "))
}

/// The AC, DC and V2X parameters of `needs` in one line of at most
/// [`MAX_NEEDS_SUMMARY_LEN`] characters.
fn summary(needs: &Value) -> Option<String> {
    let section = |key: &str| needs.get(key).filter(|v| v.is_object());
    let parts: Vec<String> = [
        section("acChargingParameters").map(ac_summary),
        section("dcChargingParameters").map(dc_summary),
        section("v2xChargingParameters").map(v2x_summary),
    ]
    .into_iter()
    .flatten()
    .map(|part| part.trim_end().to_owned())
    .collect();
    if parts.is_empty() {
        return None;
    }
    Some(
        parts
            .join("; ")
            .chars()
            .take(MAX_NEEDS_SUMMARY_LEN)
            .collect(),
    )
}

fn departure(needs: &Value) -> Option<DateTime<Utc>> {
    let text = needs.get("departureTime")?.as_str()?;
    if text.len() > MAX_TIME_LEN {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

impl NeedsCall {
    /// Decodes a `NotifyEVChargingNeeds` request and its answer; `None` without what the
    /// fold needs.
    pub(crate) fn decode(protocol: Protocol, request: &Value, response: &Value) -> Option<Self> {
        let evse = u32::try_from(request.get("evseId")?.as_u64()?).ok()?;
        if evse == 0 {
            return None;
        }
        let needs = request.get("chargingNeeds")?;
        let modes: &[&'static str] = if protocol == Protocol::V21 {
            &TRANSFER_MODES_21
        } else {
            &TRANSFER_MODES_201
        };
        Some(Self {
            evse,
            requested_energy_transfer: known(needs.get("requestedEnergyTransfer"), modes)?,
            control_mode: (protocol == Protocol::V21)
                .then(|| known(needs.get("controlMode"), &CONTROL_MODES))
                .flatten(),
            departure_time: departure(needs),
            parameters: summary(needs),
            status: known(response.get("status"), &NEEDS_STATUSES),
        })
    }
}

impl crate::StationState2 {
    /// Keeps `call` as the last needs of its EVSE; a new EVSE past [`MAX_NEEDS_EVSES`] is
    /// dropped. Whether the state changed.
    pub(crate) fn fold_needs(&mut self, call: NeedsCall, now: DateTime<Utc>) -> bool {
        if !self.ev_charging_needs.contains_key(&call.evse)
            && self.ev_charging_needs.len() >= MAX_NEEDS_EVSES
        {
            return false;
        }
        self.ev_charging_needs.insert(
            call.evse,
            EvChargingNeeds2 {
                requested_energy_transfer: call.requested_energy_transfer,
                control_mode: call.control_mode,
                departure_time: call.departure_time,
                parameters: call.parameters,
                status: call.status,
                at: now,
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::state::StationState;

    fn apply(state: &mut StationState, protocol: Protocol, request: &Value, status: &str) -> bool {
        state.apply_v2(
            protocol,
            "NotifyEVChargingNeeds",
            request,
            &json!({"status": status}),
            Utc::now(),
            10,
        )
    }

    fn needs(state: &StationState, evse: u32) -> Option<&EvChargingNeeds2> {
        state.v2.as_deref()?.ev_charging_needs.get(&evse)
    }

    #[test]
    fn the_last_needs_of_each_evse_are_kept_on_2_0_1() {
        let mut state = StationState::default();
        let request = json!({"evseId": 1, "maxScheduleTuples": 24, "chargingNeeds": {
            "requestedEnergyTransfer": "AC_three_phase",
            "departureTime": "2026-01-01T12:00:00Z",
            "acChargingParameters": {"energyAmount": 30000, "evMinCurrent": 6,
                "evMaxCurrent": 32, "evMaxVoltage": 230}}});
        assert!(apply(&mut state, Protocol::V201, &request, "Accepted"));
        let first = needs(&state, 1).expect("needs of EVSE 1");
        assert_eq!(first.requested_energy_transfer, "AC_three_phase");
        assert_eq!(first.control_mode, None);
        assert_eq!(
            first.departure_time.map(|t| t.to_rfc3339()),
            Some("2026-01-01T12:00:00+00:00".to_owned())
        );
        assert_eq!(
            first.parameters.as_deref(),
            Some("AC 30000 Wh, 6-32 A, 230 V")
        );
        assert_eq!(first.status.as_deref(), Some("Accepted"));
        // The next needs replace them; a 2.1-only mode is unknown on 2.0.1.
        let dc = json!({"evseId": 1, "chargingNeeds": {"requestedEnergyTransfer": "DC",
            "dcChargingParameters": {"evMaxCurrent": 125, "evMaxVoltage": 400.5,
                "evMaxPower": 50000, "stateOfCharge": 40}}});
        assert!(apply(&mut state, Protocol::V201, &dc, "Processing"));
        let second = needs(&state, 1).expect("needs");
        assert_eq!(
            second.parameters.as_deref(),
            Some("DC 125 A, 400.5 V, 50000 W, SoC 40%")
        );
        assert_eq!(state.v2.as_deref().unwrap().ev_charging_needs.len(), 1);
        let bpt = json!({"evseId": 2, "chargingNeeds": {"requestedEnergyTransfer": "AC_BPT"}});
        assert!(!apply(&mut state, Protocol::V201, &bpt, "Accepted"));
        // EVSE 0, a missing mode or an unknown answer.
        let zero = json!({"evseId": 0, "chargingNeeds": {"requestedEnergyTransfer": "DC"}});
        assert!(!apply(&mut state, Protocol::V201, &zero, "Accepted"));
        let none = json!({"evseId": 3, "chargingNeeds": {}});
        assert!(!apply(&mut state, Protocol::V201, &none, "Accepted"));
        let odd = json!({"evseId": 3, "chargingNeeds": {"requestedEnergyTransfer": "DC",
            "departureTime": "soon"}});
        assert!(apply(&mut state, Protocol::V201, &odd, "Maybe"));
        let third = needs(&state, 3).expect("needs of EVSE 3");
        assert_eq!(
            (third.status.as_deref(), third.departure_time),
            (None, None)
        );
        assert_eq!(third.parameters, None);
    }

    #[test]
    fn v2x_needs_carry_the_control_mode_on_2_1() {
        let mut state = StationState::default();
        let request = json!({"evseId": 2, "chargingNeeds": {
            "requestedEnergyTransfer": "AC_BPT", "controlMode": "DynamicControl",
            "availableEnergyTransfer": ["AC_three_phase", "AC_BPT"],
            "v2xChargingParameters": {"evTargetEnergyRequest": 18000, "minChargePower": 1380,
                "maxChargePower": 11000, "maxDischargePower": 7000, "targetSoC": 80}}});
        assert!(apply(
            &mut state,
            Protocol::V21,
            &request,
            "NoChargingProfile"
        ));
        let got = needs(&state, 2).expect("needs");
        assert_eq!(got.control_mode.as_deref(), Some("DynamicControl"));
        assert_eq!(
            got.parameters.as_deref(),
            Some("V2X target 18000 Wh, charge 1380-11000 W, discharge 7000 W, target SoC 80%")
        );
        assert_eq!(got.status.as_deref(), Some("NoChargingProfile"));
        assert_eq!(state.v2.as_deref().unwrap().protocol, "ocpp2.1");
    }

    #[test]
    fn the_v2_section_always_has_the_needs_and_each_field() {
        let mut state = StationState::default();
        let request = json!({"evseId": 1, "chargingNeeds": {"requestedEnergyTransfer": "DC"}});
        assert!(apply(&mut state, Protocol::V201, &request, "Accepted"));
        let v2 = serde_json::to_value(state.v2.as_deref().unwrap()).unwrap();
        let needs = &v2["ev_charging_needs"]["1"];
        let mut keys: Vec<&str> = needs
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "at",
                "control_mode",
                "departure_time",
                "parameters",
                "requested_energy_transfer",
                "status"
            ]
        );
        assert!(needs["control_mode"].is_null() && needs["parameters"].is_null());
        let empty = serde_json::to_value(crate::StationState2::new(Protocol::V21)).unwrap();
        assert_eq!(empty["ev_charging_needs"], json!({}));
        assert_eq!(empty["v21"]["battery_swaps"], json!([]));
    }

    #[test]
    fn hostile_needs_stay_bounded() {
        let mut state = StationState::default();
        let huge = json!({"evseId": 1, "chargingNeeds": {"requestedEnergyTransfer": "DC",
            "departureTime": "9".repeat(10_000),
            "acChargingParameters": {"energyAmount": 1e300, "evMinCurrent": -1e300,
                "evMaxCurrent": 1.5e299, "evMaxVoltage": 1e308},
            "dcChargingParameters": {"evMaxCurrent": 1e300, "evMaxVoltage": 1e300,
                "evMaxPower": 1e300, "energyAmount": 1e300},
            "v2xChargingParameters": {"evTargetEnergyRequest": 1e300, "minChargePower": 1e300,
                "maxChargePower": 1e300, "minDischargePower": 1e300,
                "maxDischargePower": 1e300}}});
        assert!(apply(&mut state, Protocol::V21, &huge, "Accepted"));
        let got = needs(&state, 1).expect("needs");
        assert!(
            got.parameters
                .as_deref()
                .is_some_and(|p| p.chars().count() <= MAX_NEEDS_SUMMARY_LEN),
            "{got:?}"
        );
        assert_eq!(got.departure_time, None);
        // One entry per EVSE, and no more EVSEs than the bound.
        for evse in 1..=(MAX_NEEDS_EVSES + 10) {
            let request = json!({"evseId": evse, "chargingNeeds": {
                "requestedEnergyTransfer": "DC"}});
            apply(&mut state, Protocol::V21, &request, "Accepted");
        }
        let kept = &state.v2.as_deref().unwrap().ev_charging_needs;
        assert_eq!(kept.len(), MAX_NEEDS_EVSES);
        // An EVSE already kept is still updated at the bound.
        let request = json!({"evseId": 1, "chargingNeeds": {
            "requestedEnergyTransfer": "AC_BPT"}});
        assert!(apply(&mut state, Protocol::V21, &request, "Accepted"));
        assert_eq!(
            needs(&state, 1).map(|n| n.requested_energy_transfer.as_str()),
            Some("AC_BPT")
        );
    }
}
