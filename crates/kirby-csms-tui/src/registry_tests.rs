//! The action registry against the palette and the forms: nothing is listed in one place
//! only, and every form agrees with the spec it belongs to.

#![allow(
    clippy::assert_is_empty,
    reason = "test fixtures read better field by field"
)]

use std::collections::BTreeSet;

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use kirby_csms_core::registry::{self, ActionSpec, FieldType};
use kirby_csms_core::{
    ACTIONS_PROTOCOL, Counters2, SeqTracker, StationInfo, StationState, StationState2,
    TransactionStatus, Tx2Record,
};
use kirby_ocpp_core::ocpp::v2::messages::TriggerReason;
use kirby_ocpp_core::ocpp::{PayloadKind, Protocol, SchemaRegistry};
use kirby_ocpp_tui::text::TextInput;
use serde_json::{Value, json};

use crate::actions::{ActionId, CATALOG, ScopedRule};
use crate::app::{App, Effect, Mode, Msg, update};
use crate::command::{CmdOutcome, Command};
use crate::form::{FaultKind, Form, StopChoice, Submitted};
use crate::tests::{app_with, info, press};

/// Registered actions that have no palette entry (the raw call reaches them).
const NO_PALETTE: &[&str] = &["CancelReservation", "GetLocalListVersion"];
/// Palette entries whose action takes no input and is sent without a form.
const NO_FORM: &[&str] = &["ClearCache"];

const PEM: &str = "-----BEGIN CERTIFICATE-----\n\
    MIIBszCCAVmgAwIBAgIUQ0ZWm3QmH4lQ0b1b5mCw3m0o1rYwCgYIKoZIzj0EAwIw\n\
    FjEUMBIGA1UEAwwLdGVzdCByb290IDEwHhcNMjYwMTAxMDAwMDAwWhcNMzYwMTAx\n\
    -----END CERTIFICATE-----\n";

fn specs() -> &'static [ActionSpec] {
    registry::protocol_actions(ACTIONS_PROTOCOL)
        .expect("the palette protocol has a table")
        .csms_actions
}

/// The form that the palette opens for `id`.
fn form_of(id: ActionId) -> Option<Form> {
    let now = Utc::now();
    let choice = StopChoice {
        id: 7,
        connector: 1,
        id_tag: "TAG1".to_owned(),
    };
    Some(match id {
        ActionId::RemoteStart => Form::remote_start("CP-1"),
        ActionId::RemoteStop => Form::remote_stop("CP-1", &[choice]),
        ActionId::Reset => Form::reset("CP-1"),
        ActionId::ChangeConfiguration => Form::change_configuration("CP-1"),
        ActionId::GetConfiguration => Form::get_configuration("CP-1"),
        ActionId::Trigger => Form::trigger("CP-1"),
        ActionId::Unlock => Form::unlock("CP-1", None),
        ActionId::Availability => Form::availability("CP-1"),
        ActionId::SetProfile => Form::set_profile("CP-1"),
        ActionId::DataTransfer => Form::data_transfer("CP-1"),
        ActionId::GetLog => Form::get_log("CP-1", 1),
        ActionId::InstallCertificate => Form::install_certificate("CP-1"),
        ActionId::DeleteCertificate => Form::delete_certificate("CP-1"),
        ActionId::CertificateIds => Form::get_installed_certificate_ids("CP-1"),
        ActionId::ExtendedTrigger => Form::extended_trigger("CP-1"),
        ActionId::SignedFirmware => Form::signed_update_firmware("CP-1", 1, now),
        ActionId::CertificateSigned => Form::certificate_signed("CP-1"),
        ActionId::ClearChargingProfile => Form::clear_charging_profile("CP-1"),
        ActionId::GetCompositeSchedule => Form::get_composite_schedule("CP-1"),
        ActionId::ReserveNow => Form::reserve_now("CP-1", 1, now),
        ActionId::UpdateFirmware => Form::update_firmware("CP-1", now),
        ActionId::GetDiagnostics => Form::get_diagnostics("CP-1"),
        ActionId::SendLocalList => Form::send_local_list("CP-1"),
        _ => return None,
    })
}

/// Entries that fill the required fields that have no default, by field index.
fn sample(action: &str) -> Vec<(usize, &'static str)> {
    match action {
        "RemoteStartTransaction" => vec![(0, "TAG1")],
        "ChangeConfiguration" => vec![(0, "HeartbeatInterval"), (1, "60")],
        "DataTransfer" => vec![(0, "vendor")],
        "GetLog" => vec![(2, "https://example.com/log")],
        "InstallCertificate" => vec![(1, PEM)],
        "DeleteCertificate" => vec![(1, "aa"), (2, "bb"), (3, "01")],
        "SignedUpdateFirmware" => {
            vec![(0, "https://example.com/fw"), (5, PEM), (6, "c2lnbmF0dXJl")]
        }
        "CertificateSigned" => vec![(0, PEM)],
        "ReserveNow" => vec![(2, "TAG1")],
        "UpdateFirmware" => vec![(0, "https://example.com/fw")],
        "GetDiagnostics" => vec![(0, "https://example.com/diag")],
        _ => Vec::new(),
    }
}

#[test]
fn the_palette_and_the_registry_cover_each_other() {
    let registered: BTreeSet<&str> = specs().iter().map(|spec| spec.name).collect();
    let mut shown: BTreeSet<&str> = NO_PALETTE.iter().copied().collect();
    for def in CATALOG {
        let Some(name) = def.ocpp else { continue };
        let spec = def
            .spec()
            .unwrap_or_else(|| panic!("{name} is not in the registry"));
        assert_eq!((def.label(), def.desc()), (spec.title, spec.summary));
        assert!(!spec.title.is_empty() && !spec.summary.is_empty(), "{name}");
        assert!(shown.insert(name), "{name} has two palette entries");
    }
    assert_eq!(registered, shown);
    for name in NO_PALETTE {
        assert!(registered.contains(name), "{name}");
    }
}

#[test]
fn rule_and_fault_forms_offer_the_registry_station_actions() {
    let table = registry::protocol_actions(ACTIONS_PROTOCOL).unwrap();
    for form in [Form::rule(), Form::fault()] {
        let options: Vec<&str> = form.fields[0].options.iter().map(String::as_str).collect();
        assert_eq!(options, table.station_actions);
    }
    let raw = Form::raw("CP-1", None);
    let mut names: Vec<&str> = specs().iter().map(|spec| spec.name).collect();
    names.sort_unstable();
    let options: Vec<&str> = raw.fields[0].options.iter().map(String::as_str).collect();
    assert_eq!(options, names);
}

#[test]
fn every_form_matches_its_spec() {
    let mut checked = 0;
    for def in CATALOG {
        let Some(name) = def.ocpp else { continue };
        let spec = def.spec().unwrap();
        let Some(form) = form_of(def.id) else {
            assert!(NO_FORM.contains(&name), "{name} has no form");
            assert!(spec.fields.is_empty(), "{name} takes input but has no form");
            continue;
        };
        checked += 1;
        let labels: Vec<&str> = form.fields.iter().map(|field| field.label).collect();
        let wanted: Vec<&str> = spec.fields.iter().map(|field| field.label).collect();
        assert_eq!(labels, wanted, "{name}: labels");
        for (field, want) in form.fields.iter().zip(spec.fields) {
            let at = format!("{name}.{}", want.name);
            if want.ty == FieldType::Choice && !want.choices.is_empty() {
                let options: Vec<&str> = field
                    .options
                    .iter()
                    .map(String::as_str)
                    .filter(|option| *option != "(any)")
                    .collect();
                assert_eq!(options, want.choices, "{at}: choices");
            }
            if let Some(default) = want.default {
                let shown = field.chosen().unwrap_or_else(|| field.input.text());
                assert_eq!(shown, default, "{at}: default");
            }
            if field.label.contains("(optional") {
                assert!(!want.required, "{at}: marked optional in the form");
            }
        }
    }
    assert_eq!(checked, 23);
}

/// The value at a dotted path of a JSON object.
fn at<'a>(payload: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(payload, |value, key| value.get(key))
}

#[test]
fn every_form_filled_in_submits_a_request_with_the_spec_keys() {
    for def in CATALOG {
        let Some(name) = def.ocpp else { continue };
        let Some(mut form) = form_of(def.id) else {
            continue;
        };
        for (index, text) in sample(name) {
            form.fields[index].input = TextInput::new(text);
        }
        assert!(form.validate_all(), "{name}: {:?}", form.fields);
        let Some(Submitted::Send(command)) = form.submit() else {
            panic!("{name}: the form did not submit: {:?}", form.error);
        };
        assert_eq!(command.action(), name);
        let payload = command.payload();
        for spec in def.spec().unwrap().fields.iter().filter(|f| f.required) {
            assert!(
                at(&payload, spec.name).is_some(),
                "{name}: required key {} is missing from {payload}",
                spec.name
            );
        }
    }
}

#[test]
fn rule_and_fault_forms_take_an_optional_station() {
    let mut rule = Form::rule();
    assert!(matches!(
        rule.submit(),
        Some(Submitted::Rule { station: None, .. })
    ));
    rule.fields[2].input = TextInput::new(" CP-1 ");
    assert!(matches!(
        rule.submit(),
        Some(Submitted::Rule { station: Some(id), .. }) if id == "CP-1"
    ));
    rule.fields[2].input = TextInput::new("x".repeat(129));
    assert!(!rule.validate_all());
    assert!(rule.submit().is_none());

    let mut fault = Form::fault();
    assert!(matches!(
        fault.submit(),
        Some(Submitted::Fault { station: None, .. })
    ));
    fault.fields[4].input = TextInput::new("CP-2");
    assert!(matches!(
        fault.submit(),
        Some(Submitted::Fault { station: Some(id), .. }) if id == "CP-2"
    ));
    fault.fields[4].input = TextInput::new("x".repeat(129));
    assert!(!fault.validate_all());
    assert!(fault.submit().is_none());
}

