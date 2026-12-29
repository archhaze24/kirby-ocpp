//! Tabs and the action catalogue of the OCPP 2.x UI.

use kirby_ocpp_core::scenario::Scenario;
use kirby_ocpp_core::station2::Snapshot2;
use kirby_ocpp_core::ws::ConnectionState;

use crate::palette::PaletteRow;

/// The tabs, in key order (`1` to `6`). There is no Maintenance tab: its 1.6 actions have no
/// 2.x counterpart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab2 {
    Station,
    Evse,
    Transaction,
    Data,
    Logs,
    Scenarios,
}

impl Tab2 {
    pub const ALL: [Self; 6] = [
        Self::Station,
        Self::Evse,
        Self::Transaction,
        Self::Data,
        Self::Logs,
        Self::Scenarios,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Station => "Station",
            Self::Evse => "EVSE",
            Self::Transaction => "Transaction",
            Self::Data => "Data",
            Self::Logs => "Logs",
            Self::Scenarios => "Scenarios",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL[i % Self::ALL.len()]
    }

    pub fn next(self) -> Self {
        Self::from_index(self.index() + 1)
    }

    pub fn prev(self) -> Self {
        Self::from_index(self.index() + Self::ALL.len() - 1)
    }
}

/// Every action of the 2.x UI. Actions without a 2.x meaning (connector status, rules,
/// configuration keys, local list, profiles, the certificate browser, diagnostics, firmware)
/// have no id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionId2 {
    // Station
    Boot,
    Heartbeat,
    Reconnect,
    Disconnect,
    Connect,
    Power,
    /// The device-model browser.
    DeviceModel,
    SecurityEvent,
    /// The commands waiting for the CSMS.
    PendingCalls,
    /// The fleet load popup; offered in a fleet only (see [`fleet_load_def2`]).
    FleetLoad,
    // EVSE
    PlugToggle,
    EvReadyToggle,
    RemoveCable,
    PlugLoose,
    /// An EV drives into or out of the parking bay.
    ParkToggle,
    FaultToggle,
    StatusNotification,
    ExternalLimit,
    ClearExternalLimit,
    // Transaction
    Authorize,
    /// Present a token at an EVSE (the outcome depends on the transaction start point).
    PresentToken,
    /// Present a master pass to choose which transactions to stop.
    MasterPass,
    StopTransaction,
    Meter120,
    MeterCustom,
    ChargingState,
    /// A station-side transaction limit (2.1).
    TransactionLimit,
    /// Priority charging on or off (2.1).
    PriorityCharging,
    // Data
    DataTransfer,
    VendorPing,
    RawCall,
    // Certificates, DER, event streams, payment and dynamic limits; their forms are in
    // `feature_forms.rs`, the 2.1-only ones are listed by [`is_v21_only`].
    /// Station: a key pair, a CSR and `SignCertificate`.
    RequestCertificate,
    /// Station: `GetCertificateStatus` for the V2G chain (OCSP).
    CertificateStatus,
    /// Station: `Get15118EVCertificate` for an EV contract certificate.
    EvCertificate,
    /// Station: `NotifyDERAlarm` for a simulated grid event (2.1).
    DerAlarm,
    /// EVSE: a Dynamic limit of the external system (2.1).
    UpdateExternalLimit,
    /// Transaction: the driver pays at the payment terminal (2.1).
    PayByCard,
    /// Transaction: `VatNumberValidation` (2.1).
    ValidateVatNumber,
    /// Transaction: the URL of the dynamic QR code (2.1).
    WebPaymentUrl,
    /// Data: a hardwired monitor with a periodic event stream (2.1).
    OpenEventStream,
    /// Data: flush and close a periodic event stream (2.1).
    CloseEventStream,
    // Battery swap and ISO 15118 charging needs; their forms are in `ev_forms.rs`.
    /// EVSE: the operator puts a battery into an empty slot (2.1 battery swap).
    BatteryIn,
    /// EVSE: the operator takes the battery out of a slot (2.1 battery swap).
    BatteryOut,
    /// EVSE: a driver swaps batteries (2.1 battery swap).
    BatterySwap,
    /// Transaction: the ISO 15118 EV sends its charging needs again.
    EvChargingNeeds,
    // Logs
    LogCopySelected,
    LogCopyVisible,
    LogFilter,
    LogSearch,
    LogPause,
    LogBottom,
    LogExport,
    LogClear,
    // Scenarios
    RunScenario(usize),
    LoadScenario,
    CancelScenario,
}

