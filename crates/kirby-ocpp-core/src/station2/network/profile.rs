//! `SetNetworkProfile` (B09.FR.01-05, FR.09, FR.11, FR.12).
//!
//! First match:
//!
//! * a `configurationSlot` outside `0..=2` is `Rejected` with `InvalidConfSlot` (FR.05);
//! * a `securityProfile` below the one in use is `Rejected` with `NoSecurityDowngrade`
//!   (FR.04; `AllowSecurityProfileDowngrade` is not implemented);
//! * APN or VPN data, a transport other than JSON, a 2.0.1 `ocppVersion` other than
//!   `OCPP20`, a `messageTimeout` below 1, a URL that does not parse, carries credentials or
//!   has the wrong scheme for the profile (`ws` for 0 and 1, `wss` for 2 and 3), a missing
//!   certificate for a slot in the priority list, an unusable identity or password, or
//!   profile 1 or 2 without `basicAuthPassword` while the station has no password of its
//!   own either is `Rejected` with `InvalidNetworkConf` and the reason in `additionalInfo`
//!   (FR.02);
//! * otherwise the slot is stored and `Accepted` (FR.01). A slot in use applies at the
//!   next connect. A profile without `basicAuthPassword` falls back to
//!   `SecurityCtrlr.BasicAuthPassword`, else the `--url` password (FR.16).

use super::{NetworkSlot, SLOTS};
use crate::ocpp::Protocol;
use crate::ocpp::responder::Responder;
use crate::ocpp::v2::messages::{
    SetNetworkProfile, SetNetworkProfileRequest, SetNetworkProfileResponse, SetNetworkProfileStatus,
};
use crate::ocpp::v2::types::StatusInfo;
use crate::station::LogLevel;
use crate::station2::actor::Station2Actor;
use crate::station2::device_model::check_basic_auth_password;
use crate::station2::link::sanitize;

/// A refusal: the reason code and the additional information.
type Refusal = (&'static str, String);

fn invalid(info: impl Into<String>) -> Refusal {
    ("InvalidNetworkConf", info.into())
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers share the signature `fn(&mut Station2Actor, Responder<A>, A::Req)`"
)]
pub(in crate::station2) fn set_network_profile(
    actor: &mut Station2Actor,
    responder: Responder<SetNetworkProfile>,
    request: SetNetworkProfileRequest,
) {
    let response = match actor.network_check_profile(&request) {
        Ok((slot, data, password)) => {
            actor.log(
                LogLevel::Info,
                format!(
                    "network profile {slot} set: {} (security profile {})",
                    sanitize(&data.url),
                    data.security_profile
                ),
            );
            actor.network_store(slot, data);
            actor.network_store_password(slot, password);
            actor.flush_now();
            SetNetworkProfileResponse {
                status: SetNetworkProfileStatus::Accepted,
                status_info: None,
                custom_data: None,
            }
        }
        Err((reason, info)) => {
            actor.log(
                LogLevel::Warn,
                format!("SetNetworkProfile rejected ({reason}): {}", sanitize(&info)),
            );
            SetNetworkProfileResponse {
                status: SetNetworkProfileStatus::Rejected,
                status_info: Some(StatusInfo {
                    reason_code: reason.to_owned(),
                    additional_info: Some(info),
                    custom_data: None,
                }),
                custom_data: None,
            }
        }
    };
    actor.respond(responder, response);
}

impl Station2Actor {
    /// The slot, its data and its password, or why the request is refused.
    fn network_check_profile(
        &self,
        request: &SetNetworkProfileRequest,
    ) -> Result<(u8, NetworkSlot, Option<String>), Refusal> {
        let slot = u8::try_from(request.configuration_slot)
            .ok()
            .filter(|slot| *slot < SLOTS)
            .ok_or_else(|| {
                (
                    "InvalidConfSlot",
                    format!(
                        "configurationSlot must be 0, 1 or 2 (see {})",
                        super::PRIORITY
                    ),
                )
            })?;
        let data = &request.connection_data;
        let profile = u8::try_from(data.security_profile)
            .ok()
            .filter(|profile| *profile <= 3)
            .ok_or_else(|| invalid("securityProfile must be 0 to 3"))?;
        if profile < self.state.security_profile {
            return Err((
                "NoSecurityDowngrade",
                format!(
                    "security profile {profile} is below the one in use ({})",
                    self.state.security_profile
                ),
            ));
        }
        if data.apn.is_some() || data.vpn.is_some() {
            return Err(invalid("APN and VPN connections are not supported"));
        }
        let version = match (&data.ocpp_version, self.protocol()) {
            (Some(version), Protocol::V201) if version != "OCPP20" => {
                return Err(invalid("ocppVersion must be OCPP20"));
            }
            (Some(version), _) => version.clone(),
            (None, _) => self.network_default_version().to_owned(),
        };
        if data.message_timeout < 1 {
            return Err(invalid("messageTimeout must be at least 1"));
        }
        if let Some(password) = &data.basic_auth_password {
            check_basic_auth_password(password)
                .map_err(|(_, problem)| invalid(format!("basicAuthPassword: {problem}")))?;
        }
        let stored = NetworkSlot {
            url: data.ocpp_csms_url.clone(),
            security_profile: profile,
            ocpp_interface: data.ocpp_interface.clone(),
            ocpp_transport: data.ocpp_transport.clone(),
            ocpp_version: version,
            message_timeout: data.message_timeout,
            identity: data.identity.clone(),
            url_user: None,
        };
        if let Some(problem) = self.network_slot_problem(&stored) {
            return Err(invalid(problem));
        }
        if let Some(problem) =
            self.network_password_problem(profile, data.basic_auth_password.is_some())
        {
            return Err(invalid(problem));
        }
        if self.network_priority().contains(&slot)
            && let Some(problem) = self.network_certificate_problem(profile)
        {
            return Err(invalid(problem));
        }
        Ok((slot, stored, data.basic_auth_password.clone()))
    }
}