#[test]
fn the_remove_rule_form_lists_station_rules_next_to_global_ones() {
    let scoped = [ScopedRule {
        station: Some("CP-1".to_owned()),
        action: "Reset".to_owned(),
        protocol: None,
    }];
    let mut form = Form::remove_rule_scoped(&["Authorize".to_owned()], &scoped);
    let options: Vec<&str> = form.fields[0].options.iter().map(String::as_str).collect();
    assert_eq!(options, ["Authorize", "Reset@CP-1"]);
    assert_eq!(
        form.submit(),
        Some(Submitted::RemoveRule("Authorize".into()))
    );
    form.fields[0].option = 1;
    assert_eq!(
        form.submit(),
        Some(Submitted::RemoveScopedRule {
            station: Some("CP-1".to_owned()),
            action: "Reset".to_owned(),
            protocol: None,
        })
    );
}

// ---- OCPP 2.0.1 stations ----------------------------------------------------------------

const V201: &str = "ocpp2.0.1";
/// A transaction id of 36 characters, as a station makes them.
const TX_ID: &str = "0b9c5bd8-6f0e-4f8e-9a52-0c9a4d1c7e11";

fn table201() -> &'static registry::ProtocolActions {
    registry::protocol_actions(V201).expect("the 2.0.1 table")
}

fn schemas201() -> std::sync::Arc<SchemaRegistry> {
    SchemaRegistry::for_protocol(Protocol::V201).expect("2.0.1 schemas")
}

fn running_tx(id: &str, token: &str) -> Tx2Record {
    Tx2Record {
        id: id.to_owned(),
        evse: Some(1),
        connector: Some(1),
        id_token: Some(token.to_owned()),
        id_token_type: None,
        id_token_status: None,
        status: TransactionStatus::Active,
        charging_state: None,
        remote_start_id: None,
        reservation_id: None,
        trigger_reason: TriggerReason::RemoteStart,
        started_at: Utc::now(),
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

/// An app whose selected station CP-1 speaks `subprotocol`, with the given running
/// transactions of a 2.0.1 session.
fn station_with(subprotocol: &str, transactions: Vec<Tx2Record>) -> App {
    let (mut app, _) = app_with(&["CP-1", "CP-2"]);
    let state = StationState {
        v2: Some(Box::new(StationState2 {
            protocol: V201.to_owned(),
            boot_reason: None,
            evses: std::collections::BTreeMap::new(),
            transactions,
            meters: std::collections::BTreeMap::new(),
            counters: Counters2::default(),
            last_report: None,
            ev_charging_needs: std::collections::BTreeMap::new(),
            v21: kirby_csms_core::State21::default(),
        })),
        ..StationState::default()
    };
    update(
        &mut app,
        Msg::Loaded {
            id: "CP-1".into(),
            history: vec![],
            info: Some(Box::new(StationInfo {
                subprotocol: Some(subprotocol.to_owned()),
                ..info("CP-1", true)
            })),
            state: Some(Box::new(state)),
        },
    );
    app
}

fn station201() -> App {
    station_with(V201, vec![running_tx(TX_ID, "TAG1")])
}

#[test]
fn transaction_detail_and_search_key_follow_focus() {
    let mut app = station201();
    press(&mut app, KeyCode::Right);
    assert_eq!(app.focus, crate::app::Focus::Details);
    press(&mut app, KeyCode::Enter);
    let Mode::Detail(detail) = &app.mode else {
        panic!("transaction detail")
    };
    assert_eq!(detail.copy, TX_ID);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Char('s'));
    assert!(matches!(app.mode, Mode::Input(_)));
    app.mode = Mode::Normal;
    app.focus = crate::app::Focus::Stations;
    press(&mut app, KeyCode::Char('s'));
    assert!(matches!(app.mode, Mode::Form(_)));
}

/// Runs the table entry `name` and returns the form it opens.
fn open(app: &mut App, name: &str) -> Form {
    let index = table201()
        .csms_actions
        .iter()
        .position(|spec| spec.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the table"));
    let mut fx = Vec::new();
    app.mode = Mode::Normal;
    app.run_action(ActionId::Call(index), &mut fx);
    match std::mem::replace(&mut app.mode, Mode::Normal) {
        Mode::Form(form) => *form,
        _ => panic!("{name} opened no form: {:?}", app.notice),
    }
}

/// Types `text` into the shown field whose JSON key is `name` (a key can have one field per
/// condition, only one of them shown).
fn set(form: &mut Form, name: &str, text: &str) {
    let field = form
        .fields
        .iter_mut()
        .find(|f| !f.inactive && f.spec.is_some_and(|s| s.name == name))
        .unwrap_or_else(|| panic!("no field {name}"));
    field.input = TextInput::new(text);
}

fn sent(form: &mut Form) -> (String, Value) {
    match form.submit() {
        Some(Submitted::Send(Command::Raw { action, payload })) => (action, payload),
        other => panic!("the form did not submit ({other:?}): {:?}", form.error),
    }
}

fn notice_text(app: &App) -> String {
    app.notice
        .as_ref()
        .map(|n| n.text.clone())
        .unwrap_or_default()
}

/// Input for the required fields that have no default, by field name.
fn typed_input(action: &str) -> Vec<(&'static str, &'static str)> {
    match action {
        "CertificateSigned" => vec![("certificateChain", PEM)],
        "InstallCertificate" => vec![("certificate", PEM)],
        "SetNetworkProfile" => vec![("connectionData.ocppCsmsUrl", "ws://csms.example/ocpp")],
        "DeleteCertificate" => vec![
            ("certificateHashData.issuerNameHash", "aa"),
            ("certificateHashData.issuerKeyHash", "bb"),
            ("certificateHashData.serialNumber", "01"),
        ],
        "RequestStartTransaction" => vec![("idToken.idToken", "TAG1")],
        "DataTransfer" => vec![("vendorId", "vendor")],
        "UnlockConnector" => vec![("evseId", "1"), ("connectorId", "1")],
        "SendLocalList" => vec![("versionNumber", "1")],
        "CancelReservation" => vec![("reservationId", "1")],
        "CostUpdated" => vec![("totalCost", "12.34"), ("transactionId", "tx-1")],
        // The criteria of the request are required by the schema: one filter at least.
        "GetChargingProfiles" => vec![("chargingProfile.stackLevel", "0")],
        "SetChargingProfile" => vec![(
            "chargingProfile",
            r#"{"id":1,"stackLevel":0,"chargingProfilePurpose":"TxDefaultProfile","chargingProfileKind":"Absolute","chargingSchedule":[{"id":1,"startSchedule":"2030-01-01T00:00:00Z","chargingRateUnit":"A","chargingSchedulePeriod":[{"startPeriod":0,"limit":16}]}]}"#,
        )],
        "ReserveNow" => vec![
            ("expiryDateTime", "2030-01-01T00:00:00Z"),
            ("idToken.idToken", "TAG1"),
        ],
        "GetVariables" => vec![(
            "getVariableData",
            r#"[{"component":{"name":"ChargingStation"},"variable":{"name":"Model"}}]"#,
        )],
        "SetVariables" => vec![(
            "setVariableData",
            r#"[{"component":{"name":"ChargingStation"},"variable":{"name":"Model"},"attributeValue":"x"}]"#,
        )],
        _ => Vec::new(),
    }
}

/// The schema node `node` with a local `$ref` followed.
fn resolved<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node.get("$ref").and_then(Value::as_str) {
        Some(reference) => reference
            .strip_prefix("#/definitions/")
            .and_then(|key| root.get("definitions")?.get(key))
            .expect("local definition"),
        None => node,
    }
}

/// The smallest value that satisfies `node`: the required properties only.
fn minimal(root: &Value, node: &Value) -> Value {
    let node = resolved(root, node);
    if let Some(first) = node
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|e| e.first())
    {
        return first.clone();
    }
    let size = |key: &str| node.get(key).and_then(Value::as_u64).unwrap_or(0);
    match node.get("type").and_then(Value::as_str) {
        Some("object") => {
            let mut object = serde_json::Map::new();
            let required = node.get("required").and_then(Value::as_array);
            for key in required.into_iter().flatten().filter_map(Value::as_str) {
                if let Some(child) = node.get("properties").and_then(|p| p.get(key)) {
                    object.insert(key.to_owned(), minimal(root, child));
                }
            }
            Value::Object(object)
        }
        Some("array") => {
            let item = node.get("items").map_or(Value::Null, |i| minimal(root, i));
            let n = usize::try_from(size("minItems").max(1)).unwrap_or(1);
            Value::Array(vec![item; n])
        }
        Some("integer" | "number") => {
            Value::from(node.get("minimum").and_then(Value::as_i64).unwrap_or(0))
        }
        Some("boolean") => Value::Bool(false),
        Some("string") if node.get("format").and_then(Value::as_str) == Some("date-time") => {
            Value::String("2026-01-01T00:00:00Z".to_owned())
        }
        Some("string") => {
            let n = usize::try_from(size("minLength").max(1)).unwrap_or(1);
            Value::String("a".repeat(n))
        }
        _ => Value::String("x".to_owned()),
    }
}

