//! The OCPP 2.1 table of the action registry: the 55 actions a central system sends and the
//! 36 actions a charge station sends as a CALL.
//!
//! OCPP 2.1 keeps every 2.0.1 action, so the table is the [2.0.1 one](super::ocpp201) with
//! the entries (and their forms) reused as they are, except `Reset`, `CertificateSigned`,
//! `InstallCertificate`, `SetNetworkProfile`, `RequestStartTransaction` and `ReserveNow`,
//! whose 2.1 requests take more values; plus 15 central-system actions that only 2.1 has. Of
//! those, `GetPeriodicEventStream` takes no input; the others have forms (`SetDERControl` with
//! one JSON field per control object, each applying only to its control types). The 12
//! station actions 2.1
//! added are 11 CALLs and the SEND message `NotifyPeriodicEventStream`, which is not a CALL
//! and so has no entry in the list of actions a station sends.
//! The names follow the payload layer (`kirby_ocpp_core::ocpp::v2::registry`).

use super::ocpp201::{
    self, action, choice, field, json, number, pem, text, with_default, with_hint,
};
use super::{ActionSpec, Condition, FieldSpec, FieldType, ProtocolActions};

/// The id token types of 2.1 (`IdTokenEnumStringType` of the appendix). The schema takes any
/// string of at most 20 characters; these are the values the specification defines.
const ID_TOKEN_TYPES_21: &[&str] = &[
    "Central",
    "DirectPayment",
    "eMAID",
    "EVCCID",
    "ISO14443",
    "ISO15693",
    "KeyCode",
    "Local",
    "MacAddress",
    "NEVI",
    "NoAuthorization",
    "VIN",
];
/// The id token of a 2.1 request: up to 255 characters, a 2.1 token type.
const ID_TOKEN_21: FieldSpec = with_hint(
    text("idToken.idToken", "idToken", true),
    "at most 255 characters",
);
const ID_TOKEN_TYPE_21: FieldSpec = with_default(
    choice("idToken.type", "idToken type", ID_TOKEN_TYPES_21, true),
    "ISO14443",
);

const fn boolean(name: &'static str, label: &'static str, required: bool) -> FieldSpec {
    field(name, label, FieldType::Boolean, required)
}

/// A transaction of the station, picked from the running ones.
const fn transaction(required: bool) -> FieldSpec {
    choice("transactionId", "transaction", &[], required)
}

