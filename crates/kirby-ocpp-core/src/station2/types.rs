//! Small types shared by the OCPP 2.0.1 station modules.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use super::actor::Station2Actor;
use super::command::Outcome2;
use crate::error::{CallError, StationError};
use crate::ocpp::v2::types::{AdditionalInfo, IdToken, IdTokenType};

/// Transaction id of OCPP 2.0.1: 1 to 36 characters, a hyphenated v4 UUID when the station
/// generates it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TxId2(pub String);

/// An identification token as the station tracks it: the value, its type and the
/// `additionalInfo` it arrived with (OCPP 2.1 `DirectPayment` tokens carry card details there).
///
/// Two tokens are the same token when value and type match; `additional_info` does not take
/// part in equality or hashing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdTokenRef {
    pub id_token: String,
    pub kind: IdTokenType,
    /// Sent with the token in `Authorize` and `TransactionEvent`. Older state files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_info: Vec<AdditionalInfo>,
}

impl IdTokenRef {
    /// A token without `additionalInfo`.
    pub fn new(id_token: impl Into<String>, kind: IdTokenType) -> Self {
        Self {
            id_token: id_token.into(),
            kind,
            additional_info: Vec::new(),
        }
    }

    /// The token as it goes on the wire.
    pub(super) fn to_wire(&self) -> IdToken {
        IdToken {
            additional_info: (!self.additional_info.is_empty())
                .then(|| self.additional_info.clone()),
            id_token: self.id_token.clone(),
            kind: self.kind.clone(),
            custom_data: None,
        }
    }

    /// The token of a wire `IdToken`, keeping its `additionalInfo`.
    pub(super) fn from_wire(token: IdToken) -> Self {
        Self {
            id_token: token.id_token,
            kind: token.kind,
            additional_info: token.additional_info.unwrap_or_default(),
        }
    }
}

impl PartialEq for IdTokenRef {
    fn eq(&self, other: &Self) -> bool {
        self.id_token == other.id_token && self.kind == other.kind
    }
}

impl Eq for IdTokenRef {}

impl std::hash::Hash for IdTokenRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id_token.hash(state);
        self.kind.hash(state);
    }
}

/// A condition of `TxStartPoint` / `TxStopPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StartStopPoint {
    Authorized,
    EvConnected,
    PowerPathClosed,
    EnergyTransfer,
    /// The parking bay detector sees an EV (E01.FR.01, E06.FR.01).
    ParkingBayOccupancy,
    /// The meter returned a signed reading (E01.FR.04). Start only.
    DataSigned,
}

/// Why a message is being sent; decides whether the registration gate lets it through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin2 {
    /// Spontaneous or user-initiated.
    Station,
    /// Asked for by the CSMS (`TriggerMessage`, `GetBaseReport`, `GetReport`).
    Triggered,
    /// `SendRaw`: no gating, no retries.
    Raw,
}

/// Runs once, inside the actor, when a CALL has been answered or failed.
pub type Continuation2 = Box<dyn FnOnce(&mut Station2Actor, Result<Value, CallError>) + Send>;

/// Answer channel of a command.
pub type Reply2 = oneshot::Sender<Result<Outcome2, StationError>>;

/// The `DeviceDataCtrlr` item limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemsPer {
    GetReport,
    GetVariables,
    SetVariables,
}

/// A device-model variable whose value is computed from the live station state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiveVar {
    StationAvailability,
    EvseAvailability(u32),
    ConnectorAvailability(u32, u32),
    LockProblem(u32),
    DateTime,
    EvsePower(u32),
    CertificateEntries,
    LocalListEntries,
    SmartChargingEntries,
    TariffProblem,
    /// `OCPPCommCtrlr.ActiveNetworkProfile`.
    ActiveNetworkProfile,
    /// A `ConnectedEV` variable of an EVSE (ISO 15118).
    ConnectedEv(u32, super::iso15118::ConnectedEvVar),
    /// OCPP 2.1 `BatteryCartridge` of an EVSE (a battery slot).
    BatteryCartridge(super::battery_swap::CartridgeVar, u32),
}