fn minimal_request(action: &str) -> Value {
    let registry = schemas201();
    let source = registry
        .schema_source(action, PayloadKind::Request)
        .expect("request schema");
    let root: Value = serde_json::from_str(source).expect("schema is JSON");
    minimal(&root, &root)
}

#[test]
fn the_2_0_1_hotkeys_follow_the_table() {
    let app = station201();
    let table = table201();
    let keys = [
        ("Reset", 'R'),
        ("TriggerMessage", 'T'),
        ("UnlockConnector", 'u'),
        ("ChangeAvailability", 'A'),
        ("ClearCache", 'C'),
        ("DataTransfer", 'D'),
        ("RequestStartTransaction", 't'),
        ("RequestStopTransaction", 'x'),
        ("GetVariables", 'g'),
        ("SetVariables", 'c'),
        ("GetBaseReport", 'b'),
        ("GetTransactionStatus", 's'),
        // The 1.6 keys of smart charging, reservations, the local list, certificates,
        // firmware and logs open the 2.x form of the same task.
        ("SetChargingProfile", 'P'),
        ("ClearChargingProfile", 'K'),
        ("GetCompositeSchedule", 'H'),
        ("ReserveNow", 'V'),
        ("SendLocalList", 'B'),
        ("InstallCertificate", 'I'),
        ("DeleteCertificate", 'd'),
        ("GetInstalledCertificateIds", 'L'),
        ("CertificateSigned", 'X'),
        ("UpdateFirmware", 'U'),
        ("GetLog", 'l'),
    ];
    for (name, key) in keys {
        let Some(ActionId::Call(i)) = app.action_for_key(key) else {
            panic!("{key} is not a table entry");
        };
        assert_eq!(table.csms_actions[i].name, name, "key {key}");
    }
    // no other entry of the table has a hotkey, and no key is used twice
    let catalog = app.catalog();
    let mut used = BTreeSet::new();
    for def in &catalog {
        if let (Some(key), Some(name)) = (def.key, def.ocpp) {
            assert!(
                keys.contains(&(name, key)),
                "unexpected hotkey {key} for {name}"
            );
        }
        if let Some(key) = def.key {
            assert!(used.insert(key), "{key} is used twice");
        }
    }
}

#[test]
fn no_hotkey_collides_with_a_navigation_key() {
    // the plain keys of the normal mode (`s` only searches while the log has the focus)
    const RESERVED: &str = "q?:/afpyYGkj";
    for catalog in [CATALOG.to_vec(), station201().catalog()] {
        for def in catalog {
            if let Some(key) = def.key {
                assert!(!RESERVED.contains(key), "{key} is taken: {}", def.label());
            }
        }
    }
}

#[test]
fn the_1_6_palette_and_hotkeys_do_not_change() {
    let (app, _) = app_with(&["CP-1"]);
    assert_eq!(app.catalog(), CATALOG.to_vec());
    let loaded = crate::ui::tests::loaded();
    assert_eq!(loaded.catalog(), CATALOG.to_vec());
    for def in CATALOG {
        if let Some(key) = def.key {
            assert_eq!(loaded.action_for_key(key), Some(def.id));
        }
    }
    let mut app = loaded;
    app.open_palette();
    let Mode::Palette(p) = &app.mode else {
        panic!("palette");
    };
    assert_eq!(p.results, (0..CATALOG.len()).collect::<Vec<_>>());
}

#[test]
fn a_1_6_only_hotkey_on_a_2_0_1_station_says_so() {
    let mut app = station201();
    let table_keys: BTreeSet<char> = app.catalog().iter().filter_map(|d| d.key).collect();
    let mut checked = 0;
    for def in CATALOG.iter().filter(|d| d.ocpp.is_some()) {
        let Some(key) = def.key.filter(|k| !table_keys.contains(k)) else {
            continue;
        };
        let fx = update(
            &mut app,
            Msg::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE)),
        );
        assert!(fx.is_empty(), "{key}");
        assert!(matches!(app.mode, Mode::Normal), "{key}");
        // The 2.x action of the same task is named with its key.
        let expected = match key {
            'E' => "Extended trigger message: use Trigger message (T) on OCPP 2.0.1 stations",
            'S' => "Signed update firmware: use Update firmware (U) on OCPP 2.0.1 stations",
            'O' => "Get diagnostics: use Get log (l) on OCPP 2.0.1 stations",
            other => panic!("{other}: a 1.6 key without a 2.x key"),
        };
        assert_eq!(notice_text(&app), expected);
        // It stays as long as any other status message (about 3 s of 33 ms ticks).
        for _ in 0..90 {
            update(&mut app, Msg::Tick(Utc::now()));
        }
        assert_eq!(notice_text(&app), expected, "{key}");
        checked += 1;
    }
    assert_eq!(checked, 3);
    // a 1.6 hotkey on a 1.6 station still opens its form
    let mut app = crate::ui::tests::loaded();
    press(&mut app, KeyCode::Char('P'));
    assert!(matches!(app.mode, Mode::Form(_)));
}

/// A key that only 2.x stations have never does nothing silently on a 1.6 station.
#[test]
fn a_2_x_only_hotkey_on_a_1_6_station_says_so() {
    let mut app = crate::ui::tests::loaded();
    for (key, title) in [('b', "Get base report"), ('s', "Get transaction status")] {
        let fx = press(&mut app, KeyCode::Char(key));
        assert!(fx.is_empty(), "{key}");
        assert!(matches!(app.mode, Mode::Normal), "{key}");
        assert_eq!(
            notice_text(&app),
            format!("{title}: not available for OCPP 1.6 stations")
        );
    }
    // Without a station the same key says what it needs.
    let (mut app, _) = app_with(&[]);
    press(&mut app, KeyCode::Char('b'));
    assert_eq!(
        notice_text(&app),
        "Get base report: needs an OCPP 2.0.1 or 2.1 station"
    );
}

#[test]
fn a_subprotocol_without_a_table_disables_every_action() {
    let mut app = station_with("ocpp9.9", Vec::new());
    assert!(app.catalog().iter().all(|d| d.ocpp.is_none()));
    for key in ['R', 'w', 't'] {
        press(&mut app, KeyCode::Char(key));
        assert!(matches!(app.mode, Mode::Normal), "{key}");
        assert!(
            notice_text(&app).ends_with("no action table for ocpp9.9"),
            "{key}: {}",
            notice_text(&app)
        );
    }
    assert_eq!(
        app.reason_for(ActionId::Call(0)).as_deref(),
        Some("no action table for ocpp9.9")
    );
    // the local operations stay
    assert!(app.reason_for(ActionId::CopyId).is_none());
}

#[test]
fn every_2_0_1_registry_entry_has_a_palette_path() {
    let mut app = station201();
    let table = table201();
    app.open_palette();
    let Mode::Palette(p) = &app.mode else {
        panic!("palette");
    };
    let rows: Vec<_> = p.rows().copied().collect();
    for (i, spec) in table.csms_actions.iter().enumerate() {
        let def = rows
            .iter()
            .find(|d| d.id == ActionId::Call(i))
            .unwrap_or_else(|| panic!("{} has no palette entry", spec.name));
        assert_eq!(def.spec().map(|s| s.name), Some(spec.name));
        assert_eq!((def.label(), def.desc()), (spec.title, spec.summary));
    }
    // choosing an entry reaches `run_action`: a form, or a command for an action without input
    for (i, spec) in table.csms_actions.iter().enumerate() {
        let mut fx = Vec::new();
        app.mode = Mode::Normal;
        app.run_action(ActionId::Call(i), &mut fx);
        let opened = matches!(app.mode, Mode::Form(_)) || !fx.is_empty();
        assert!(opened, "{} did nothing: {}", spec.name, notice_text(&app));
    }
    // the 1.6 entries are not offered
    assert!(rows.iter().all(|d| d.protocol == V201 || d.ocpp.is_none()));
}

#[test]
fn every_2_0_1_form_builds_a_schema_valid_request() {
    let schemas = schemas201();
    let mut app = station201();
    let mut typed = 0;
    let mut raw = 0;
    for spec in table201().csms_actions {
        if matches!(spec.name, "ClearCache" | "GetLocalListVersion") {
            // no input: sent without a form
            let mut fx = Vec::new();
            let i = table201()
                .csms_actions
                .iter()
                .position(|s| s.name == spec.name)
                .unwrap();
            app.run_action(ActionId::Call(i), &mut fx);
            let (_, command) = match <[Effect; 1]>::try_from(fx) {
                Ok(
                    [
                        Effect::Send {
                            station, command, ..
                        },
                    ],
                ) => (station, command),
                other => panic!("expected one Send, got {other:?}"),
            };
            assert_eq!(
                command,
                Command::Raw {
                    action: spec.name.into(),
                    payload: json!({})
                }
            );
            continue;
        }
        let mut form = open(&mut app, spec.name);
        let payload = if spec.fields.is_empty() {
            raw += 1;
            assert_eq!(
                form.fields[0].options,
                [spec.name],
                "{}: action fixed",
                spec.name
            );
            // The form starts with the minimal valid payload: it sends as it is.
            assert!(
                form.clone().submit().is_some(),
                "{}: the template must submit",
                spec.name
            );
            form.fields[1].input = TextInput::new("{}");
            let needs_input = schemas.validate_request(spec.name, &json!({})).is_err();
            if needs_input {
                assert!(
                    form.submit().is_none(),
                    "{}: {{}} must not submit",
                    spec.name
                );
                assert!(form.fields[1].error.is_some(), "{}", spec.name);
            }
            form.fields[1].input = TextInput::new(minimal_request(spec.name).to_string());
            let (action, payload) = sent(&mut form);
            assert_eq!(action, spec.name);
            payload
        } else {
            typed += 1;
            for (name, text) in typed_input(spec.name) {
                set(&mut form, name, text);
            }
            let (action, payload) = sent(&mut form);
            assert_eq!(action, spec.name);
            for field in spec.fields.iter().filter(|f| f.required) {
                assert!(
                    at(&payload, field.name).is_some(),
                    "{}: required key {} is missing from {payload}",
                    spec.name,
                    field.name
                );
            }
            payload
        };
        assert!(
            schemas.validate_request(spec.name, &payload).is_ok(),
            "{}: {payload}",
            spec.name
        );
    }
    assert_eq!(
        (typed, raw),
        (25, 13),
        "20 typed forms, the 4 certificate forms and SetNetworkProfile; ClearCache and \
         GetLocalListVersion are the other two typed actions"
    );
}