/// One entry of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionDef2 {
    pub id: ActionId2,
    pub tab: Tab2,
    /// Accelerator, active only while `tab` is the current tab.
    pub key: Option<char>,
    pub label: String,
    pub desc: String,
}

/// The palette entry of the fleet load popup, added to the catalogue of each station of a fleet.
#[must_use]
pub fn fleet_load_def2() -> ActionDef2 {
    ActionDef2 {
        id: ActionId2::FleetLoad,
        tab: Tab2::Station,
        // `Alt-l` opens it from every tab.
        key: None,
        label: "Fleet load statistics".to_owned(),
        desc: "Show CALL counts, round trips, errors and reconnects of the whole fleet, per station and per action (key Alt-l).".to_owned(),
    }
}

/// Accelerators of the first built-in scenarios; the rest are reached with the arrow keys or
/// the palette.
const SCENARIO_KEYS: [char; 4] = ['o', 'w', 's', 'i'];

fn def(id: ActionId2, tab: Tab2, key: char, label: &str, desc: &str) -> ActionDef2 {
    ActionDef2 {
        id,
        tab,
        key: Some(key),
        label: label.to_owned(),
        desc: desc.to_owned(),
    }
}

/// The catalogue for the given scenarios (one entry per scenario on the Scenarios tab).
///
/// Letters keep their 1.6 meaning when the action is the same. Nothing is listed that has no
/// OCPP 2.0.1 counterpart: connector status is derived from the EVSE state, rules name 1.6
/// actions, configuration keys are the device model, the local list and charging profiles
/// have no browser, and diagnostics and firmware are not part of the emulated station. The
/// certificates have actions but no browser. A 2.0.1 station drops the 2.1-only entries
/// (see [`is_v21_only`]).
#[must_use]
pub fn catalog2(scenarios: &[Scenario]) -> Vec<ActionDef2> {
    use ActionId2 as A;
    use Tab2 as T;
    let mut v = vec![
        def(
            A::Boot,
            T::Station,
            'b',
            "Send BootNotification",
            "Send BootNotification.",
        ),
        def(
            A::Heartbeat,
            T::Station,
            'h',
            "Send Heartbeat",
            "Send Heartbeat.",
        ),
        def(
            A::Reconnect,
            T::Station,
            'r',
            "Reconnect",
            "Close the connection and open it again.",
        ),
        def(
            A::Disconnect,
            T::Station,
            'x',
            "Disconnect",
            "Close the connection; no automatic reconnect.",
        ),
        def(
            A::Connect,
            T::Station,
            'c',
            "Connect",
            "Open the connection to the CSMS.",
        ),
        def(
            A::Power,
            T::Station,
            'P',
            "Station power...",
            "Simulate a power loss or turn the station back on. The controller stays available.",
        ),
        def(
            A::DeviceModel,
            T::Station,
            'K',
            "Edit device model...",
            "Browse the station-level variables of the device model and edit a ReadWrite one (like SetVariables, locally).",
        ),
        def(
            A::SecurityEvent,
            T::Station,
            'S',
            "Security event...",
            "Report a security event (SecurityEventNotification): pick a type or type your own, and an optional techInfo.",
        ),
        ActionDef2 {
            id: A::PendingCalls,
            tab: T::Station,
            // `W` works on every tab (it is in `RESERVED_KEYS`), so it is not a tab accelerator.
            key: None,
            label: "Show pending calls...".to_owned(),
            desc: "List the commands waiting for the CSMS (key W); OCPP 2.0.1 commands cannot be cancelled."
                .to_owned(),
        },
        def(
            A::PlugToggle,
            T::Evse,
            'p',
            "Plug / unplug",
            "Simulate the EV being plugged in or unplugged at the selected EVSE.",
        ),
        def(
            A::EvReadyToggle,
            T::Evse,
            'v',
            "Toggle EV readiness",
            "Make the EV accept or refuse power now or when plugged in. Unplugging resets it.",
        ),
        def(
            A::RemoveCable,
            T::Evse,
            'r',
            "Remove cable",
            "Pull the unlocked plug out of the station socket.",
        ),
        def(
            A::PlugLoose,
            T::Evse,
            'g',
            "Insert loose plug",
            "Connect the EV with a plug that cannot lock. Present a token to test the lock failure.",
        ),
        def(
            A::ParkToggle,
            T::Evse,
            'b',
            "Park / leave the bay",
            "Simulate an EV driving into or out of the parking bay of the selected EVSE; with TxStartPoint or TxStopPoint ParkingBayOccupancy this starts or ends the transaction.",
        ),
        def(
            A::FaultToggle,
            T::Evse,
            'f',
            "Inject or clear fault",
            "Inject a fault on every connector of the selected EVSE, or clear it.",
        ),
        def(
            A::StatusNotification,
            T::Evse,
            'n',
            "Send StatusNotification",
            "Re-send the current connector status of the selected EVSE.",
        ),
        def(
            A::ExternalLimit,
            T::Evse,
            'l',
            "Set external limit...",
            "Apply a limit of an external system to an EVSE or the whole station, in A or W; the CSMS is notified.",
        ),
        def(
            A::ClearExternalLimit,
            T::Evse,
            'L',
            "Clear external limit...",
            "Release the external limit of an EVSE or the whole station; the CSMS is notified.",
        ),
        def(
            A::Authorize,
            T::Transaction,
            'a',
            "Authorize token...",
            "Send Authorize for an idToken.",
        ),
        def(
            A::PresentToken,
            T::Transaction,
            't',
            "Present token...",
            "Present an idToken at an EVSE; whether a transaction starts depends on TxStartPoint.",
        ),
        def(
            A::MasterPass,
            T::Transaction,
            'M',
            "Master pass...",
            "Choose a transaction or stop all displayed transactions. Set AuthCtrlr.MasterPassGroupId first.",
        ),
        def(
            A::StopTransaction,
            T::Transaction,
            'e',
            "Stop transaction...",
            "Stop the transaction of the selected EVSE with a reason.",
        ),
        def(
            A::Meter120,
            T::Transaction,
            'm',
            "Send meter +120 Wh",
            "Advance the meter of the selected EVSE by 120 Wh and send a sample.",
        ),
        def(
            A::MeterCustom,
            T::Transaction,
            'c',
            "Send custom meter values...",
            "Advance the meter by a chosen Wh delta, with or without a sample.",
        ),
        def(
            A::ChargingState,
            T::Transaction,
            'g',
            "Charging state...",
            "Pick the charging state of the transaction (ChargingStateEnumType).",
        ),
        def(
            A::TransactionLimit,
            T::Transaction,
            'i',
            "Transaction limit...",
            "Set a station-side transaction limit (2.1): energy in kWh, time in seconds, cost; empty fields stay unset. A value above the CSMS limit is refused.",
        ),
        def(
            A::PriorityCharging,
            T::Transaction,
            'P',
            "Priority charging",
            "Turn priority charging on or off for the selected EVSE (2.1); needs a PriorityCharging profile to turn on.",
        ),
        def(
            A::DataTransfer,
            T::Data,
            'd',
            "Send DataTransfer...",
            "Send a DataTransfer (vendor, message id, data as any JSON value).",
        ),
        def(
            A::VendorPing,
            T::Data,
            'v',
            "Send vendor ping",
            "Send a DataTransfer with only the vendor id of the station.",
        ),
        def(
            A::RawCall,
            T::Data,
            'r',
            "Send raw CALL...",
            "Compose any station-to-CSMS CALL, validated against the OCPP 2.0.1 schema.",
        ),
        def(
            A::RequestCertificate,
            T::Station,
            'C',
            "Request certificate...",
            "Make a key pair and a CSR and send SignCertificate: the charging station certificate, the V2G certificate (needs ISO15118Ctrlr.SeccId) or one for both.",
        ),
        def(
            A::CertificateStatus,
            T::Station,
            'O',
            "Check certificate status (OCSP)",
            "Send GetCertificateStatus for each certificate of the V2G chain that names an OCSP responder; shows the last answer.",
        ),
        def(
            A::EvCertificate,
            T::Station,
            'E',
            "EV contract certificate...",
            "Send Get15118EVCertificate with an EXI request of the EV (install or update a contract certificate); shows the answer.",
        ),
        def(
            A::DerAlarm,
            T::Station,
            'A',
            "DER alarm...",
            "Report a simulated grid event for an active DER control, or its end (NotifyDERAlarm, 2.1).",
        ),
        def(
            A::UpdateExternalLimit,
            T::Evse,
            'u',
            "Update external limit...",
            "Update a Dynamic limit of the external system on an EVSE or the whole station (2.1); a significant change notifies the CSMS.",
        ),
        def(
            A::PayByCard,
            T::Transaction,
            // `p` plugs in on the EVSE tab and starts the flow the help of this tab describes.
            'y',
            "Pay by card...",
            "The driver pays at the payment terminal (2.1): the card becomes a DirectPayment token and acts as a presented token.",
        ),
        def(
            A::ValidateVatNumber,
            T::Transaction,
            'V',
            "Validate VAT number...",
            "Send VatNumberValidation (2.1); an accepted number goes on the settlement of the card payment.",
        ),
        def(
            A::WebPaymentUrl,
            T::Transaction,
            'u',
            "Web payment URL...",
            "Build the URL of the dynamic QR code of an EVSE (2.1), with optional limits; c copies it.",
        ),
        def(
            A::OpenEventStream,
            T::Data,
            'o',
            "Open event stream...",
            "Monitor a device-model variable and stream its values with NotifyPeriodicEventStream (2.1).",
        ),
        def(
            A::CloseEventStream,
            T::Data,
            'O',
            "Close event stream...",
            "Send the buffered values of a periodic event stream, then ClosePeriodicEventStream (2.1).",
        ),
        def(
            A::BatteryIn,
            T::Evse,
            'i',
            "Battery in...",
            "Put a battery into an empty slot (2.1 battery swap): serial number, SoC, SoH; it charges in a transaction of its own.",
        ),
        def(
            A::BatteryOut,
            T::Evse,
            'o',
            "Battery out...",
            "Take the battery out of a slot (2.1 battery swap); its transaction ends.",
        ),
        def(
            A::BatterySwap,
            T::Evse,
            's',
            "Battery swap...",
            "A driver swaps batteries (2.1): authorizes with an idToken, returns a battery and takes a charged one.",
        ),
        def(
            A::EvChargingNeeds,
            T::Transaction,
            'n',
            "EV charging needs...",
            "The ISO 15118 EV announces a new departure time or target SoC and sends NotifyEVChargingNeeds again.",
        ),
        def(
            A::LogCopySelected,
            T::Logs,
            'y',
            "Copy selected row",
            "Copy the selected log row as pretty JSON.",
        ),
        def(
            A::LogCopyVisible,
            T::Logs,
            'Y',
            "Copy visible log",
            "Copy every row that passes the filter and search.",
        ),
        def(
            A::LogFilter,
            T::Logs,
            'f',
            "Cycle log filter",
            "all / calls / errors / station / csms.",
        ),
        def(
            A::LogSearch,
            T::Logs,
            's',
            "Search log...",
            "Filter rows by text (action, summary, payload).",
        ),
        def(
            A::LogPause,
            T::Logs,
            'p',
            "Pause or follow log",
            "Stop or resume following the newest row.",
        ),
        def(
            A::LogBottom,
            T::Logs,
            'G',
            "Jump to newest row",
            "Select the newest row and follow.",
        ),
        def(
            A::LogExport,
            T::Logs,
            'e',
            "Export log...",
            "Write the whole log to a JSONL file.",
        ),
        def(
            A::LogClear,
            T::Logs,
            'c',
            "Clear log...",
            "Remove every log row (asks first).",
        ),
    ];
    for (i, s) in scenarios.iter().enumerate() {
        v.push(ActionDef2 {
            id: A::RunScenario(i),
            tab: T::Scenarios,
            key: SCENARIO_KEYS.get(i).copied(),
            label: format!("Run: {}", s.name),
            desc: s.description.clone(),
        });
    }
    v.push(def(
        A::LoadScenario,
        T::Scenarios,
        'l',
        "Run scenario file...",
        "Run a scenario TOML file.",
    ));
    v.push(def(
        A::CancelScenario,
        T::Scenarios,
        'x',
        "Cancel scenario",
        "Stop the running scenario.",
    ));
    v
}

