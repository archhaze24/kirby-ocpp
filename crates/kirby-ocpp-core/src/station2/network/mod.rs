//! Network connection profiles (B09, B10; A05 for the security profile rules).
//!
//! # Slots
//!
//! * Three configuration slots, `0..=2` (the `valuesList` of
//!   `OCPPCommCtrlr.NetworkConfigurationPriority`). Slot 0 is the command line (`--url`,
//!   `--tls-*`, the device-model password) until the CSMS writes it; slots 1 and 2 start
//!   empty. `SetNetworkProfile` (both versions) and, on 2.1, the `NetworkConfiguration`
//!   component write them (see `profile.rs` and `variables.rs`).
//! * A written slot keeps its URL without credentials, its security profile, interface,
//!   transport, version, message timeout and identity in the state file, and its Basic Auth
//!   password in the secrets file only.
//!
//! # Connecting (B10)
//!
//! * A connect starts at the first entry of `NetworkConfigurationPriority` after a manual
//!   connect, a reset and a lost link; slots that are not configured are skipped, and an
//!   empty list falls back to slot 0. After `NetworkProfileConnectionAttempts` failed
//!   attempts (at least one) the next entry is tried, and the list is cycled for as long as
//!   the reconnect policy allows (B10.FR.03, FR.08, FR.09).
//! * A connection over a written slot uses its URL, with its identity (2.1) as the last path
//!   segment and the Basic Auth user, and for security profiles 1 and 2 its password, else
//!   `SecurityCtrlr.BasicAuthPassword` (B09.FR.16, FR.18). The station id of the state and
//!   secrets files stays the one of the command line.
//! * A connection over another slot than the one of the accepted registration boots again
//!   (B10.FR.10). `OCPPCommCtrlr.ActiveNetworkProfile` reports the slot of the last
//!   successful connection.
//! * A connection with a higher security profile than the one before removes the entries
//!   with a lower profile from the priority list (A05.FR.06).

mod profile;
mod variables;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub(in crate::station2) use profile::set_network_profile;

use super::actor::Station2Actor;
use crate::config::StationConfig;
use crate::link_driver::redact_url;
use crate::ocpp::Protocol;
use crate::ocpp::v2::MAX_PASSWORD_CHARS;
use crate::ocpp::v2::types::{Component, Variable};
use crate::station::LogLevel;

/// Number of configuration slots.
pub(crate) const SLOTS: u8 = 3;
/// The `valuesList` of `NetworkConfigurationPriority`.
pub(crate) const PRIORITY_VALUES: &str = "0,1,2";
const OCPP_COMM: &str = "OCPPCommCtrlr";
const PRIORITY: &str = "NetworkConfigurationPriority";
/// Longest accepted identity (the schema limit).
const MAX_IDENTITY_CHARS: usize = 48;

/// One written configuration slot, as the state file keeps it. The password is in the
/// secrets file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSlot {
    /// `ocppCsmsUrl`, without credentials.
    pub url: String,
    pub security_profile: u8,
    pub ocpp_interface: String,
    pub ocpp_transport: String,
    pub ocpp_version: String,
    /// Seconds.
    pub message_timeout: i64,
    /// OCPP 2.1: the identity of the station on this slot; `None` uses the station id.
    pub identity: Option<String>,
    /// The Basic Auth user of a `--url` that names another one than the station id (slot 0
    /// written from the command line only); the identity wins. Never the URL path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url_user: Option<String>,
}

impl Default for NetworkSlot {
    fn default() -> Self {
        Self {
            url: String::new(),
            security_profile: 0,
            ocpp_interface: "Wired0".to_owned(),
            ocpp_transport: "JSON".to_owned(),
            ocpp_version: String::new(),
            message_timeout: 30,
            identity: None,
            url_user: None,
        }
    }
}

/// The written slots in the state file (format version 5), keyed by slot number.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkPersist {
    pub slots: BTreeMap<u8, NetworkSlot>,
    /// The security profile of the last successful connection (A05.FR.06 across restarts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_profile: Option<u8>,
}

/// The Basic Auth credentials of a connection attempt: user and password.
pub(crate) type BasicCredentials = (String, String);

/// One configuration slot as the snapshot shows it. Never a password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProfileView {
    pub slot: u8,
    /// `true` while the slot is the command line (slot 0 only).
    pub command_line: bool,
    /// The CSMS URL without credentials.
    pub url: String,
    pub security_profile: u8,
    pub identity: Option<String>,
    /// The slot has its own Basic Auth password.
    pub has_password: bool,
}

/// The network profiles of the station for the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkView {
    /// `OCPPCommCtrlr.ActiveNetworkProfile`.
    pub active_slot: u8,
    /// The configured slots in `NetworkConfigurationPriority`, in order.
    pub priority: Vec<u8>,
    /// The command line slot and the written ones, by slot number.
    pub profiles: Vec<NetworkProfileView>,
}