#[test]
fn required_fields_block_submit_and_integers_are_integers() {
    let mut app = station201();
    let mut start = open(&mut app, "RequestStartTransaction");
    assert!(start.submit().is_none());
    let at = start.fields.iter().position(|f| f.error.is_some()).unwrap();
    assert_eq!(
        start.fields[at].spec.map(|s| s.name),
        Some("idToken.idToken")
    );
    assert_eq!(start.focus, at);
    set(&mut start, "idToken.idToken", "TAG1");
    set(&mut start, "evseId", "2");
    let (_, payload) = sent(&mut start);
    assert!(payload["evseId"].is_u64(), "{payload}");
    assert!(payload["remoteStartId"].is_u64(), "{payload}");
    assert_eq!(
        payload["idToken"],
        json!({"idToken": "TAG1", "type": "ISO14443"})
    );

    for bad in ["-1", "x", "1.5", " "] {
        set(&mut start, "evseId", bad);
        let error = start.validate_all();
        if bad.trim().is_empty() {
            assert!(error, "an empty optional integer is fine");
        } else {
            assert!(!error, "{bad:?} must be refused");
            assert!(start.submit().is_none());
        }
    }
    set(&mut start, "evseId", "");
    let (_, payload) = sent(&mut start);
    assert!(
        payload.get("evseId").is_none(),
        "empty optional fields are left out: {payload}"
    );

    let mut unlock = open(&mut app, "UnlockConnector");
    assert!(unlock.submit().is_none());
    let mut variables = open(&mut app, "GetVariables");
    assert!(
        variables.fields[0]
            .input
            .text()
            .contains("HeartbeatInterval"),
        "the field starts with a template"
    );
    assert!(
        variables.clone().submit().is_some(),
        "the template is valid"
    );
    variables.fields[0].input = TextInput::new("");
    assert!(variables.submit().is_none());
    assert_eq!(variables.fields[0].error.as_deref(), Some("required"));
    assert!(
        variables.fields[0].hint.contains("component"),
        "the hint tells the shape"
    );
}

#[test]
fn dotted_keys_nest_and_the_whole_request_is_checked() {
    let mut app = station201();
    let mut form = open(&mut app, "ChangeAvailability");
    set(&mut form, "evse.id", "1");
    set(&mut form, "evse.connectorId", "2");
    let (_, payload) = sent(&mut form);
    assert_eq!(
        payload,
        json!({"operationalStatus": "Operative", "evse": {"id": 1, "connectorId": 2}})
    );
    // a connector without its EVSE is a schema violation of the whole request
    set(&mut form, "evse.id", "");
    form.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    assert!(form.error.is_some(), "checked while typing");
    assert!(form.submit().is_none());
    assert!(form.error.is_some());

    // StatusNotification needs an EVSE and a connector (F06.FR.12): both are prefilled and
    // required.
    let mut trigger = open(&mut app, "TriggerMessage");
    assert_eq!(trigger.fields[0].chosen(), Some("StatusNotification"));
    let (_, payload) = sent(&mut trigger.clone());
    assert_eq!(
        payload,
        json!({"requestedMessage": "StatusNotification", "evse": {"id": 1, "connectorId": 1}})
    );
    set(&mut trigger, "evse.connectorId", "");
    set(&mut trigger, "evse.id", "2");
    assert!(trigger.submit().is_none(), "the connector is required");
    set(&mut trigger, "evse.connectorId", "3");
    let (_, payload) = sent(&mut trigger);
    assert_eq!(
        payload,
        json!({"requestedMessage": "StatusNotification", "evse": {"id": 2, "connectorId": 3}})
    );
}

fn drawn(app: &App) -> (String, bool) {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    let text: String = buf
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    let dark = buf.content().iter().any(|c| c.fg == Color::DarkGray);
    (text, dark)
}

#[test]
fn a_form_draws_the_hint_of_the_focused_field_only() {
    const VENDOR: &str = "at most 255 characters";
    const MESSAGE: &str = "at most 50 characters";
    let mut app = station201();
    let mut form = open(&mut app, "DataTransfer");
    assert_eq!(form.focus, 0);
    // A valid value: an error under the field would take the line of the hint.
    set(&mut form, "vendorId", "vendor");
    form.validate_all();
    app.mode = Mode::Form(Box::new(form.clone()));
    let (text, dark) = drawn(&app);
    assert!(text.contains(VENDOR), "{text}");
    assert!(!text.contains(MESSAGE), "{text}");
    assert!(!dark);
    form.focus = 1;
    app.mode = Mode::Form(Box::new(form));
    let (text, _) = drawn(&app);
    assert!(text.contains(MESSAGE), "{text}");
    assert!(!text.contains(VENDOR), "{text}");
}

#[test]
fn a_field_without_a_hint_draws_nothing_under_it() {
    let mut app = station201();
    let mut form = open(&mut app, "DataTransfer");
    set(&mut form, "vendorId", "vendor");
    form.validate_all();
    form.fields[0].hint = "";
    app.mode = Mode::Form(Box::new(form));
    let (text, _) = drawn(&app);
    assert!(!text.contains("at most"), "{text}");
    assert!(!text.contains("required"), "{text}");
}