/// Whether `id` exists only on an OCPP 2.1 station; a 2.0.1 station has no catalogue entry
/// for it, so its key and the palette do nothing.
#[must_use]
pub fn is_v21_only(id: ActionId2) -> bool {
    use ActionId2 as A;
    matches!(
        id,
        A::Power
            | A::TransactionLimit
            | A::PriorityCharging
            | A::DerAlarm
            | A::UpdateExternalLimit
            | A::PayByCard
            | A::ValidateVatNumber
            | A::WebPaymentUrl
            | A::OpenEventStream
            | A::CloseEventStream
            | A::BatteryIn
            | A::BatteryOut
            | A::BatterySwap
    )
}

/// Why the battery swap actions are dimmed while the mode is off.
pub(super) const SWAP_OFF: &str = "battery swap is off (BatterySwapCtrlr.Enabled)";

/// Why plug / unplug is dimmed on a battery swap station: the engine refuses cables there.
pub(super) const SWAP_ON: &str =
    "battery swap is on: the slots take batteries (i puts one in, o takes it out)";

/// Why a battery swap action cannot run: the mode is off, or no slot to act on.
fn swap_reason(id: ActionId2, snap: &Snapshot2) -> Option<String> {
    let mode = &snap.battery_swap;
    if !mode.enabled {
        return Some(SWAP_OFF.to_owned());
    }
    match id {
        ActionId2::BatteryIn if super::ev_forms::empty_slots(snap).is_empty() => {
            Some(super::ev_forms::NO_EMPTY_SLOT.to_owned())
        }
        ActionId2::BatteryOut if mode.batteries.is_empty() => {
            Some("no slot has a battery".to_owned())
        }
        _ => None,
    }
}