/// The runtime state of the network profiles.
#[derive(Default)]
pub(crate) struct NetworkState {
    /// Written slots; slot 0 is `None` while it is the command line.
    slots: [Option<NetworkSlot>; SLOTS as usize],
    /// The Basic Auth passwords of the written slots.
    passwords: [Option<String>; SLOTS as usize],
    /// The slot to try next; `None` starts at the first priority entry.
    next: Option<u8>,
    /// Failed attempts on `next` in a row.
    failures: u32,
    /// The slot of the attempt in progress or of the open link.
    trying: Option<u8>,
    /// The slot of the last successful connection.
    active: Option<u8>,
    /// The slot of the link of the last accepted boot.
    registered: Option<u8>,
    /// The security profile of the last successful connection.
    connected_profile: Option<u8>,
}

impl std::fmt::Debug for NetworkState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkState")
            .field("slots", &self.slots)
            .field("next", &self.next)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

/// The slot numbers of a priority list; anything that is not a slot is skipped.
fn parse_priority(text: &str) -> Vec<u8> {
    let mut slots = Vec::new();
    for item in text.split(',').map(str::trim) {
        if let Ok(slot) = item.parse::<u8>()
            && slot < SLOTS
            && !slots.contains(&slot)
        {
            slots.push(slot);
        }
    }
    slots
}

/// Why an identity cannot be used: at most 48 `identifierString` characters, no colon
/// (it is the Basic Auth user and a URL path segment).
fn identity_problem(identity: &str) -> Option<&'static str> {
    if identity.is_empty() || identity.chars().count() > MAX_IDENTITY_CHARS {
        return Some("the identity needs 1 to 48 characters");
    }
    if matches!(identity, "." | "..")
        || identity
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || "*-_=+|@.".contains(c)))
    {
        return Some("the identity has characters outside identifierString (or a colon)");
    }
    None
}

/// Whether a CSMS URL carries credentials. Besides the parsed userinfo, an `@` in the
/// authority part of the text (before the first `/`, `?` or `#` after the scheme) counts,
/// so text that does not parse as a URL with a host cannot smuggle a password into the
/// state file either.
pub(super) fn url_has_credentials(text: &str) -> bool {
    if url::Url::parse(text).is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
    {
        return true;
    }
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    rest.split(['/', '?', '#'])
        .next()
        .is_some_and(|authority| authority.contains('@'))
}