#[test]
fn data_transfer_data_takes_a_string_a_number_and_an_array() {
    let mut app = station201();
    let mut form = open(&mut app, "DataTransfer");
    set(&mut form, "vendorId", "vendor");
    for (text, want) in [
        ("hello world", json!("hello world")),
        (r#""quoted""#, json!("quoted")),
        ("42", json!(42)),
        ("[1, 2, 3]", json!([1, 2, 3])),
        (r#"{"a": true}"#, json!({"a": true})),
    ] {
        set(&mut form, "data", text);
        let (_, payload) = sent(&mut form);
        assert_eq!(payload["data"], want, "{text}");
    }
    set(&mut form, "data", "[1, 2");
    assert!(!form.validate_all(), "broken JSON is refused");
    assert!(
        form.fields[2]
            .error
            .as_deref()
            .unwrap()
            .starts_with("invalid JSON")
    );
    set(&mut form, "data", "");
    let (_, payload) = sent(&mut form);
    assert!(payload.get("data").is_none());
}

#[test]
fn request_stop_picks_a_running_transaction_by_its_string_id() {
    let mut app = station_with(
        V201,
        vec![
            running_tx(TX_ID, "TAG1"),
            running_tx("11111111-2222-3333-4444-555555555555", "EVIL\u{1b}[31m"),
        ],
    );
    let mut form = open(&mut app, "RequestStopTransaction");
    assert_eq!(form.fields[0].options.len(), 2);
    // newest first, short id, EVSE/connector, idToken without control characters
    assert!(
        form.fields[0].options[0].starts_with("11111111  1/1  EVIL"),
        "{:?}",
        form.fields[0].options
    );
    assert!(form.fields[0].options.iter().all(|o| !o.contains('\u{1b}')));
    form.fields[0].option = 1;
    let (action, payload) = sent(&mut form);
    assert_eq!(action, "RequestStopTransaction");
    assert_eq!(payload, json!({"transactionId": TX_ID}));

    // without a running transaction the action is disabled
    let mut idle = station_with(V201, Vec::new());
    let i = table201()
        .csms_actions
        .iter()
        .position(|s| s.name == "RequestStopTransaction")
        .unwrap();
    assert_eq!(
        idle.reason_for(ActionId::Call(i)).as_deref(),
        Some("no active transaction")
    );
    press(&mut idle, KeyCode::Char('x'));
    assert!(notice_text(&idle).ends_with("no active transaction"));
    // an ended transaction does not count
    let mut ended = running_tx(TX_ID, "TAG1");
    ended.status = TransactionStatus::Stopped;
    let app = station_with(V201, vec![ended]);
    assert!(app.reason_for(ActionId::Call(i)).is_some());
}

#[test]
fn transaction_status_leaves_an_empty_id_out() {
    let mut app = station201();
    let mut form = open(&mut app, "GetTransactionStatus");
    let (_, payload) = sent(&mut form);
    assert_eq!(payload, json!({}));
    set(&mut form, "transactionId", TX_ID);
    let (_, payload) = sent(&mut form);
    assert_eq!(payload, json!({"transactionId": TX_ID}));
}

#[test]
fn remote_start_ids_come_from_the_session_counter() {
    let mut app = station201();
    let first = open(&mut app, "RequestStartTransaction");
    let second = open(&mut app, "RequestStartTransaction");
    let id = |form: &Form| {
        form.fields
            .iter()
            .find(|f| f.spec.is_some_and(|s| s.name == "remoteStartId"))
            .map(|f| f.input.text().to_owned())
            .unwrap()
    };
    assert_ne!(id(&first), id(&second));
}

#[test]
fn reset_asks_first_and_only_the_reports_open_a_popup() {
    let mut app = station201();
    let mut reset = open(&mut app, "Reset");
    let (_, payload) = sent(&mut reset);
    assert_eq!(payload, json!({"type": "OnIdle"}));
    let mut fx = Vec::new();
    app.submitted(
        "CP-1",
        Submitted::Send(Command::Raw {
            action: "Reset".into(),
            payload,
        }),
        &mut fx,
    );
    assert!(fx.is_empty());
    assert!(matches!(app.mode, Mode::Confirm(_)));
    // a 1.6 station does not ask for a raw Reset (its own form asks for the typed one)
    let mut old = crate::ui::tests::loaded();
    let mut fx = Vec::new();
    old.submitted(
        "CP-1",
        Submitted::Send(Command::Raw {
            action: "Reset".into(),
            payload: json!({"type": "Hard"}),
        }),
        &mut fx,
    );
    assert!(matches!(old.mode, Mode::Normal));

    let raw = |name: &str| Command::Raw {
        action: name.into(),
        payload: json!({}),
    };
    for (name, answer, content) in [
        ("GetVariables", json!({"getVariableResult": []}), true),
        ("SetVariables", json!({"setVariableResult": []}), true),
        // A bare status (with its reason) is said in the status line, never in a popup.
        ("GetBaseReport", json!({"status": "Accepted"}), false),
        (
            "GetBaseReport",
            json!({"status": "Rejected", "statusInfo": {"reasonCode": "Busy"}}),
            false,
        ),
        (
            "GetInstalledCertificateIds",
            json!({"status": "NotFound"}),
            false,
        ),
        (
            "GetInstalledCertificateIds",
            json!({"status": "Accepted", "certificateHashDataChain": []}),
            true,
        ),
        ("InstallCertificate", json!({"status": "Accepted"}), false),
        (
            "GetTransactionStatus",
            json!({"messagesInQueue": false}),
            true,
        ),
        ("GetLog", json!({"status": "Accepted"}), false),
        (
            "GetLog",
            json!({"status": "Accepted", "filename": "log.txt"}),
            true,
        ),
        ("Reset", json!({"status": "Accepted"}), false),
        ("ClearCache", json!({"status": "Accepted"}), false),
        (
            "RequestStartTransaction",
            json!({"status": "Accepted"}),
            false,
        ),
        ("DataTransfer", json!({"status": "Accepted"}), false),
        (
            "DataTransfer",
            json!({"status": "Accepted", "data": 1}),
            true,
        ),
    ] {
        assert_eq!(
            raw(name).answer_is_content_in(V201, &answer),
            content,
            "{name} {answer}"
        );
    }
    // the same raw command on a 1.6 station keeps its popup, unless it is a bare status
    assert!(raw("Reset").answer_is_content_in("ocpp1.6", &json!({})));
    assert!(!raw("Reset").answer_is_content_in("ocpp1.6", &json!({"status": "Accepted"})));
}

#[test]
fn the_raw_form_of_a_2_0_1_station_lists_its_actions_and_checks_its_schemas() {
    let mut app = station201();
    press(&mut app, KeyCode::Char('w'));
    let Mode::Form(form) = &mut app.mode else {
        panic!("raw form");
    };
    let mut names: Vec<&str> = table201().csms_actions.iter().map(|s| s.name).collect();
    names.sort_unstable();
    let options: Vec<&str> = form.fields[0].options.iter().map(String::as_str).collect();
    assert_eq!(options, names);
    let at = options.iter().position(|o| *o == "Reset").unwrap();
    form.fields[0].option = at;
    form.fields[1].input = TextInput::new(r#"{"type":"Hard"}"#);
    assert!(!form.validate_all(), "Hard is a 1.6 value");
    form.fields[1].input = TextInput::new(r#"{"type":"Immediate"}"#);
    assert!(form.validate_all());
    // the 1.6 form is unchanged
    let old = Form::raw("CP-1", None);
    assert!(
        old.fields[0]
            .options
            .iter()
            .any(|o| o == "RemoteStartTransaction")
    );
}

#[test]
fn rule_and_fault_forms_pick_a_protocol_first() {
    let mut rule = Form::rule_in(V201);
    assert_eq!(rule.fields[0].chosen(), Some(V201));
    let actions = rule.fields[1].options.clone();
    assert_eq!(actions, table201().station_actions);
    assert!(matches!(
        rule.submit(),
        Some(Submitted::Rule { protocol: Some(p), station: None, .. }) if p == V201
    ));
    // another protocol re-lists the actions
    rule.focus = 0;
    rule.fields[1].option = actions.iter().position(|a| a == "Heartbeat").unwrap();
    rule.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(rule.fields[0].chosen(), Some("ocpp1.6"));
    let old: Vec<&str> = rule.fields[1].options.iter().map(String::as_str).collect();
    assert_eq!(
        old,
        registry::protocol_actions("ocpp1.6")
            .unwrap()
            .station_actions
    );
    assert_eq!(
        rule.fields[1].chosen(),
        Some("Heartbeat"),
        "the action is kept"
    );
    // 2.1 lists its own actions
    rule.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    rule.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(rule.fields[0].chosen(), Some(V21));
    assert_eq!(rule.fields[1].options, table21().station_actions);
    // (all) keeps the engine-wide behavior
    rule.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(rule.fields[0].chosen(), Some("(all)"));
    assert!(matches!(
        rule.submit(),
        Some(Submitted::Rule { protocol: None, .. })
    ));

    let mut fault = Form::fault_in(V201);
    assert!(matches!(
        fault.submit(),
        Some(Submitted::Fault { protocol: Some(p), times: 1, .. }) if p == V201
    ));
    fault.fields[5].input = TextInput::new("CP-9");
    assert!(matches!(
        fault.submit(),
        Some(Submitted::Fault { station: Some(s), .. }) if s == "CP-9"
    ));
    // invalid_payload still requires valid JSON
    fault.focus = 2;
    fault.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    assert_eq!(fault.fields[2].chosen(), Some("invalid_payload"));
    fault.fields[4].input = TextInput::new("nope");
    assert!(!fault.validate_all());
    fault.fields[4].input = TextInput::new("null");
    assert!(fault.submit().is_none());
    fault.fields[4].input = TextInput::new("[1]");
    assert!(
        matches!(fault.submit(), Some(Submitted::Fault { kind: FaultKind::InvalidPayload, payload, .. }) if payload == json!([1]))
    );
}

#[test]
fn temporary_results_follow_the_action_and_protocol() {
    let mut fault = Form::fault_in(V201);
    assert!(fault.fields[4].is_hidden());
    fault.fields[1].option = fault.fields[1]
        .options
        .iter()
        .position(|a| a == "Authorize")
        .unwrap();
    fault.focus = 2;
    fault.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert!(!fault.fields[4].is_hidden());
    for bad in [
        "null",
        "true",
        "[]",
        "{}",
        r#"{"idTokenInfo":{"status":"sentinel"}}"#,
    ] {
        fault.fields[4].input = TextInput::new(bad);
        assert!(fault.submit().is_none());
        assert!(!fault.fields[4].error.as_ref().unwrap().contains("sentinel"));
    }
    let result = json!({"idTokenInfo":{"status":"Accepted"}});
    fault.fields[4].input = TextInput::new(result.to_string());
    assert!(matches!(fault.submit(), Some(Submitted::Fault {
        kind: FaultKind::Result, payload, protocol: Some(p), ..
    }) if p == V201 && payload == result));
    fault.focus = 0;
    fault.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert!(fault.fields[4].error.as_ref().unwrap().contains("ocpp1.6"));
    fault.fields[4].input = TextInput::new(r#"{"idTagInfo":{"status":"Accepted"}}"#);
    assert!(fault.validate_all());
    fault.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(fault.fields[0].chosen(), Some("(all)"));
    assert!(
        fault.fields[4]
            .error
            .as_ref()
            .unwrap()
            .contains("ocpp2.0.1")
    );
    fault.focus = 1;
    fault.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
    assert_eq!(fault.fields[1].chosen(), Some("Heartbeat"));
    assert!(
        fault.fields[4]
            .error
            .as_ref()
            .unwrap()
            .contains("Heartbeat")
    );
    fault.fields[4].input = TextInput::new(r#"{"currentTime":"2026-01-02T03:04:05Z"}"#);
    assert!(matches!(
        fault.submit(),
        Some(Submitted::Fault {
            kind: FaultKind::Result,
            protocol: None,
            ..
        })
    ));
}

#[test]
fn result_form_fits_and_defaults_to_the_selected_version() {
    for (w, h) in [(80, 24), (120, 35)] {
        let mut app = crate::ui::tests::loaded();
        press(&mut app, KeyCode::Char('i'));
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('r'));
        let text = crate::ui::tests::render(&app, w, h);
        for expected in [
            "ocpp1.6",
            "result",
            "CALLRESULT payload",
            "Invalid ocpp1.6 Authorize",
            "station (optional",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        update(
            &mut app,
            Msg::Paste(r#"{"key":"AuthorizationKey","value":"sentinel"}"#.into()),
        );
        for key in [KeyCode::Left, KeyCode::Backspace] {
            press(&mut app, key);
            let text = crate::ui::tests::render(&app, w, h);
            assert!(
                !text.contains("sentinel") && text.contains("*****"),
                "{text}"
            );
        }
    }
}

// ---- OCPP 2.1 stations ----------------------------------------------------------------

const V21: &str = "ocpp2.1";

fn table21() -> &'static registry::ProtocolActions {
    registry::protocol_actions(V21).expect("the 2.1 table")
}

fn station21() -> App {
    station_with(V21, vec![running_tx(TX_ID, "TAG1")])
}

#[test]
fn a_2_1_station_offers_the_2_1_table_with_the_2_0_1_hotkeys() {
    let mut app = station21();
    let table = table21();
    assert_eq!(table.csms_actions.len(), 55);
    app.open_palette();
    let Mode::Palette(p) = &app.mode else {
        panic!("palette");
    };
    let rows: Vec<_> = p.rows().copied().collect();
    for (i, spec) in table.csms_actions.iter().enumerate() {
        let def = rows
            .iter()
            .find(|d| d.id == ActionId::Call(i))
            .unwrap_or_else(|| panic!("{} has no palette entry", spec.name));
        assert_eq!(def.spec().map(|s| s.name), Some(spec.name));
        assert_eq!((def.label(), def.desc()), (spec.title, spec.summary));
    }
    assert!(rows.iter().all(|d| d.protocol == V21 || d.ocpp.is_none()));
    for (name, key) in [("Reset", 'R'), ("RequestStartTransaction", 't')] {
        let Some(ActionId::Call(i)) = app.action_for_key(key) else {
            panic!("{key} is not a table entry");
        };
        assert_eq!(table.csms_actions[i].name, name, "key {key}");
    }
    // an action new in 2.1 is in the palette without a hotkey
    let tariffs = rows
        .iter()
        .find(|d| d.ocpp == Some("GetTariffs"))
        .expect("GetTariffs is offered");
    assert_eq!(tariffs.key, None);
    // the 1.6 entries are not offered, and one says why
    assert!(app.reason_for(ActionId::Reset).is_some());
}

/// The palette says how many rows are cut off below and above, as the panes do.
#[test]
fn the_palette_marks_the_rows_it_cannot_show() {
    // The top and bottom border lines of the palette popup.
    let borders = |app: &App| {
        let screen = crate::ui::tests::render(app, 80, 24);
        let lines: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
        let (top, col) = lines
            .iter()
            .enumerate()
            .find_map(|(i, l)| {
                let s: String = l.iter().collect();
                let byte = s.find("┌Actions")?;
                Some((i, s[..byte].chars().count()))
            })
            .unwrap_or_else(|| panic!("no palette:\n{screen}"));
        let bottom = (top + 1..lines.len())
            .find(|i| lines[*i].get(col) == Some(&'└'))
            .expect("bottom border");
        let text = |i: usize| lines[i].iter().collect::<String>();
        (text(top), text(bottom), screen)
    };
    let mut app = station21();
    app.open_palette();
    let (top, bottom, screen) = borders(&app);
    assert!(
        bottom.contains("\u{25bc} 4") && bottom.contains(" more"),
        "{screen}"
    );
    assert!(!top.contains('\u{25b2}'), "{screen}");
    let Mode::Palette(p) = &mut app.mode else {
        panic!("palette");
    };
    p.move_by(40);
    let (top, _, screen) = borders(&app);
    assert!(
        top.contains("\u{25b2} ") && top.contains(" more"),
        "{screen}"
    );
    // A short list shows no marker.
    let Mode::Palette(p) = &mut app.mode else {
        panic!("palette");
    };
    p.query = TextInput::new("reset");
    p.refresh();
    let (top, bottom, screen) = borders(&app);
    assert!(
        !top.contains('\u{25b2}') && !bottom.contains('\u{25bc}'),
        "{screen}"
    );
}

#[test]
fn every_2_1_registry_entry_runs_from_the_palette() {
    let mut app = station21();
    for (i, spec) in table21().csms_actions.iter().enumerate() {
        let mut fx = Vec::new();
        app.mode = Mode::Normal;
        app.run_action(ActionId::Call(i), &mut fx);
        let opened = matches!(app.mode, Mode::Form(_)) || !fx.is_empty();
        assert!(opened, "{} did nothing: {}", spec.name, notice_text(&app));
    }
}

#[test]
fn the_raw_form_of_a_2_1_station_lists_its_actions_and_checks_its_schemas() {
    let mut app = station21();
    press(&mut app, KeyCode::Char('w'));
    let Mode::Form(form) = &mut app.mode else {
        panic!("raw form");
    };
    let mut names: Vec<&str> = table21().csms_actions.iter().map(|s| s.name).collect();
    names.sort_unstable();
    let options: Vec<&str> = form.fields[0].options.iter().map(String::as_str).collect();
    assert_eq!(options, names);
    let tariffs = options.iter().position(|o| *o == "GetTariffs").unwrap();
    let reset = options.iter().position(|o| *o == "Reset").unwrap();
    form.fields[0].option = tariffs;
    form.fields[1].input = TextInput::new("{}");
    assert!(!form.validate_all(), "GetTariffs needs an evseId");
    form.fields[1].input = TextInput::new(r#"{"evseId":1}"#);
    assert!(form.validate_all());
    // the 2.1 schema of Reset knows a type that 2.0.1 does not
    form.fields[0].option = reset;
    form.fields[1].input = TextInput::new(r#"{"type":"ImmediateAndResume"}"#);
    assert!(form.validate_all());
}

#[test]
fn rule_and_fault_forms_of_a_2_1_station_list_its_station_actions() {
    let mut app = station21();
    press(&mut app, KeyCode::Char('m'));
    let Mode::Form(form) = &app.mode else {
        panic!("rule form");
    };
    assert_eq!(form.fields[0].chosen(), Some(V21));
    assert_eq!(form.fields[1].options, table21().station_actions);
    assert!(
        form.fields[1]
            .options
            .iter()
            .any(|name| name == "NotifySettlement")
    );
    let fx = press(&mut app, KeyCode::Enter);
    assert!(matches!(fx.first(), Some(Effect::RespondScoped { .. })));
}

#[test]
fn rules_open_the_1_6_form_unless_the_station_has_a_table() {
    let mut old = crate::ui::tests::loaded();
    press(&mut old, KeyCode::Char('m'));
    let Mode::Form(form) = &old.mode else {
        panic!("rule form");
    };
    assert_eq!(form.fields.len(), 3);

    let mut app = station201();
    press(&mut app, KeyCode::Char('m'));
    let Mode::Form(form) = &app.mode else {
        panic!("rule form");
    };
    assert_eq!(form.fields.len(), 4);
    assert_eq!(form.fields[0].chosen(), Some(V201));
    let fx = press(&mut app, KeyCode::Enter);
    assert!(matches!(fx.first(), Some(Effect::RespondScoped { .. })));
}

#[test]
fn installed_certificate_ids_of_a_2_0_1_station_open_as_readable_lines() {
    let mut app = station201();
    let command = Command::Raw {
        action: "GetInstalledCertificateIds".into(),
        payload: json!({}),
    };
    let hash = |serial: &str| {
        json!({"hashAlgorithm": "SHA256", "issuerNameHash": "aa", "issuerKeyHash": "bb",
            "serialNumber": serial})
    };
    let answer = json!({"status": "Accepted", "certificateHashDataChain": [
        {"certificateType": "CSMSRootCertificate", "certificateHashData": hash("01")},
        {"certificateType": "V2GCertificateChain", "certificateHashData": hash("02"),
            "childCertificateHashData": [hash("03")]},
    ]});
    app.command_done("CP-1", &command, &CmdOutcome { result: Ok(answer) });
    let Mode::Detail(detail) = &app.mode else {
        panic!("the answer opens a popup: {:?}", app.notice);
    };
    let text = detail.lines.join("\n");
    for line in [
        "2 certificates",
        "1. CSMSRootCertificate",
        "   SHA256  serial 01",
        "2. V2GCertificateChain",
        "  sub-CA SHA256  serial 03",
        "--- raw answer ---",
    ] {
        assert!(text.contains(line), "{line:?} missing in:\n{text}");
    }
}

#[test]
fn a_signing_refusal_is_logged_for_the_station() {
    let mut app = station201();
    update(
        &mut app,
        Msg::Event(kirby_csms_core::CsmsEvent::SigningRefused {
            station: "CP-1".into(),
            reason: "the CSR common name \"X\u{1b}[31m\" is not the station id".into(),
        }),
    );
    let lines = crate::ui::tests::render(&app, 120, 40);
    assert!(
        lines.contains("certificate not signed: the CSR common name"),
        "{lines}"
    );
    assert!(!lines.contains('\u{1b}'));
}

#[test]
fn a_refusal_shows_its_reason_code_and_additional_info() {
    let mut app = station201();
    let command = Command::Raw {
        action: "SetChargingProfile".into(),
        payload: json!({}),
    };
    let done = |app: &mut App, answer: Value| {
        app.command_done("CP-1", &command, &CmdOutcome { result: Ok(answer) });
    };
    done(
        &mut app,
        json!({"status": "Rejected", "statusInfo": {"reasonCode": "InvalidSchedule"}}),
    );
    assert!(
        notice_text(&app).ends_with("Rejected (InvalidSchedule)"),
        "{}",
        notice_text(&app)
    );
    done(
        &mut app,
        json!({"status": "Rejected", "statusInfo": {
            "reasonCode": "InvalidSchedule",
            "additionalInfo": format!("period 2\u{1b}[31m {}", "x".repeat(200)),
        }}),
    );
    let text = notice_text(&app);
    assert!(
        text.contains("Rejected (InvalidSchedule) \u{2014} period 2"),
        "{text}"
    );
    assert!(
        !text.contains('\u{1b}') && text.ends_with('\u{2026}'),
        "{text}"
    );
    // An accepted answer and an answer without a reason code stay plain.
    done(
        &mut app,
        json!({"status": "Accepted", "statusInfo": {"reasonCode": "Ignored"}}),
    );
    assert!(
        notice_text(&app).ends_with("Accepted"),
        "{}",
        notice_text(&app)
    );
    done(&mut app, json!({"status": "Rejected", "statusInfo": {}}));
    assert!(
        notice_text(&app).ends_with("Rejected"),
        "{}",
        notice_text(&app)
    );
}

#[test]
fn a_secret_variable_value_stays_out_of_results_and_notices() {
    const SECRET: &str = "s3cr3t-sentinel-value";
    let mut app = station201();
    let command = Command::Raw {
        action: "SetVariables".into(),
        payload: json!({"setVariableData": [{
            "component": {"name": "SecurityCtrlr"},
            "variable": {"name": "BasicAuthPassword"},
            "attributeValue": SECRET
        }]}),
    };
    app.command_done(
        "CP-1",
        &command,
        &CmdOutcome {
            result: Ok(json!({"setVariableResult": [{
                "attributeStatus": "Accepted",
                "component": {"name": "SecurityCtrlr"},
                "variable": {"name": "BasicAuthPassword"}
            }]})),
        },
    );
    let records = app.results.get("CP-1").expect("a result");
    for record in records {
        let text = format!("{record:?}");
        assert!(!text.contains(SECRET), "{text}");
    }
    assert!(!notice_text(&app).contains(SECRET));
    if let Mode::Detail(d) = &app.mode {
        assert!(!format!("{d:?}").contains(SECRET));
    }
}

#[test]
fn reset_offers_resume_only_on_2_1() {
    for (mut app, want) in [
        (station201(), vec!["Immediate", "OnIdle"]),
        (
            station21(),
            vec!["Immediate", "OnIdle", "ImmediateAndResume"],
        ),
    ] {
        press(&mut app, KeyCode::Char('R'));
        let Mode::Form(form) = &app.mode else {
            panic!("Reset opened no form");
        };
        let field = form
            .fields
            .iter()
            .find(|f| f.spec.is_some_and(|s| s.name == "type"))
            .expect("type field");
        assert_eq!(field.options, want);
    }
}

#[test]
fn a_raw_form_starts_with_a_valid_template_and_the_error_comes_with_the_edit() {
    let mut app = station21();
    let index = table21()
        .csms_actions
        .iter()
        .position(|spec| spec.name == "SetMonitoringBase")
        .expect("SetMonitoringBase");
    let mut fx = Vec::new();
    app.run_action(ActionId::Call(index), &mut fx);
    let Mode::Form(form) = &mut app.mode else {
        panic!("SetMonitoringBase opened no form");
    };
    assert_eq!(form.fields[1].error, None);
    assert_eq!(form.fields[1].hint, "empty sends {}");
    assert!(
        form.fields[1].input.text().starts_with('{'),
        "the payload starts with the members the schema requires"
    );
    assert!(form.clone().submit().is_some(), "the template is valid");
    form.fields[1].input = TextInput::new("{}");
    assert!(form.submit().is_none(), "{{}} violates the schema");
    assert!(form.fields[1].error.is_some());
    // an edit shows the violation at once
    form.fields[1].input = TextInput::new("");
    form.focus = 1;
    form.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE));
    assert!(form.fields[1].error.is_some());
}

// ---- palette order, form titles, templates and hints --------------------------------------

/// The OCPP names (or labels, for local operations) of the palette rows without a query.
fn palette_names(app: &mut App) -> Vec<String> {
    app.open_palette();
    let Mode::Palette(p) = &app.mode else {
        panic!("palette");
    };
    let names = p
        .rows()
        .map(|d| d.ocpp.map_or_else(|| d.label().to_owned(), str::to_owned))
        .collect();
    app.mode = Mode::Normal;
    names
}

#[test]
fn the_palette_lists_common_actions_first_and_2_1_only_actions_last() {
    let common = [
        "RequestStartTransaction",
        "RequestStopTransaction",
        "Reset",
        "TriggerMessage",
        "ChangeAvailability",
        "UnlockConnector",
        "GetVariables",
        "SetVariables",
        "Inject fault",
        "Set response rule",
    ];
    for mut app in [station201(), station21()] {
        let names = palette_names(&mut app);
        assert_eq!(names[..common.len()], common, "{names:?}");
    }
    let names = palette_names(&mut station21());
    let first_2_1_only = names
        .iter()
        .position(|n| n == "AFRRSignal")
        .expect("a 2.1 action");
    let last_common = ["ChangeTransactionTariff", "InstallCertificate", "GetLog"]
        .map(|want| names.iter().position(|n| n == want).expect(want));
    assert!(last_common.iter().all(|i| *i < first_2_1_only), "{names:?}");
    // The 2.1-only actions are one block at the end.
    let block = &names[first_2_1_only..];
    for n in ["SetDERControl", "UsePriorityCharging", "RequestBatterySwap"] {
        assert!(block.iter().any(|b| b == n), "{n} is in the 2.1 block");
    }
    // OCPP 1.6 keeps its own start-first order.
    let (mut app, _) = app_with(&["CP-1"]);
    let names = palette_names(&mut app);
    assert_eq!(
        names[..4],
        [
            "RemoteStartTransaction",
            "RemoteStopTransaction",
            "Reset",
            "TriggerMessage"
        ]
    );
}

#[test]
fn a_form_title_names_the_action_the_station_and_its_version() {
    let mut fx = Vec::new();
    let mut app = station201();
    let index = table201()
        .csms_actions
        .iter()
        .position(|spec| spec.name == "SetVariables")
        .expect("SetVariables");
    app.run_action(ActionId::Call(index), &mut fx);
    let Mode::Form(form) = &app.mode else {
        panic!("SetVariables opened no form");
    };
    assert_eq!(form.title, "Set variables \u{2192} CP-1 (2.0.1)");
    let (mut app, _) = app_with(&["CP-16"]);
    app.run_action(ActionId::Reset, &mut fx);
    let Mode::Form(form) = &app.mode else {
        panic!("Reset opened no form");
    };
    assert_eq!(form.title, "Reset \u{2192} CP-16 (1.6)");
}

#[test]
fn raw_json_forms_start_with_a_template_and_required_reads_as_a_hint() {
    let mut app = station201();
    let form = open(&mut app, "SetVariables");
    let field = &form.fields[0];
    assert_eq!(
        field.input.text(),
        r#"[{"component":{"name":"OCPPCommCtrlr"},"variable":{"name":"HeartbeatInterval"},"attributeValue":"60"}]"#
    );
    assert_eq!(field.error, None);
    assert!(form.clone().submit().is_some(), "the template is valid");
    // An untouched required field shows `required` as a hint; after a failed submit, an error.
    let mut form = open(&mut app, "RequestStartTransaction");
    let token = form
        .fields
        .iter()
        .position(|f| f.label == "idToken")
        .expect("idToken");
    assert!(form.fields[token].is_quiet());
    assert!(form.submit().is_none());
    assert!(!form.fields[token].is_quiet());
}

#[test]
fn single_value_selectors_are_hidden_and_focus_skips_them() {
    let mut app = station21();
    // A raw-payload action names itself in the title: its action selector has one value.
    let mut form = open_21(&mut app, "SetMonitoringBase");
    assert!(form.fields[0].is_hidden());
    assert!(!form.fields[1].is_hidden());
    // Focus starts on the payload and stays there.
    assert_eq!(form.focus, 1);
    form.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(form.focus, 1);
    // The raw call selects among all actions: shown.
    let form = Form::raw_in("CP-1", V201, Some("Reset"));
    assert!(form.fields[0].options.len() > 1);
    assert!(!form.fields[0].is_hidden());
}

#[test]
fn set_der_control_has_a_typed_form_that_fits_80x24() {
    let mut app = station21();
    let mut form = open_21(&mut app, "SetDERControl");
    let labels: Vec<&str> = form.fields.iter().map(|f| f.label).collect();
    assert_eq!(
        labels[..3],
        ["controlType", "isDefault", "controlId"],
        "{labels:?}"
    );
    assert_eq!(form.fields.len(), 11);
    // Only the control object of the chosen type shows, prefilled with a valid control.
    let shown: Vec<&str> = form
        .fields
        .iter()
        .filter(|f| !f.is_hidden())
        .map(|f| f.label)
        .collect();
    assert_eq!(
        shown,
        ["controlType", "isDefault", "controlId", "freqDroop"],
        "{shown:?}"
    );
    assert_eq!(
        form.spec_payload(),
        Some(json!({
            "controlType": "FreqDroop",
            "isDefault": true,
            "controlId": "DER-1",
            "freqDroop": {"priority": 1, "overFreq": 50.2, "underFreq": 49.8,
                "overDroop": 5, "underDroop": 5, "responseTime": 1},
        }))
    );
    assert!(form.clone().submit().is_some(), "the request is valid");
    // Another type swaps the object; an emptied object is required, not left out.
    assert!(form.choose("controlType", "VoltVar"));
    let shown: Vec<&str> = form
        .fields
        .iter()
        .filter(|f| !f.is_hidden())
        .map(|f| f.label)
        .collect();
    assert_eq!(shown[3..], ["curve"], "{shown:?}");
    let payload = form.spec_payload().expect("payload");
    assert!(payload.get("curve").is_some() && payload.get("freqDroop").is_none());
    let curve = form
        .fields
        .iter()
        .position(|f| f.label == "curve")
        .expect("curve");
    let mut emptied = form.clone();
    emptied.focus = curve;
    emptied.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(emptied.submit().is_none());
    assert_eq!(emptied.fields[curve].error.as_deref(), Some("required"));
    assert!(form.choose("controlType", "FreqDroop"));
    app.mode = Mode::Form(Box::new(form));
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).expect("terminal");
    terminal.draw(|f| crate::ui::draw(f, &app)).expect("draw");
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    for label in ["controlType", "isDefault", "controlId", "freqDroop"] {
        assert!(screen.contains(label), "{label} is cut off");
    }
    assert!(!screen.contains("fixedVar"), "other objects are hidden");
}

/// `StatusNotification` needs the EVSE and the connector (F06.FR.12): prefilled and required.
/// Any other message covers the whole station unless an EVSE is typed in.
#[test]
fn trigger_message_prefills_the_evse_only_for_status_notification() {
    let mut app = station201();
    let mut form = open(&mut app, "TriggerMessage");
    let shown = |form: &Form| -> Vec<&str> {
        form.fields
            .iter()
            .filter(|f| !f.is_hidden())
            .map(|f| f.label)
            .collect()
    };
    assert_eq!(shown(&form), ["requestedMessage", "EVSE", "connector"]);
    assert_eq!(
        form.spec_payload(),
        Some(json!({"requestedMessage": "StatusNotification",
            "evse": {"id": 1, "connectorId": 1}}))
    );
    assert!(form.choose("requestedMessage", "TransactionEvent"));
    assert_eq!(
        shown(&form),
        [
            "requestedMessage",
            "EVSE (optional)",
            "connector (optional)"
        ]
    );
    assert_eq!(
        form.spec_payload(),
        Some(json!({"requestedMessage": "TransactionEvent"}))
    );
    assert_eq!(
        sent(&mut form.clone()).1,
        json!({"requestedMessage": "TransactionEvent"})
    );
    set(&mut form, "evse.id", "2");
    assert_eq!(
        sent(&mut form.clone()).1,
        json!({"requestedMessage": "TransactionEvent", "evse": {"id": 2}})
    );
    // Back to StatusNotification: its own EVSE and connector, still prefilled.
    assert!(form.choose("requestedMessage", "StatusNotification"));
    assert_eq!(
        sent(&mut form).1,
        json!({"requestedMessage": "StatusNotification", "evse": {"id": 1, "connectorId": 1}})
    );
}

/// Runs the 2.1 table entry `name` and returns the form it opens.
fn open_21(app: &mut App, name: &str) -> Form {
    let index = table21()
        .csms_actions
        .iter()
        .position(|spec| spec.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the table"));
    let mut fx = Vec::new();
    app.mode = Mode::Normal;
    app.run_action(ActionId::Call(index), &mut fx);
    match std::mem::replace(&mut app.mode, Mode::Normal) {
        Mode::Form(form) => *form,
        _ => panic!("{name} opened no form: {:?}", app.notice),
    }
}

/// Every hint of every form of both tables is shown whole at 80x24 when its field has the
/// focus, wrapped over up to three lines.
#[test]
fn hints_are_shown_whole_at_80x24() {
    // The text of the screen without spaces and borders: a wrapped hint reads on.
    let squeeze = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect()
    };
    for (mut app, table) in [(station201(), table201()), (station21(), table21())] {
        for (index, spec) in table.csms_actions.iter().enumerate() {
            let mut fx = Vec::new();
            app.mode = Mode::Normal;
            app.run_action(ActionId::Call(index), &mut fx);
            // An action without input is sent at once: no form, no hints.
            let Mode::Form(form) = std::mem::replace(&mut app.mode, Mode::Normal) else {
                continue;
            };
            for (i, field) in form.fields.iter().enumerate() {
                if field.hint.is_empty() || field.is_hidden() {
                    continue;
                }
                let mut shown = form.clone();
                shown.focus = i;
                app.mode = Mode::Form(shown);
                let screen = crate::ui::tests::render(&app, 80, 24);
                assert!(
                    squeeze(&screen).contains(&squeeze(field.hint)),
                    "{}: hint of {:?} is cut:\n{screen}",
                    spec.name,
                    field.label
                );
            }
        }
    }
}

// ---- forms of the actions new in OCPP 2.1 -------------------------------------------------

/// Input for the 2.1 forms whose required fields have no default, by field name.
fn typed_input_21(action: &str) -> Vec<(&'static str, &'static str)> {
    match action {
        "AFRRSignal" => vec![("signal", "-5")],
        "AdjustPeriodicEventStream" => vec![("id", "1"), ("params.interval", "30")],
        "RequestBatterySwap" => vec![("idToken.idToken", "TAG1")],
        "SetDERControl" => vec![(
            "freqDroop",
            r#"{"priority":1,"overFreq":50.5,"underFreq":49.5,"overDroop":5,"underDroop":5,"responseTime":1}"#,
        )],
        "UpdateDynamicSchedule" => {
            vec![("chargingProfileId", "1"), ("scheduleUpdate.limit", "16.5")]
        }
        _ => Vec::new(),
    }
}

#[test]
fn every_2_1_only_form_builds_a_schema_valid_request() {
    let schemas = SchemaRegistry::for_protocol(Protocol::V21).expect("2.1 schemas");
    let mut app = station21();
    let mut forms = 0;
    for spec in table21().csms_actions {
        if registry::csms_action(V201, spec.name).is_some() || spec.fields.is_empty() {
            continue;
        }
        forms += 1;
        let mut form = open_21(&mut app, spec.name);
        for (name, text) in typed_input_21(spec.name) {
            set(&mut form, name, text);
        }
        let (action, payload) = sent(&mut form);
        assert_eq!(action, spec.name);
        assert!(
            schemas.validate_request(spec.name, &payload).is_ok(),
            "{}: {payload}",
            spec.name
        );
    }
    assert_eq!(forms, 14);
}

#[test]
fn a_boolean_field_sends_a_json_boolean_and_an_optional_one_can_be_left_out() {
    let mut app = station21();
    let mut form = open_21(&mut app, "UsePriorityCharging");
    let (_, payload) = sent(&mut form.clone());
    assert_eq!(payload, json!({"transactionId": TX_ID, "activate": true}));
    let activate = form
        .fields
        .iter()
        .position(|f| f.label == "activate")
        .unwrap();
    assert_eq!(form.fields[activate].options, ["true", "false"]);
    form.fields[activate].option = 1;
    let (_, payload) = sent(&mut form);
    assert_eq!(payload["activate"], false);

    let mut form = open_21(&mut app, "GetDERControl");
    let (_, payload) = sent(&mut form.clone());
    assert!(payload.get("isDefault").is_none(), "{payload}");
    let is_default = form
        .fields
        .iter()
        .position(|f| f.label == "isDefault (optional)")
        .unwrap();
    assert_eq!(form.fields[is_default].options, ["(any)", "true", "false"]);
    form.fields[is_default].option = 1;
    let (_, payload) = sent(&mut form);
    assert_eq!(payload["isDefault"], true);
}

#[test]
fn afrr_signal_accepts_only_signed_32_bit_integers() {
    let mut app = station21();
    let mut form = open_21(&mut app, "AFRRSignal");
    for signal in [i32::MIN, -5, 0, i32::MAX] {
        set(&mut form, "signal", &signal.to_string());
        let (_, payload) = sent(&mut form);
        assert_eq!(payload["signal"], signal);
    }
    for bad in ["-2147483649", "2147483648", "-1.2", "null", ""] {
        set(&mut form, "signal", bad);
        assert!(form.submit().is_none(), "{bad:?}");
        assert!(form.fields[1].error.is_some(), "{bad:?}");
    }
}

#[test]
fn the_2_1_forms_start_with_a_valid_signal_time_and_tariff() {
    let mut app = station21();
    let form = open_21(&mut app, "AFRRSignal");
    let time = form.fields[0].input.text();
    assert!(chrono::DateTime::parse_from_rfc3339(time).is_ok(), "{time}");
    let mut form = open_21(&mut app, "SetDefaultTariff");
    let (_, payload) = sent(&mut form);
    assert_eq!(payload["evseId"], 0);
    assert_eq!(payload["tariff"]["currency"], "EUR");
}

#[test]
fn get_event_streams_is_sent_without_a_form() {
    let mut app = station21();
    let index = table21()
        .csms_actions
        .iter()
        .position(|s| s.name == "GetPeriodicEventStream")
        .unwrap();
    let mut fx = Vec::new();
    app.run_action(ActionId::Call(index), &mut fx);
    assert!(matches!(app.mode, Mode::Normal));
    let [Effect::Send { command, .. }] = <[Effect; 1]>::try_from(fx).expect("one Send") else {
        panic!("not a Send");
    };
    assert_eq!(
        command,
        Command::Raw {
            action: "GetPeriodicEventStream".into(),
            payload: json!({})
        }
    );
}

#[test]
fn transaction_actions_of_2_1_need_a_running_transaction() {
    let idle = station_with(V21, Vec::new());
    for name in [
        "ChangeTransactionTariff",
        "NotifyAllowedEnergyTransfer",
        "UsePriorityCharging",
    ] {
        let index = table21()
            .csms_actions
            .iter()
            .position(|s| s.name == name)
            .unwrap();
        assert_eq!(
            idle.reason_for(ActionId::Call(index)).as_deref(),
            Some("no active transaction"),
            "{name}"
        );
    }
}