/// Why `EvChargingNeeds` cannot run on an EVSE with a transaction: no EV is plugged in, the
/// EV does not speak ISO 15118 or the station does not take part. Once needs went out
/// (`ev_needs_status`) the EV takes part; the engine names a missing token itself.
fn needs_reason(cx: &Context2<'_>) -> Option<String> {
    let snap = cx.snapshot;
    let evse = snap.evse(cx.evse)?;
    // A transaction started by a token before the cable has no EV to speak for it yet.
    if !evse.connectors.iter().any(|c| c.ev_connected) {
        return Some(format!("no EV plugged in at EVSE {}", cx.evse));
    }
    if evse.ev_needs_status.is_some() {
        return None;
    }
    if !cx.ev_iso15118 {
        return Some("the EV does not speak ISO 15118 (--ev-iso15118)".to_owned());
    }
    let enabled = snap
        .variables
        .iter()
        .find(|v| v.component == "ISO15118Ctrlr" && v.variable == "Enabled" && v.instance.is_none())
        .and_then(|v| v.value.as_deref());
    enabled
        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
        .then(|| "ISO15118Ctrlr.Enabled is off".to_owned())
}

/// Why pay by card is dimmed while the payment terminal is off.
const PAYMENT_OFF: &str = "press 1 then K or use SetVariables to set PaymentCtrlr.Enabled to true";