const DER_CONTROL_TYPES: &[&str] = &[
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
const DER_CONTROL_ID: FieldSpec = with_hint(
    text("controlId", "controlId (optional)", false),
    "at most 36 characters",
);
const DER_CONTROL_TYPE: FieldSpec = choice(
    "controlType",
    "controlType (optional)",
    DER_CONTROL_TYPES,
    false,
);
/// The control types whose control object is `curve`: the curve and trip types.
const DER_CURVE_TYPES: &[&str] = &[
    "FreqWatt",
    "HFMustTrip",
    "HFMayTrip",
    "HVMustTrip",
    "HVMomCess",
    "HVMayTrip",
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
/// One control object of `SetDERControl`: shown (and required) only while `controlType` is
/// one of `types`, prefilled with a valid default control. The hint names the members.
const fn der_object(
    name: &'static str,
    types: &'static [&'static str],
    hint: &'static str,
    default: &'static str,
) -> FieldSpec {
    FieldSpec {
        when: Some(Condition {
            field: "controlType",
            values: types,
        }),
        ..with_default(with_hint(json(name, name, true), hint), default)
    }
}
/// `SetDERControl`: the control and the object of its `controlType` (R04.FR.16): `curve` for
/// the curve and trip types, else the object named after the type. The schema allows several
/// objects; a station refuses a request with more than one or with one of another type, so
/// the form shows only the one the chosen type needs.
const SET_DER_CONTROL: [FieldSpec; 11] = [
    with_default(
        choice("controlType", "controlType", DER_CONTROL_TYPES, true),
        "FreqDroop",
    ),
    with_default(
        with_hint(
            boolean("isDefault", "isDefault", true),
            "true: a default control; false: scheduled, with startTime and duration in the control object",
        ),
        "true",
    ),
    with_default(
        with_hint(
            text("controlId", "controlId", true),
            "at most 36 characters",
        ),
        "DER-1",
    ),
    der_object(
        "curve",
        DER_CURVE_TYPES,
        "JSON object: priority, yUnit, curveData (1 to 10 points {x, y})",
        r#"{"priority":1,"yUnit":"PctMaxW","curveData":[{"x":50.2,"y":100},{"x":51.5,"y":0}]}"#,
    ),
    der_object(
        "enterService",
        &["EnterService"],
        "JSON object: priority, highVoltage, lowVoltage, highFreq, lowFreq",
        r#"{"priority":1,"highVoltage":253,"lowVoltage":207,"highFreq":50.1,"lowFreq":49.9}"#,
    ),
    der_object(
        "fixedPFAbsorb",
        &["FixedPFAbsorb"],
        "JSON object: priority, displacement, excitation",
        r#"{"priority":1,"displacement":0.95,"excitation":false}"#,
    ),
    der_object(
        "fixedPFInject",
        &["FixedPFInject"],
        "JSON object: priority, displacement, excitation",
        r#"{"priority":1,"displacement":0.95,"excitation":true}"#,
    ),
    der_object(
        "fixedVar",
        &["FixedVar"],
        "JSON object: priority, setpoint, unit",
        r#"{"priority":1,"setpoint":10,"unit":"PctMaxVar"}"#,
    ),
    der_object(
        "freqDroop",
        &["FreqDroop"],
        "JSON object: priority, overFreq, underFreq, overDroop, underDroop, responseTime",
        r#"{"priority":1,"overFreq":50.2,"underFreq":49.8,"overDroop":5,"underDroop":5,"responseTime":1}"#,
    ),
    der_object(
        "gradient",
        &["Gradients"],
        "JSON object: priority, gradient, softGradient",
        r#"{"priority":1,"gradient":10,"softGradient":5}"#,
    ),
    der_object(
        "limitMaxDischarge",
        &["LimitMaxDischarge"],
        "JSON object: priority, optional pctMaxDischargePower",
        r#"{"priority":1,"pctMaxDischargePower":50}"#,
    ),
];
/// A small valid tariff to start from: a price per kWh.
const TARIFF_EXAMPLE: &str =
    r#"{"tariffId":"T1","currency":"EUR","energy":{"prices":[{"priceKwh":0.3}]}}"#;
const TARIFF: FieldSpec = with_default(
    with_hint(
        json("tariff", "tariff", true),
        "a TariffType: tariffId, currency, prices",
    ),
    TARIFF_EXAMPLE,
);
/// The EVSE of a tariff action, where 0 stands for every EVSE.
const TARIFF_EVSE: FieldSpec = with_default(
    with_hint(number("evseId", "EVSE (0 = all)", true), "0 for every EVSE"),
    "0",
);

/// The central-system actions OCPP 2.1 added, sorted by name.
const NEW_CSMS_ACTIONS: [ActionSpec; 15] = [
    action(
        "AFRRSignal",
        "aFRR signal",
        "AFRRSignal: send an aFRR balancing signal to the station",
        &[
            with_hint(
                field("timestamp", "timestamp", FieldType::Timestamp, true),
                "when the signal takes effect",
            ),
            FieldSpec {
                min: Some(i32::MIN),
                hint: "a whole number, may be negative",
                ..number("signal", "signal", true)
            },
        ],
    ),
    action(
        "AdjustPeriodicEventStream",
        "Adjust event stream",
        "AdjustPeriodicEventStream: change the interval or size of an open stream",
        &[
            with_hint(
                number("id", "stream id", true),
                "Get event streams lists the open ones",
            ),
            with_hint(
                number("params.interval", "interval (s, optional)", false),
                "set the interval, the values or both",
            ),
            with_hint(
                number("params.values", "values (optional)", false),
                "values per message",
            ),
        ],
    ),
    action(
        "ChangeTransactionTariff",
        "Change transaction tariff",
        "ChangeTransactionTariff: replace the tariff of a running transaction",
        &[transaction(true), TARIFF],
    ),
    action(
        "ClearDERControl",
        "Clear DER control",
        "ClearDERControl: remove default or scheduled DER controls",
        &[
            with_default(
                with_hint(
                    boolean("isDefault", "isDefault", true),
                    "true: default controls; false: scheduled ones",
                ),
                "false",
            ),
            DER_CONTROL_TYPE,
            DER_CONTROL_ID,
        ],
    ),
    action(
        "ClearTariffs",
        "Clear tariffs",
        "ClearTariffs: remove tariffs from the station (all of them without input)",
        &[
            with_hint(
                json("tariffIds", "tariffIds (optional)", false),
                r#"JSON array, e.g. ["T1"]; omit for all"#,
            ),
            with_hint(
                number("evseId", "EVSE (optional)", false),
                "0 for station-wide tariffs; omit for all",
            ),
        ],
    ),
    action(
        "GetDERControl",
        "Get DER control",
        "GetDERControl: the station reports the DER controls it holds",
        &[
            number("requestId", "requestId", true),
            with_hint(
                boolean("isDefault", "isDefault (optional)", false),
                "true: default controls; false: scheduled ones",
            ),
            DER_CONTROL_TYPE,
            DER_CONTROL_ID,
        ],
    ),
    action(
        "GetPeriodicEventStream",
        "Get event streams",
        "GetPeriodicEventStream: list the open periodic event streams (no input)",
        &[],
    ),
    action(
        "GetTariffs",
        "Get tariffs",
        "GetTariffs: the tariffs installed for an EVSE or for all of them",
        &[TARIFF_EVSE],
    ),
    action(
        "NotifyAllowedEnergyTransfer",
        "Allowed energy transfer",
        "NotifyAllowedEnergyTransfer: the energy transfer modes a transaction may use",
        &[
            transaction(true),
            with_default(
                with_hint(
                    json("allowedEnergyTransfer", "allowed modes", true),
                    r#"JSON array, e.g. ["AC_three_phase","DC"]"#,
                ),
                r#"["AC_three_phase"]"#,
            ),
        ],
    ),
    action(
        "NotifyWebPaymentStarted",
        "Web payment started",
        "NotifyWebPaymentStarted: tell the station a web payment began on an EVSE",
        &[
            with_default(number("evseId", "EVSE", true), "1"),
            with_default(
                with_hint(
                    number("timeout", "timeout (s)", true),
                    "how long the payment may take",
                ),
                "60",
            ),
        ],
    ),
    action(
        "RequestBatterySwap",
        "Request battery swap",
        "RequestBatterySwap: ask the station to start a battery swap for a token",
        &[
            ID_TOKEN_21,
            ID_TOKEN_TYPE_21,
            number("requestId", "requestId", true),
        ],
    ),
    action(
        "SetDERControl",
        "Set DER control",
        "SetDERControl: install a default or scheduled DER control",
        &SET_DER_CONTROL,
    ),
    action(
        "SetDefaultTariff",
        "Set default tariff",
        "SetDefaultTariff: the tariff of an EVSE, or of every EVSE",
        &[TARIFF_EVSE, TARIFF],
    ),
    action(
        "UpdateDynamicSchedule",
        "Update dynamic schedule",
        "UpdateDynamicSchedule: new values for a Dynamic charging profile",
        &[
            with_hint(
                number("chargingProfileId", "profile id", true),
                "a Dynamic profile installed on the station",
            ),
            with_hint(
                json("scheduleUpdate.limit", "limit (optional)", false),
                "a number in the profile's unit; set at least one",
            ),
            with_hint(
                json("scheduleUpdate.setpoint", "setpoint (optional)", false),
                "a number in the profile's unit",
            ),
            with_hint(
                json(
                    "scheduleUpdate.dischargeLimit",
                    "discharge limit (optional)",
                    false,
                ),
                "a number, 0 or below",
            ),
            with_hint(
                json(
                    "scheduleUpdate.setpointReactive",
                    "reactive setpoint (optional)",
                    false,
                ),
                "a number",
            ),
        ],
    ),
    action(
        "UsePriorityCharging",
        "Use priority charging",
        "UsePriorityCharging: turn priority charging of a transaction on or off",
        &[
            transaction(true),
            with_default(
                with_hint(
                    boolean("activate", "activate", true),
                    "false ends priority charging",
                ),
                "true",
            ),
        ],
    ),
];

/// `InstallCertificateUseEnumType` of 2.1 (adds the OEM root), in schema order.
const INSTALL_CERTIFICATE_TYPES_21: &[&str] = &[
    "V2GRootCertificate",
    "MORootCertificate",
    "ManufacturerRootCertificate",
    "CSMSRootCertificate",
    "OEMRootCertificate",
];
/// `CertificateSigningUseEnumType` of 2.1 (adds the ISO 15118-20 certificate).
const SIGNING_TYPES_21: &[&str] = &[
    "ChargingStationCertificate",
    "V2GCertificate",
    "V2G20Certificate",
];

/// `OCPPInterfaceEnumType` of 2.1 (adds `Any`).
const OCPP_INTERFACES_21: &[&str] = &[
    "Wired0",
    "Wired1",
    "Wired2",
    "Wired3",
    "Wireless0",
    "Wireless1",
    "Wireless2",
    "Wireless3",
    "Any",
];
/// `OCPPVersionEnumType` of 2.1; the field is optional and ignored by the station.
const OCPP_VERSIONS_21: &[&str] = &["OCPP12", "OCPP15", "OCPP16", "OCPP20", "OCPP201", "OCPP21"];

/// 2.0.1 actions whose 2.1 request changed: the 2.1 forms replace them in the merged table.
/// The id token of 2.1 is longer and its type an open list.
const REPLACED_21: [ActionSpec; 6] = [
    action(
        "RequestStartTransaction",
        "Request start transaction",
        "RequestStartTransaction with an id token, optionally on an EVSE",
        &[
            ID_TOKEN_21,
            ID_TOKEN_TYPE_21,
            with_default(number("remoteStartId", "remoteStartId", true), "1"),
            with_hint(number("evseId", "EVSE (optional)", false), "1 or higher"),
        ],
    ),
    action(
        "ReserveNow",
        "Reserve now",
        "ReserveNow: hold an EVSE, or any EVSE, for an id token until a time",
        &[
            with_default(number("id", "reservation id", true), "1"),
            with_hint(
                text("expiryDateTime", "expiryDateTime", true),
                "RFC 3339 UTC, e.g. 2030-01-01T00:00:00Z",
            ),
            ID_TOKEN_21,
            ID_TOKEN_TYPE_21,
            with_hint(number("evseId", "EVSE (optional)", false), "1 or higher"),
        ],
    ),
    action(
        "CertificateSigned",
        "Certificate signed",
        "CertificateSigned: hand the station its signed certificate chain (PEM)",
        &[
            pem("certificateChain", "certificateChain (PEM, paste)"),
            with_hint(
                choice(
                    "certificateType",
                    "certificateType (optional)",
                    SIGNING_TYPES_21,
                    false,
                ),
                "the type of its SignCertificate",
            ),
            with_hint(
                number("requestId", "requestId (optional)", false),
                "the requestId of its SignCertificate",
            ),
        ],
    ),
    action(
        "InstallCertificate",
        "Install certificate",
        "InstallCertificate: install a root certificate from pasted PEM",
        &[
            with_default(
                choice(
                    "certificateType",
                    "certificateType",
                    INSTALL_CERTIFICATE_TYPES_21,
                    true,
                ),
                "CSMSRootCertificate",
            ),
            with_hint(
                pem("certificate", "certificate (PEM, paste)"),
                "one certificate, at most 10000 characters",
            ),
        ],
    ),
    ocpp201::RESET_21,
    action(
        "SetNetworkProfile",
        "Set network profile",
        "SetNetworkProfile: store a CSMS URL, security profile and credentials in a configuration slot",
        &[
            ocpp201::NETWORK_SLOT,
            ocpp201::NETWORK_URL,
            ocpp201::NETWORK_SECURITY_PROFILE,
            with_default(
                choice(
                    "connectionData.ocppInterface",
                    "ocppInterface",
                    OCPP_INTERFACES_21,
                    true,
                ),
                "Any",
            ),
            ocpp201::NETWORK_TRANSPORT,
            ocpp201::NETWORK_TIMEOUT,
            with_hint(
                text("connectionData.identity", "identity (optional)", false),
                "Basic Auth user and station id on this profile",
            ),
            with_hint(
                text(
                    "connectionData.basicAuthPassword",
                    "basicAuthPassword (optional)",
                    false,
                ),
                "for security profiles 1 and 2",
            ),
            with_hint(
                choice(
                    "connectionData.ocppVersion",
                    "ocppVersion (optional)",
                    OCPP_VERSIONS_21,
                    false,
                ),
                "ignored by OCPP 2.1",
            ),
        ],
    ),
];

/// The station-to-CSMS CALLs OCPP 2.1 added, sorted by name.
const NEW_STATION_ACTIONS: [&str; 11] = [
    "BatterySwap",
    "ClosePeriodicEventStream",
    "GetCertificateChainStatus",
    "NotifyDERAlarm",
    "NotifyDERStartStop",
    "NotifyPriorityCharging",
    "NotifySettlement",
    "OpenPeriodicEventStream",
    "PullDynamicScheduleUpdate",
    "ReportDERControl",
    "VatNumberValidation",
];

const CSMS_COUNT: usize = ocpp201::CSMS_ACTIONS.len() + NEW_CSMS_ACTIONS.len();
const STATION_COUNT: usize = ocpp201::STATION_ACTIONS.len() + NEW_STATION_ACTIONS.len();

/// The 2.0.1 central-system actions and the new ones, merged by name.
const CSMS_ACTIONS: [ActionSpec; CSMS_COUNT] = merge_specs();
/// The 2.0.1 station actions and the new ones, merged by name.
const STATION_ACTIONS: [&str; STATION_COUNT] = merge_names();

/// The OCPP 2.1 table.
pub const ACTIONS: ProtocolActions = ProtocolActions {
    protocol: "ocpp2.1",
    csms_actions: &CSMS_ACTIONS,
    station_actions: &STATION_ACTIONS,
};

/// Whether `a` sorts before `b` byte by byte (`str` comparison is not `const`).
const fn name_before(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut index = 0;
    while index < a.len() && index < b.len() {
        if a[index] != b[index] {
            return a[index] < b[index];
        }
        index += 1;
    }
    a.len() < b.len()
}

/// The 2.1 form of a 2.0.1 action whose request changed, or the 2.0.1 entry as it is.
const fn replaced_in_21(spec: ActionSpec) -> ActionSpec {
    let mut index = 0;
    while index < REPLACED_21.len() {
        let candidate = REPLACED_21[index];
        if !name_before(spec.name, candidate.name) && !name_before(candidate.name, spec.name) {
            return candidate;
        }
        index += 1;
    }
    spec
}

const fn merge_specs() -> [ActionSpec; CSMS_COUNT] {
    let old = ocpp201::CSMS_ACTIONS;
    let mut merged = [NEW_CSMS_ACTIONS[0]; CSMS_COUNT];
    let (mut from_old, mut from_new, mut next) = (0, 0, 0);
    while next < CSMS_COUNT {
        let take_old = from_new == NEW_CSMS_ACTIONS.len()
            || (from_old < old.len()
                && name_before(old[from_old].name, NEW_CSMS_ACTIONS[from_new].name));
        if take_old {
            merged[next] = replaced_in_21(old[from_old]);
            from_old += 1;
        } else {
            merged[next] = NEW_CSMS_ACTIONS[from_new];
            from_new += 1;
        }
        next += 1;
    }
    merged
}

const fn merge_names() -> [&'static str; STATION_COUNT] {
    let old = ocpp201::STATION_ACTIONS;
    let mut merged = [NEW_STATION_ACTIONS[0]; STATION_COUNT];
    let (mut from_old, mut from_new, mut next) = (0, 0, 0);
    while next < STATION_COUNT {
        let take_old = from_new == NEW_STATION_ACTIONS.len()
            || (from_old < old.len() && name_before(old[from_old], NEW_STATION_ACTIONS[from_new]));
        if take_old {
            merged[next] = old[from_old];
            from_old += 1;
        } else {
            merged[next] = NEW_STATION_ACTIONS[from_new];
            from_new += 1;
        }
        next += 1;
    }
    merged
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kirby_ocpp_core::ocpp::v2::registry as core;
    use kirby_ocpp_core::ocpp::{Protocol, SchemaRegistry};

    use super::super::ocpp201::tests::assert_forms_match_schemas;
    use super::*;
    use crate::registry;

    fn is_sorted_and_unique(names: &[&str]) -> bool {
        names.windows(2).all(|pair| pair[0] < pair[1])
    }

    #[test]
    fn csms_actions_are_the_ones_a_csms_may_send() {
        let expected: BTreeSet<&str> = core::actions_for(Protocol::V21)
            .iter()
            .filter(|entry| entry.direction.csms_may_send())
            .map(|entry| entry.name)
            .collect();
        let names: Vec<&str> = CSMS_ACTIONS.iter().map(|spec| spec.name).collect();
        assert_eq!(names.len(), 55);
        assert_eq!(names.iter().copied().collect::<BTreeSet<_>>(), expected);
        assert!(is_sorted_and_unique(&names));
    }

    #[test]
    fn station_actions_are_the_calls_a_station_may_send() {
        let expected: BTreeSet<&str> = core::actions_for(Protocol::V21)
            .iter()
            .filter(|entry| entry.direction.station_may_send() && !entry.send_only)
            .map(|entry| entry.name)
            .collect();
        assert_eq!(STATION_ACTIONS.len(), 36);
        assert_eq!(
            STATION_ACTIONS.iter().copied().collect::<BTreeSet<_>>(),
            expected
        );
        assert!(is_sorted_and_unique(&STATION_ACTIONS));
        assert!(!STATION_ACTIONS.contains(&"NotifyPeriodicEventStream"));
        assert!(
            ocpp201::STATION_ACTIONS
                .iter()
                .all(|name| STATION_ACTIONS.contains(name))
        );
    }

    #[test]
    fn the_2_0_1_entries_are_reused_unchanged() {
        let replaced: Vec<&str> = REPLACED_21.iter().map(|spec| spec.name).collect();
        for spec in ocpp201::CSMS_ACTIONS
            .iter()
            .filter(|s| !replaced.contains(&s.name))
        {
            assert_eq!(registry::csms_action("ocpp2.1", spec.name), Some(spec));
        }
        for spec in &REPLACED_21 {
            assert_eq!(registry::csms_action("ocpp2.1", spec.name), Some(spec));
        }
        let signed = registry::csms_action("ocpp2.1", "CertificateSigned").expect("registered");
        assert!(signed.field("requestId").is_some());
        let old = registry::csms_action("ocpp2.0.1", "CertificateSigned").expect("registered");
        assert!(old.field("requestId").is_none());
        let install = registry::csms_action("ocpp2.1", "InstallCertificate").expect("registered");
        assert!(
            install
                .field("certificateType")
                .is_some_and(|f| f.choices.contains(&"OEMRootCertificate"))
        );
        let reset = registry::csms_action("ocpp2.1", "Reset").expect("Reset");
        assert_eq!(
            reset.field("type").map(|f| f.choices),
            Some(&["Immediate", "OnIdle", "ImmediateAndResume"][..])
        );
        let old = registry::csms_action("ocpp2.0.1", "Reset").expect("Reset");
        assert_eq!(
            old.field("type").map(|f| f.choices),
            Some(&["Immediate", "OnIdle"][..])
        );
        for spec in &NEW_CSMS_ACTIONS {
            // None is raw; only GetPeriodicEventStream takes no input.
            assert!(!spec.summary.contains("raw payload"), "{}", spec.name);
            let no_input = spec.name == "GetPeriodicEventStream";
            assert_eq!(spec.fields.is_empty(), no_input, "{}", spec.name);
            assert!(
                ocpp201::CSMS_ACTIONS
                    .iter()
                    .all(|old| old.name != spec.name),
                "{}",
                spec.name
            );
        }
    }

    #[test]
    fn forms_match_the_2_1_request_schemas() {
        let forms: Vec<ActionSpec> = CSMS_ACTIONS
            .iter()
            .copied()
            .filter(|spec| !spec.fields.is_empty())
            .collect();
        // The 25 forms of 2.0.1 and 14 of the actions new in 2.1.
        assert_eq!(forms.len(), 39);
        assert_forms_match_schemas(Protocol::V21, &forms);
    }

    #[test]
    fn set_der_control_has_one_field_per_control_object() {
        let spec = registry::csms_action("ocpp2.1", "SetDERControl").expect("registered");
        let schemas = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        let source = schemas
            .schema_source("SetDERControl", kirby_ocpp_core::ocpp::PayloadKind::Request)
            .expect("schema");
        let schema: serde_json::Value = serde_json::from_str(source).unwrap();
        let objects: BTreeSet<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| {
                v.get("$ref")
                    .is_some_and(|r| r != "#/definitions/DERControlEnumType")
            })
            .map(|(k, _)| k.as_str())
            .filter(|k| *k != "customData")
            .collect();
        let json_fields: BTreeSet<&str> = spec
            .fields
            .iter()
            .filter(|f| f.ty == FieldType::Json)
            .map(|f| f.name)
            .collect();
        assert_eq!(json_fields, objects);
    }

    /// For every control type exactly one control object applies (the one R04.FR.16 names),
    /// and the defaults with that object make a schema-valid default control.
    #[test]
    fn each_der_control_type_gets_one_prefilled_object() {
        let spec = registry::csms_action("ocpp2.1", "SetDERControl").expect("registered");
        let schemas = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        let control_type = spec.field("controlType").expect("controlType");
        assert_eq!(control_type.default, Some("FreqDroop"));
        for kind in control_type.choices {
            let value_of = |name: &str| (name == "controlType").then_some(*kind);
            let applying: Vec<&FieldSpec> = spec
                .fields
                .iter()
                .filter(|f| f.when.is_some() && f.applies_with(value_of))
                .collect();
            assert_eq!(applying.len(), 1, "{kind}: {applying:?}");
            let object = applying[0];
            assert!(object.required_with(value_of), "{kind}: required");
            let expected = match *kind {
                "Gradients" => "gradient".to_owned(),
                kind if DER_CURVE_TYPES.contains(&kind) => "curve".to_owned(),
                kind => {
                    let mut name = kind.to_owned();
                    name[..1].make_ascii_lowercase();
                    name
                }
            };
            assert_eq!(object.name, expected, "{kind}");
            let mut payload = serde_json::json!({
                "controlType": kind,
                "isDefault": spec.field("isDefault").and_then(FieldSpec::default_value),
                "controlId": spec.field("controlId").and_then(|f| f.default),
            });
            payload[object.name] = object.default_value().expect("prefilled");
            schemas
                .validate_request("SetDERControl", &payload)
                .unwrap_or_else(|e| panic!("{kind}: {e}"));
        }
    }

    #[test]
    fn id_tokens_take_the_2_1_types_and_length() {
        for name in [
            "RequestStartTransaction",
            "ReserveNow",
            "RequestBatterySwap",
        ] {
            let spec = registry::csms_action("ocpp2.1", name).expect("registered");
            let kind = spec.field("idToken.type").expect("type");
            assert_eq!(kind.choices, ID_TOKEN_TYPES_21, "{name}");
            assert!(kind.choices.contains(&"DirectPayment"));
            assert_eq!(
                spec.field("idToken.idToken").map(|f| f.hint),
                Some("at most 255 characters"),
                "{name}"
            );
            let old = registry::csms_action("ocpp2.0.1", name);
            if let Some(old) = old {
                assert_eq!(
                    old.field("idToken.idToken").map(|f| f.hint),
                    Some("at most 36 characters")
                );
            }
        }
    }

    #[test]
    fn every_2_1_action_has_a_functional_group() {
        for spec in &CSMS_ACTIONS {
            assert_ne!(spec.group, super::super::ActionGroup::Core, "{}", spec.name);
        }
        let group = |name| registry::csms_action("ocpp2.1", name).map(|spec| spec.group);
        assert_eq!(
            group("SetDERControl"),
            Some(super::super::ActionGroup::DerControl)
        );
        assert_eq!(
            group("RequestBatterySwap"),
            Some(super::super::ActionGroup::BatterySwap)
        );
    }

    #[test]
    fn every_action_has_a_request_schema() {
        let schemas = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        for spec in &CSMS_ACTIONS {
            assert!(schemas.knows_action(spec.name), "{}", spec.name);
        }
        for name in &STATION_ACTIONS {
            assert!(schemas.knows_action(name), "{name}");
        }
    }

    #[test]
    fn protocols_list_the_three_tables_in_order() {
        assert_eq!(
            registry::protocols().collect::<Vec<_>>(),
            ["ocpp1.6", "ocpp2.0.1", "ocpp2.1"]
        );
        assert_eq!(
            registry::protocol_actions("ocpp2.1").map(|table| table.csms_actions.len()),
            Some(55)
        );
        assert!(registry::csms_action("ocpp2.1", "RequestStartTransaction").is_some());
        assert!(registry::csms_action("ocpp2.1", "RequestBatterySwap").is_some());
        assert!(registry::csms_action("ocpp2.0.1", "RequestBatterySwap").is_none());
        assert!(registry::csms_action("ocpp2.1", "RemoteStartTransaction").is_none());
    }

    #[test]
    fn station_action_lookup_is_per_protocol() {
        assert!(registry::is_station_action("ocpp2.1", "TransactionEvent"));
        assert!(registry::is_station_action("ocpp2.1", "NotifySettlement"));
        assert!(!registry::is_station_action(
            "ocpp2.0.1",
            "NotifySettlement"
        ));
        assert!(!registry::is_station_action("ocpp2.1", "StartTransaction"));
        assert!(!registry::is_station_action(
            "ocpp2.1",
            "RequestBatterySwap"
        ));
    }
}