fn percent_decoded(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

impl Station2Actor {
    // ---- slots ----------------------------------------------------------------------

    /// The written slot `slot`, if any.
    fn network_written(&self, slot: u8) -> Option<&NetworkSlot> {
        self.network.slots.get(usize::from(slot))?.as_ref()
    }

    /// Whether `slot` can be used to connect: slot 0 always, the others once written.
    fn network_configured(&self, slot: u8) -> bool {
        slot == 0 || self.network_written(slot).is_some()
    }

    /// The `ocppVersion` a slot reports when none was given.
    fn network_default_version(&self) -> &'static str {
        if self.protocol() == Protocol::V21 {
            "OCPP21"
        } else {
            "OCPP20"
        }
    }

    /// The security profile of the command line: as `security_profile_of` says, and 3 on
    /// `wss` with a stored client certificate.
    fn command_line_security_profile(&self) -> u8 {
        let profile =
            super::link::security_profile_of(&self.config, self.basic_auth_password().is_some());
        let secure = url::Url::parse(&self.config.url).is_ok_and(|url| url.scheme() == "wss");
        if profile < 3 && secure && self.has_stored_identity() {
            3
        } else {
            profile
        }
    }

    /// The command line as a slot, with the URL password (if any) apart.
    fn command_line_slot(&self) -> (NetworkSlot, Option<String>) {
        let mut slot = NetworkSlot {
            url: redact_url(&self.config.url),
            security_profile: self.command_line_security_profile(),
            ocpp_version: self.network_default_version().to_owned(),
            message_timeout: i64::try_from(self.config.call_timeout_ms.div_ceil(1_000))
                .unwrap_or(i64::MAX)
                .max(1),
            ..NetworkSlot::default()
        };
        let mut password = None;
        if let Ok(url) = url::Url::parse(&self.config.url) {
            password = url.password().map(percent_decoded);
            let user = percent_decoded(url.username());
            if !user.is_empty() && user != self.config.charge_point_id {
                slot.url_user = Some(user);
            }
        }
        (slot, password)
    }

    /// Move the initial URL password to the write-only device variable. Leaving userinfo in
    /// the URL would override a later SetVariables update on every connection attempt.
    pub(super) fn network_bootstrap_basic_auth(&mut self) {
        let (slot, password) = self.command_line_slot();
        self.config.url = slot.url;
        self.dm.set_password(password);
    }

    /// The station-level Basic Auth password (B09.FR.16): `SecurityCtrlr.BasicAuthPassword`,
    /// else the password of `--url`.
    fn network_station_password(&self) -> Option<String> {
        self.basic_auth_password()
            .map(str::to_owned)
            .or_else(|| self.command_line_slot().1)
    }

    /// Why a written slot with security profile 1 or 2 has no password to send: none of its
    /// own (`own`) and none for the station.
    fn network_password_problem(&self, profile: u8, own: bool) -> Option<String> {
        (matches!(profile, 1 | 2) && !own && self.network_station_password().is_none()).then(|| {
            format!(
                "security profile {profile} needs a Basic Auth password and the station has none"
            )
        })
    }

    /// What `slot` holds now: the written slot, the command line for slot 0, or an empty
    /// slot with the defaults.
    fn network_slot_view(&self, slot: u8) -> NetworkSlot {
        if let Some(written) = self.network_written(slot) {
            return written.clone();
        }
        if slot == 0 {
            return self.command_line_slot().0;
        }
        NetworkSlot {
            ocpp_version: self.network_default_version().to_owned(),
            message_timeout: i64::try_from(self.config.call_timeout_ms.div_ceil(1_000))
                .unwrap_or(i64::MAX)
                .max(1),
            ..NetworkSlot::default()
        }
    }

    /// Writes `slot`.
    fn network_store(&mut self, slot: u8, data: NetworkSlot) {
        if let Some(entry) = self.network.slots.get_mut(usize::from(slot)) {
            *entry = Some(data);
        }
        self.mark_dirty();
    }

    /// Sets or clears the password of `slot` (the secrets file).
    fn network_store_password(&mut self, slot: u8, password: Option<String>) {
        if let Some(entry) = self.network.passwords.get_mut(usize::from(slot))
            && *entry != password
        {
            *entry = password;
            self.mark_secrets_dirty();
        }
    }

    /// A slot written for the first time starts from what it reports: slot 0 from the
    /// command line (with the URL password), the others from the defaults.
    fn network_materialize(&mut self, slot: u8) {
        if self.network_written(slot).is_some() {
            return;
        }
        let (data, password) = if slot == 0 {
            self.command_line_slot()
        } else {
            (self.network_slot_view(slot), None)
        };
        self.network_store(slot, data);
        self.network_store_password(slot, password);
    }

    /// Whether a client certificate is at hand for security profile 3.
    fn network_has_client_certificate(&self) -> bool {
        super::link::has_client_identity(&self.config) || self.has_stored_identity()
    }

    /// A spare profile may be staged before its certificates arrive. An active
    /// or newly prioritized profile has to be usable (A05.FR.02 and A05.FR.03).
    fn network_certificate_problem(&self, profile: u8) -> Option<String> {
        if profile >= 2 && profile > self.state.security_profile && !self.has_upgrade_root() {
            return Some(format!(
                "security profile {profile} needs a valid CSMS root certificate"
            ));
        }
        if profile == 3 && (!self.network_has_client_certificate() || !self.has_upgrade_identity())
        {
            return Some("security profile 3 needs a valid client certificate".to_owned());
        }
        None
    }

    /// Why a written slot is malformed (B09.FR.02).
    fn network_slot_problem(&self, slot: &NetworkSlot) -> Option<String> {
        let id = slot
            .identity
            .as_deref()
            .unwrap_or(&self.config.charge_point_id);
        let url = match crate::ws::charge_point_url(&slot.url, id) {
            Ok(url) => url,
            Err(error) => return Some(format!("ocppCsmsUrl: {error}")),
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Some(
                "ocppCsmsUrl: credentials go into identity and basicAuthPassword".to_owned(),
            );
        }
        if self.config.bootstrap_basic_auth && !crate::config::is_loopback_ip(&url) {
            return Some(
                "ocppCsmsUrl must use a loopback IP address during Basic Auth tests".to_owned(),
            );
        }
        let wanted = if slot.security_profile >= 2 {
            "wss"
        } else {
            "ws"
        };
        if slot.security_profile > 3 {
            return Some(format!(
                "securityProfile {} is not supported",
                slot.security_profile
            ));
        }
        if url.scheme() != wanted {
            return Some(format!(
                "security profile {} needs a {wanted} URL",
                slot.security_profile
            ));
        }
        if slot.ocpp_transport != "JSON" {
            return Some("only the JSON transport is supported".to_owned());
        }
        if let Some(problem) = slot.identity.as_deref().and_then(identity_problem) {
            return Some(problem.to_owned());
        }
        None
    }

    // ---- priority ---------------------------------------------------------------------

    /// `NetworkConfigurationPriority` as slot numbers, as stored.
    pub(super) fn network_priority(&self) -> Vec<u8> {
        parse_priority(&self.dm.station_text(OCPP_COMM, PRIORITY, None))
    }

    /// The configured priority entries; slot 0 when none is left.
    fn network_entries(&self) -> Vec<u8> {
        let entries: Vec<u8> = self
            .network_priority()
            .into_iter()
            .filter(|slot| self.network_configured(*slot))
            .collect();
        if entries.is_empty() { vec![0] } else { entries }
    }

    /// Stores a new priority list (without validation; the value comes from the list itself).
    fn network_set_priority(&mut self, slots: &[u8]) {
        let text = slots
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let component = Component {
            name: OCPP_COMM.to_owned(),
            instance: None,
            evse: None,
            custom_data: None,
        };
        let variable = Variable {
            name: PRIORITY.to_owned(),
            instance: None,
            custom_data: None,
        };
        if self
            .dm
            .set_value(&component, &variable, None, &text)
            .is_ok()
        {
            self.mark_dirty();
        }
    }

    /// `OCPPCommCtrlr.ActiveNetworkProfile`: the slot of the last successful connection,
    /// else the first priority entry.
    pub(super) fn network_active_slot(&self) -> u8 {
        self.network
            .active
            .unwrap_or_else(|| self.network_entries().first().copied().unwrap_or(0))
    }

    /// The slot of the attempt in progress or of the open link; the first priority entry
    /// before any attempt.
    fn network_target(&self) -> u8 {
        self.network
            .trying
            .unwrap_or_else(|| self.network_entries().first().copied().unwrap_or(0))
    }

    // ---- connecting -------------------------------------------------------------------

    /// The URL of the CSMS the station connects (or is about to connect) to.
    pub(super) fn network_target_url(&self) -> &str {
        match self.network_written(self.network_target()) {
            Some(slot) => &slot.url,
            None => &self.config.url,
        }
    }

    /// The security profile of a written slot the station connects over; `None` for the
    /// command line.
    pub(super) fn network_target_security_profile(&self) -> Option<u8> {
        self.network_written(self.network_target())
            .map(|slot| slot.security_profile)
    }

    /// Chooses the slot of the next attempt and puts its URL and identity into `config`.
    /// Returns the Basic Auth credentials to send. The command line sends
    /// `SecurityCtrlr.BasicAuthPassword` (the URL password, if any, wins in the link); a
    /// written slot with profile 1 or 2 its own password, else the station-level one
    /// (B09.FR.16, FR.18), with its identity, the `--url` user or the station id as the user.
    pub(super) fn network_prepare_connect(
        &mut self,
        config: &mut StationConfig,
    ) -> Option<BasicCredentials> {
        let entries = self.network_entries();
        let slot = self
            .network
            .next
            .filter(|slot| entries.contains(slot))
            .or_else(|| entries.first().copied())
            .unwrap_or(0);
        self.network.trying = Some(slot);
        let Some(written) = self.network_written(slot) else {
            let password = self.basic_auth_password()?.to_owned();
            return Some((config.charge_point_id.clone(), password));
        };
        // Check the actual target too. Incomplete slots can be staged before they enter
        // the priority list.
        if self.config.bootstrap_basic_auth
            && !url::Url::parse(&written.url).is_ok_and(|url| crate::config::is_loopback_ip(&url))
        {
            config.url.clear();
            return None;
        }
        config.url.clone_from(&written.url);
        if let Some(identity) = &written.identity {
            config.charge_point_id.clone_from(identity);
        }
        if !matches!(written.security_profile, 1 | 2) {
            return None;
        }
        let user = written
            .identity
            .clone()
            .or_else(|| written.url_user.clone())
            .unwrap_or_else(|| config.charge_point_id.clone());
        let password = self
            .network
            .passwords
            .get(usize::from(slot))
            .cloned()
            .flatten()
            .or_else(|| self.network_station_password())?;
        Some((user, password))
    }

    /// A manual connect or a reset: start at the first priority entry (B10.FR.04).
    pub(super) fn network_restart(&mut self) {
        self.network.next = None;
        self.network.failures = 0;
    }

    /// The link was lost: start again at the first priority entry (B10.FR.03).
    pub(super) fn network_link_lost(&mut self) {
        self.network_restart();
    }

    /// A connection attempt failed: after `NetworkProfileConnectionAttempts` failures the
    /// next priority entry is tried, round and round (B10.FR.03, FR.08).
    pub(super) fn network_attempt_failed(&mut self) {
        let entries = self.network_entries();
        if entries.len() < 2 {
            return;
        }
        let slot = self.network.trying.unwrap_or(0);
        self.network.failures = self.network.failures.saturating_add(1);
        let attempts = self
            .dm
            .uint(OCPP_COMM, "NetworkProfileConnectionAttempts", None)
            .max(1);
        if self.network.failures < attempts {
            self.network.next = Some(slot);
            return;
        }
        self.network.failures = 0;
        let index = entries.iter().position(|entry| *entry == slot);
        let next = index
            .and_then(|index| entries.get((index + 1) % entries.len()))
            .or_else(|| entries.first())
            .copied()
            .unwrap_or(0);
        self.network.next = Some(next);
        self.log(
            LogLevel::Warn,
            format!(
                "network profile {slot} failed {attempts} time(s); trying network profile {next}"
            ),
        );
    }

    /// The link is up over the slot of the attempt. A different slot than the one of the
    /// registration boots again (B10.FR.10).
    pub(super) fn network_connected(&mut self) {
        let slot = self.network.trying.unwrap_or(0);
        self.network.failures = 0;
        self.network.next = Some(slot);
        self.network.active = Some(slot);
        let profile = self.state.security_profile;
        if self
            .network
            .connected_profile
            .is_some_and(|before| profile > before)
        {
            self.network_drop_lower_profiles(profile);
        }
        if self.network.connected_profile != Some(profile) {
            self.network.connected_profile = Some(profile);
            self.mark_dirty();
        }
        if self.registration_accepted() && self.network.registered.is_some_and(|r| r != slot) {
            self.log(
                LogLevel::Info,
                format!("connected over network profile {slot}; booting again"),
            );
            self.state.registration = None;
        }
    }

    /// A05.FR.06: after an upgrade to `profile`, the slots with a lower profile leave the
    /// priority list.
    fn network_drop_lower_profiles(&mut self, profile: u8) {
        let priority = self.network_priority();
        let kept: Vec<u8> = priority
            .iter()
            .copied()
            .filter(|slot| self.network_slot_view(*slot).security_profile >= profile)
            .collect();
        if kept.len() != priority.len() && !kept.is_empty() {
            self.log(
                LogLevel::Info,
                format!(
                    "security profile {profile} in use; network profiles with a lower one leave the priority list"
                ),
            );
            self.network_set_priority(&kept);
        }
    }

    /// The boot was accepted over the slot of the open link.
    pub(super) fn network_registered(&mut self) {
        self.network.registered = self.network.active;
    }

    /// B09.FR.27: a new `SecurityCtrlr.BasicAuthPassword` clears the password of the slot
    /// in use, so the new one applies (B09.FR.16).
    pub(super) fn network_security_password_changed(&mut self) {
        let slot = usize::from(self.network_active_slot());
        if let Some(entry) = self.network.passwords.get_mut(slot)
            && entry.take().is_some()
        {
            self.mark_secrets_dirty();
        }
    }

    // ---- persistence and snapshot -----------------------------------------------------

    /// The written slots for the state file.
    pub(super) fn network_persist(&self) -> NetworkPersist {
        NetworkPersist {
            slots: (0..SLOTS)
                .filter_map(|slot| Some((slot, self.network_written(slot)?.clone())))
                .collect(),
            connected_profile: self.network.connected_profile,
        }
    }

    /// Restores the written slots as they were stored (B09.FR.23), complete or not: a slot
    /// is checked when it enters the priority list. A URL with credentials (never written by
    /// the station itself) drops the slot, an identity the station cannot send is cleared.
    pub(super) fn network_restore(&mut self, persisted: NetworkPersist) {
        self.network.connected_profile = persisted.connected_profile.filter(|p| *p <= 3);
        for (slot, mut data) in persisted.slots {
            if url_has_credentials(&data.url) {
                self.log(
                    LogLevel::Warn,
                    format!("stored network profile {slot} dropped: its URL carries credentials"),
                );
                continue;
            }
            if let Some(problem) = data.identity.as_deref().and_then(identity_problem) {
                self.log(
                    LogLevel::Warn,
                    format!("stored identity of network profile {slot} cleared: {problem}"),
                );
                data.identity = None;
            }
            if let Some(entry) = self.network.slots.get_mut(usize::from(slot)) {
                *entry = Some(data);
            }
        }
    }

    /// The passwords of the written slots for the secrets file.
    pub(super) fn network_passwords(&self) -> BTreeMap<u8, String> {
        (0..SLOTS)
            .filter_map(|slot| {
                let password = self.network.passwords.get(usize::from(slot))?.clone()?;
                Some((slot, password))
            })
            .collect()
    }

    /// Restores the passwords read from the secrets file.
    pub(super) fn network_restore_passwords(&mut self, passwords: BTreeMap<u8, String>) {
        for (slot, password) in passwords {
            // Earlier versions stored passwords with 1 to 64 characters of any kind.
            let length = i32::try_from(password.chars().count()).unwrap_or(i32::MAX);
            if (1..=MAX_PASSWORD_CHARS).contains(&length)
                && let Some(entry) = self.network.passwords.get_mut(usize::from(slot))
            {
                *entry = Some(password);
            }
        }
    }

    /// Refreshes `Snapshot2::network`.
    pub(super) fn refresh_network_view(&mut self) {
        let profiles = (0..SLOTS)
            .filter(|slot| self.network_configured(*slot))
            .map(|slot| {
                let data = self.network_slot_view(slot);
                NetworkProfileView {
                    slot,
                    command_line: self.network_written(slot).is_none(),
                    url: data.url,
                    security_profile: data.security_profile,
                    identity: data.identity,
                    has_password: self
                        .network
                        .passwords
                        .get(usize::from(slot))
                        .is_some_and(Option::is_some),
                }
            })
            .collect();
        let view = NetworkView {
            active_slot: self.network_active_slot(),
            priority: self.network_entries(),
            profiles,
        };
        if self.state.network != view {
            self.state.network = view;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocpp::v2::messages::{InstallCertificateUse, SetVariableStatus};
    use crate::pki::root_store::StoredRoot;

    #[test]
    fn priority_lists_keep_known_slots_once() {
        assert_eq!(parse_priority("1,0"), [1, 0]);
        assert_eq!(parse_priority(" 2 , 2,7,x,0"), [2, 0]);
        assert_eq!(parse_priority(""), Vec::<u8>::new());
    }

    #[test]
    fn identities_follow_the_station_id_rule() {
        assert_eq!(identity_problem("CP-2"), None);
        assert!(identity_problem("").is_some());
        assert!(identity_problem("a:b").is_some());
        assert!(identity_problem("..").is_some());
        assert!(identity_problem(&"x".repeat(49)).is_some());
    }

    #[test]
    fn credentials_are_found_in_malformed_urls_too() {
        assert!(url_has_credentials("ws://u:p@host/ocpp"));
        assert!(url_has_credentials("ws://u@host/ocpp"));
        assert!(url_has_credentials("ws://u:p@[::1/ocpp"));
        assert!(url_has_credentials("u:p@host"));
        assert!(!url_has_credentials("ws://host/ocpp/a@b"));
        assert!(!url_has_credentials("ws://[::1/ocpp"));
        assert!(!url_has_credentials(""));
    }

    fn actor(url: &str) -> Station2Actor {
        let (_, commands) = tokio::sync::mpsc::channel(1);
        let (events, _) = tokio::sync::broadcast::channel(16);
        let mut config = StationConfig::new(url).without_persistence();
        config.protocol = Protocol::V21;
        Station2Actor::new(
            config,
            std::sync::Arc::new(crate::clock::SystemClock),
            commands,
            events,
            None,
        )
        .0
    }

    fn written(url: &str, profile: u8, identity: Option<&str>) -> NetworkSlot {
        NetworkSlot {
            url: url.to_owned(),
            security_profile: profile,
            identity: identity.map(str::to_owned),
            ..NetworkSlot::default()
        }
    }

    fn set_priority(actor: &mut Station2Actor, value: &str) -> SetVariableStatus {
        let data = serde_json::from_value(serde_json::json!({
            "component": {"name": OCPP_COMM},
            "variable": {"name": PRIORITY},
            "attributeValue": value,
        }))
        .unwrap();
        actor.network_set_variable(&data).unwrap().attribute_status
    }

    #[tokio::test]
    async fn adding_slots_keeps_the_existing_priority_order_on_2_1() {
        let mut station = actor("ws://cli.example/ocpp");
        station.network_store(1, written("ws://one.example/ocpp", 0, None));
        station.network_store(2, written("ws://two.example/ocpp", 0, None));
        for (next, expected) in [
            ("0,2", SetVariableStatus::Accepted),
            ("0,1,2", SetVariableStatus::Accepted),
            ("0,2", SetVariableStatus::Accepted),
            ("2,1,0", SetVariableStatus::RebootRequired),
            ("1,2,0", SetVariableStatus::RebootRequired),
            ("1,0", SetVariableStatus::Accepted),
            ("1,2", SetVariableStatus::RebootRequired),
        ] {
            assert_eq!(set_priority(&mut station, next), expected, "{next}");
        }
    }

    #[tokio::test]
    async fn a_command_line_upgrade_needs_a_root_but_native_trust_still_works_on_profile_two() {
        let mut station = actor("wss://cli.example/ocpp");
        station.dm.set_password(Some("a".repeat(16)));
        station.network_store(1, written("ws://other.example/ocpp", 1, None));
        station.network_set_priority(&[1]);
        station.state.security_profile = 1;
        station.network.active = Some(1);
        assert_eq!(
            set_priority(&mut station, "0,1"),
            SetVariableStatus::Rejected
        );
        assert_eq!(station.network_priority(), [1]);

        // A station already on profile 2 can keep using the system trust store.
        station.state.security_profile = 2;
        station.network.active = Some(0);
        assert_eq!(
            set_priority(&mut station, "0"),
            SetVariableStatus::RebootRequired
        );
    }

    #[tokio::test]
    async fn a_command_line_upgrade_checks_the_client_certificate_lifetime() {
        let mut station = actor("wss://cli.example/ocpp");
        station.network_store(1, written("ws://other.example/ocpp", 1, None));
        station.network_set_priority(&[1]);
        station.state.security_profile = 1;
        station.network.active = Some(1);
        station.dm.set_password(Some("a".repeat(16)));
        let root_key = rcgen::KeyPair::generate().unwrap();
        let mut root = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        root.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        station.certs.store.roots.roots.push(StoredRoot {
            kind: InstallCertificateUse::CsmsRootCertificate,
            pem: root.self_signed(&root_key).unwrap().pem(),
            fallback: false,
        });
        let key = rcgen::KeyPair::generate().unwrap();
        let mut client = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        let now = time::OffsetDateTime::now_utc();
        client.not_before = now - time::Duration::days(2);
        for days in [-1, 1] {
            client.not_after = now + time::Duration::days(days);
            station.config.tls.identity_pem = Some(crate::config::IdentityPem {
                chain_pem: client.self_signed(&key).unwrap().pem(),
                key_pem: key.serialize_pem(),
            });
            station.init_certificates();
            let result = set_priority(&mut station, "0,1");
            if days < 0 {
                assert_eq!(result, SetVariableStatus::Rejected);
                assert_eq!(station.network_priority(), [1]);
            } else {
                assert_eq!(result, SetVariableStatus::Accepted);
                assert_eq!(station.network_priority(), [0, 1]);
            }
        }
    }

    #[tokio::test]
    async fn legacy_slot_passwords_survive_restore() {
        let mut station = actor("ws://cli.example/ocpp");
        station.network_store(1, written("ws://other.example/ocpp", 1, None));
        let legacy = "!".repeat(8);
        station.network_restore_passwords([(1, legacy.clone())].into());
        assert_eq!(
            set_priority(&mut station, "1"),
            SetVariableStatus::RebootRequired
        );
        let mut config = station.config.clone();
        let credentials = station.network_prepare_connect(&mut config);
        assert!(credentials.is_some_and(|(_, password)| password == legacy));
    }

    #[tokio::test]
    async fn an_in_memory_identity_enables_profile_three_on_wss() {
        let mut station = actor("wss://cli.example/ocpp");
        assert!(!station.network_has_client_certificate());
        assert_eq!(station.command_line_security_profile(), 0);

        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(Vec::<String>::new())
            .unwrap()
            .self_signed(&key)
            .unwrap();
        station.config.tls.identity_pem = Some(crate::config::IdentityPem {
            chain_pem: cert.pem(),
            key_pem: key.serialize_pem(),
        });
        assert!(station.network_has_client_certificate());
        assert_eq!(station.command_line_security_profile(), 3);

        "ws://cli.example/ocpp".clone_into(&mut station.config.url);
        assert_eq!(station.command_line_security_profile(), 0);
    }

    /// B09.FR.16/18: the identity and password of the slot, else the device-model password;
    /// none for profiles 0 and 3. The station id of the files stays.
    #[tokio::test]
    async fn a_written_slot_brings_its_url_identity_and_password() {
        let mut actor = actor("ws://cli.example/ocpp");
        actor
            .dm
            .set_password(Some("device-model-password".to_owned()));
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("CP-001", "device-model-password")),
            "the command line slot keeps the device-model password"
        );
        assert_eq!(config.url, "ws://cli.example/ocpp");

        actor.network_store(1, written("ws://new.example/ocpp", 1, Some("CP-NEW")));
        actor.network_set_priority(&[1, 0]);
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("CP-NEW", "device-model-password")),
            "without its own password the slot falls back (FR.16)"
        );
        assert_eq!(config.url, "ws://new.example/ocpp");
        assert_eq!(config.charge_point_id, "CP-NEW");
        assert_eq!(actor.config.charge_point_id, "CP-001");
        assert_eq!(actor.network_target_url(), "ws://new.example/ocpp");
        assert_eq!(actor.effective_security_profile(), 1);

        actor.network_store_password(1, Some("slot-password-1234".to_owned()));
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("CP-NEW", "slot-password-1234"))
        );
        actor.network_store(1, written("ws://new.example/ocpp", 0, None));
        let mut config = actor.config.clone();
        assert_eq!(actor.network_prepare_connect(&mut config), None);
        assert_eq!(config.charge_point_id, "CP-001");
    }

    /// B10.FR.03/08: attempts per entry, then the next one, round and round.
    #[tokio::test]
    async fn failed_attempts_cycle_through_the_priority_list() {
        let mut actor = actor("ws://cli.example/ocpp");
        actor.network_store(2, written("ws://two.example/ocpp", 0, None));
        actor.network_set_priority(&[2, 0]);
        let mut tried = Vec::new();
        for _ in 0..5 {
            let mut config = actor.config.clone();
            actor.network_prepare_connect(&mut config);
            tried.push(actor.network.trying);
            actor.network_attempt_failed();
        }
        assert_eq!(
            tried,
            [Some(2), Some(0), Some(2), Some(0), Some(2)],
            "one attempt per entry by default"
        );
        actor.network_restart();
        let mut config = actor.config.clone();
        actor.network_prepare_connect(&mut config);
        assert_eq!(actor.network.trying, Some(2), "a restart begins at the top");
    }

    #[tokio::test]
    async fn the_command_line_slot_keeps_url_credentials_out_of_the_view() {
        let mut actor = actor("ws://CP-001:url-password-12345@cli.example/ocpp");
        let (slot, password) = actor.command_line_slot();
        assert_eq!(slot.url, "ws://cli.example/ocpp");
        assert_eq!(slot.identity, None, "the user is the station id");
        assert_eq!(password.as_deref(), Some("url-password-12345"));
        assert_eq!(slot.security_profile, 1);
        actor.network_materialize(0);
        let persisted = serde_json::to_string(&actor.network_persist()).unwrap();
        assert!(!persisted.contains("url-password"), "{persisted}");
        assert_eq!(
            actor.network_passwords().get(&0).map(String::as_str),
            Some("url-password-12345")
        );
    }

    #[tokio::test]
    async fn bootstrap_basic_auth_restricts_network_profiles_to_loopback() {
        let mut station = actor("ws://127.0.0.1/ocpp");
        station.config.bootstrap_basic_auth = true;
        station
            .dm
            .set_password(Some(uuid::Uuid::new_v4().to_string()));
        let local = written("ws://[::1]/ocpp", 1, None);
        assert!(station.network_slot_problem(&local).is_none());
        let remote = written("ws://192.0.2.1/ocpp", 1, None);
        assert!(station.network_slot_problem(&remote).is_some());
        station.network_store(1, remote);
        assert_eq!(set_priority(&mut station, "1"), SetVariableStatus::Rejected);
        station.network_set_priority(&[1]);
        let mut attempt = station.config.clone();
        assert!(station.network_prepare_connect(&mut attempt).is_none());
        assert!(url::Url::parse(&attempt.url).is_err());
    }

    /// B09.FR.16: a profile 1 slot without a password of its own sends the station-level
    /// one, which is the `--url` password when the device model has none.
    #[tokio::test]
    async fn a_written_slot_without_a_password_falls_back_to_the_url_password() {
        let mut actor = actor("ws://CP-001:url-password-12345@cli.example/ocpp");
        actor.network_store(1, written("ws://new.example/ocpp", 1, None));
        actor.network_set_priority(&[1, 0]);
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("CP-001", "url-password-12345"))
        );
        actor
            .dm
            .set_password(Some("device-model-password".to_owned()));
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("CP-001", "device-model-password")),
            "the device model comes first"
        );
    }

    fn credentials(user: &str, password: &str) -> BasicCredentials {
        (user.to_owned(), password.to_owned())
    }

    /// A `--url` user other than the station id stays the Basic Auth user; it never becomes
    /// the identity (the URL path segment) of slot 0.
    #[tokio::test]
    async fn a_url_user_is_not_the_identity_of_slot_0() {
        let mut actor = actor("ws://operator:url-password-12345@cli.example/ocpp");
        actor.network_materialize(0);
        assert_eq!(
            actor
                .network_written(0)
                .and_then(|slot| slot.identity.clone()),
            None
        );
        let mut config = actor.config.clone();
        assert_eq!(
            actor.network_prepare_connect(&mut config),
            Some(credentials("operator", "url-password-12345")),
            "the user and the password of the URL stay"
        );
        assert_eq!(
            config.charge_point_id, "CP-001",
            "the URL path keeps the id"
        );
        assert_eq!(config.url, "ws://cli.example/ocpp");
    }

    /// B09.FR.23: a stored slot is kept although it is not complete yet; only a URL with
    /// credentials (which must never be stored) is dropped.
    #[tokio::test]
    async fn restore_keeps_incomplete_slots() {
        let mut actor = actor("ws://cli.example/ocpp");
        let mut persisted = NetworkPersist::default();
        persisted.slots.insert(1, written("", 1, Some("CP-X")));
        persisted
            .slots
            .insert(2, written("ws://u:pw-12345678@host/ocpp", 1, None));
        actor.network_restore(persisted);
        assert_eq!(
            actor
                .network_written(1)
                .and_then(|slot| slot.identity.clone()),
            Some("CP-X".to_owned())
        );
        assert!(actor.network_written(2).is_none());
    }

    /// A05.FR.06 across a restart: the profile of the last connection is persisted.
    #[tokio::test]
    async fn an_upgrade_after_a_restart_drops_lower_profiles() {
        let mut before = actor("ws://cli.example/ocpp");
        before.network.trying = Some(0);
        before.state.security_profile = 0;
        before.network_connected();
        let persisted = before.network_persist();

        let mut after = actor("ws://cli.example/ocpp");
        after.network_restore(persisted);
        after.network_store(1, written("wss://new.example/ocpp", 2, None));
        after.network_set_priority(&[1, 0]);
        let mut config = after.config.clone();
        after.network_prepare_connect(&mut config);
        after.state.security_profile = 2;
        after.network_connected();
        assert_eq!(after.network_priority(), [1]);
    }

    #[test]
    fn debug_never_prints_passwords() {
        let mut state = NetworkState::default();
        state.passwords[1] = Some("very-secret-password".to_owned());
        assert!(!format!("{state:?}").contains("very-secret"));
    }
}