/// Why a card payment cannot run: `PaymentCtrlr.Enabled` is not `true`. A snapshot without
/// the variable leaves the decision to the station.
fn payment_reason(snap: &Snapshot2) -> Option<String> {
    let enabled = snap.variables.iter().find(|v| {
        v.component == "PaymentCtrlr" && v.variable == "Enabled" && v.instance.is_none()
    })?;
    (enabled.value.as_deref() != Some("true")).then(|| PAYMENT_OFF.to_owned())
}

/// Why a DER alarm or an event stream close cannot run: nothing in the snapshot to act on.
fn feature_reason(id: ActionId2, snap: &Snapshot2) -> Option<String> {
    match id {
        ActionId2::DerAlarm
            if !snap.der_controls.iter().any(|c| c.active) && snap.der_alarm.is_none() =>
        {
            Some("no DER control is active".to_owned())
        }
        ActionId2::CloseEventStream if snap.event_streams.is_empty() => {
            Some("no event stream is open".to_owned())
        }
        _ => None,
    }
}

/// The palette rows of a catalogue; palette results index into the catalogue.
pub(super) fn palette_rows(catalog: &[ActionDef2]) -> Vec<PaletteRow<'_>> {
    catalog
        .iter()
        .map(|a| PaletteRow {
            label: &a.label,
            desc: &a.desc,
            tab: a.tab.title(),
            group: palette_group2(a.id),
        })
        .collect()
}

/// The task group of an action in the unfiltered palette (see `PaletteRow::group`).
fn palette_group2(id: ActionId2) -> u8 {
    use ActionId2 as A;
    match id {
        A::Connect | A::Disconnect | A::Reconnect | A::Power => 0,
        A::PlugToggle | A::EvReadyToggle | A::RemoveCable | A::PlugLoose | A::ParkToggle => 1,
        A::Authorize
        | A::PresentToken
        | A::MasterPass
        | A::StopTransaction
        | A::Meter120
        | A::MeterCustom
        | A::ChargingState => 2,
        A::Boot | A::Heartbeat | A::StatusNotification | A::DataTransfer | A::VendorPing => 3,
        A::FaultToggle => 4,
        A::RunScenario(_) | A::LoadScenario | A::CancelScenario => 5,
        _ => 6,
    }
}

/// What the actions need to know to say whether they can run.
#[derive(Debug)]
pub(super) struct Context2<'a> {
    pub snapshot: &'a Snapshot2,
    /// The selected EVSE (0 when the station has none).
    pub evse: u32,
    pub scenario_running: bool,
    pub log_has_selection: bool,
    pub log_visible: usize,
    /// The simulated EV speaks ISO 15118 (`--ev-iso15118`).
    pub ev_iso15118: bool,
}

/// Why `id` cannot run right now; `None` when it can.
pub(super) fn disabled_reason2(id: ActionId2, cx: &Context2<'_>) -> Option<String> {
    use ActionId2 as A;
    let snap = cx.snapshot;
    if snap.powered_off
        && !matches!(
            id,
            A::Power
                | A::PendingCalls
                | A::LogCopySelected
                | A::LogCopyVisible
                | A::CancelScenario
                | A::FleetLoad
                | A::DeviceModel
                | A::LogFilter
                | A::LogSearch
                | A::LogPause
                | A::LogBottom
                | A::LogExport
                | A::LogClear
        )
    {
        return Some("station power is off. Press P on the Station tab to restart".to_owned());
    }
    let evse = snap.evse(cx.evse);
    let need_conn = || {
        (snap.connection != ConnectionState::Connected)
            .then(|| "not connected to the CSMS".to_owned())
    };
    let need_evse = || evse.is_none().then(|| "no EVSE selected".to_owned());
    let need_tx = || {
        if evse.is_some_and(|e| e.transaction.is_some()) {
            None
        } else {
            Some(format!("no transaction on EVSE {}", cx.evse))
        }
    };
    match id {
        A::Boot
        | A::Heartbeat
        | A::SecurityEvent
        | A::Authorize
        | A::DataTransfer
        | A::VendorPing
        | A::RawCall => need_conn(),
        A::StatusNotification => need_conn().or_else(need_evse),
        A::Connect => match snap.connection {
            ConnectionState::Connected => Some("already connected".to_owned()),
            ConnectionState::Connecting => Some("connection attempt in progress".to_owned()),
            _ => None,
        },
        A::Disconnect => (snap.connection == ConnectionState::Disconnected)
            .then(|| "already disconnected".to_owned()),
        // A battery swap station refuses cables: its slots take batteries.
        A::PlugToggle | A::EvReadyToggle => {
            need_evse().or_else(|| snap.battery_swap.enabled.then(|| SWAP_ON.to_owned()))
        }
        A::RemoveCable | A::PlugLoose => {
            use kirby_ocpp_core::station2::SocketCable;
            let cable = evse
                .and_then(|e| e.connectors.first())
                .and_then(|c| c.socket_cable);
            match (id, cable) {
                _ if snap.battery_swap.enabled => Some(SWAP_ON.to_owned()),
                (_, None) => Some("requires --detachable-cable".to_owned()),
                (A::RemoveCable, Some(SocketCable::Locked)) => {
                    Some("the cable is locked".to_owned())
                }
                (A::RemoveCable, Some(SocketCable::Empty)) => {
                    Some("the socket is empty".to_owned())
                }
                (A::PlugLoose, Some(SocketCable::Empty)) => None,
                (A::PlugLoose, _) => Some("remove the cable first".to_owned()),
                _ => None,
            }
        }
        // A token may come before the cable: `TxStartPoint` decides what it starts (E01, E02).
        A::FaultToggle
        | A::ParkToggle
        | A::Meter120
        | A::MeterCustom
        | A::PresentToken
        | A::WebPaymentUrl => need_evse(),
        A::MasterPass if !snap.evses.iter().any(|e| e.transaction.is_some()) => {
            Some("no running transaction to stop".to_owned())
        }
        A::MasterPass => snap
            .variables
            .iter()
            .find(|row| row.component == "AuthCtrlr" && row.variable == "MasterPassGroupId")
            .and_then(|row| {
                row.value
                    .as_deref()
                    .is_none_or(str::is_empty)
                    .then(|| "press 1 then K to set AuthCtrlr.MasterPassGroupId".to_owned())
            }),
        A::PayByCard => need_evse().or_else(|| payment_reason(snap)),
        A::StopTransaction | A::ChargingState | A::PriorityCharging => need_evse().or_else(need_tx),
        A::BatteryIn | A::BatteryOut | A::BatterySwap => swap_reason(id, snap),
        A::EvChargingNeeds => need_evse().or_else(need_tx).or_else(|| needs_reason(cx)),
        A::RequestCertificate
        | A::CertificateStatus
        | A::EvCertificate
        | A::DerAlarm
        | A::ValidateVatNumber
        | A::OpenEventStream
        | A::CloseEventStream => need_conn().or_else(|| feature_reason(id, snap)),
        A::LogCopySelected if !cx.log_has_selection => {
            Some("the log has no selected row".to_owned())
        }
        A::LogCopyVisible if cx.log_visible == 0 => Some("no rows to copy".to_owned()),
        A::RunScenario(_) | A::LoadScenario if cx.scenario_running => {
            Some("a scenario is already running".to_owned())
        }
        A::CancelScenario if !cx.scenario_running => Some("no scenario is running".to_owned()),
        _ => None,
    }
}
