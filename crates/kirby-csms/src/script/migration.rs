//! Check the order of connection attempts after a station reset.

use std::time::Duration;

use kirby_csms_core::{ConnectedSession, ProfileRoute, Protocol, SecurityProfile};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Runner, check_answer, match_json, redacted, rotation::boot_and_status, vars};

const ACTIVE: &str = "ActiveNetworkProfile";
const PRIORITY: &str = "NetworkConfigurationPriority";
const ATTEMPTS: &str = "NetworkProfileConnectionAttempts";
const MINIMUM: &str = "RetryBackOffWaitMinimum";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Migrate,
    Fallback,
    Cycle,
}

impl Mode {
    fn settings(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Migrate => &[],
            Self::Fallback => &[(ATTEMPTS, "2")],
            Self::Cycle => &[
                (ATTEMPTS, "1"),
                ("RetryBackOffRepeatTimes", "0"),
                ("RetryBackOffRandomRange", "0"),
            ],
        }
    }
}

impl Runner<'_> {
    pub(super) async fn check_profile_switch(
        &mut self,
        station: &str,
        mode: Mode,
        end: Instant,
    ) -> Result<(), String> {
        let version = match self.protocol {
            Protocol::V201 => "OCPP20",
            Protocol::V21 => "OCPP21",
            _ => return Err("check_profile_switch requires OCPP 2.x".to_owned()),
        };
        let session = self
            .handle
            .connected_session(station)
            .filter(|s| s.protocol_kind() == Some(self.protocol))
            .ok_or("the station needs a connection using the script's OCPP version")?;
        if self.handle.security_profile() != SecurityProfile::BasicAuthTls
            || self.handle.show_secrets()
            || !self.handle.is_direct_loopback(&session)
        {
            return Err("check_profile_switch needs profile 2 on loopback with no proxy and secret logging off".to_owned());
        }
        self.profile_boot(&session, 0, end).await?;
        self.check_settings(
            &session,
            &[(ACTIVE, "0"), (PRIORITY, "0"), ("SecurityProfile", "2")],
            end,
        )
        .await?;
        let route = match mode {
            Mode::Migrate => ProfileRoute::Migrate,
            Mode::Fallback => ProfileRoute::Fallback,
            Mode::Cycle => {
                let minimum = self.profile_variable(&session, MINIMUM, None, end).await?;
                let seconds =
                    minimum.parse::<u32>().ok().filter(|n| *n > 0).ok_or(
                        "RetryBackOffWaitMinimum must be a positive number of whole seconds",
                    )?;
                let minimum = Duration::from_secs(u64::from(seconds));
                if minimum >= end.saturating_duration_since(Instant::now()) {
                    return Err("allow more than RetryBackOffWaitMinimum for the switch".to_owned());
                }
                ProfileRoute::Cycle { minimum }
            }
        };
        let watch = self.handle.watch_profile_switch(&session, route)?;
        self.check_idle_evse(&session, end).await?;

        for &(name, value) in mode.settings() {
            self.profile_variable(&session, name, Some(value), end)
                .await?;
        }
        self.check_settings(&session, mode.settings(), end).await?;
        let profile = json!({"configurationSlot":1, "connectionData":{
            "ocppCsmsUrl":watch.alternate_url(), "ocppTransport":"JSON", "ocppVersion":version,
            "securityProfile":2, "messageTimeout":30, "ocppInterface":"Wired0"
        }});
        self.accepted_command(&session, "SetNetworkProfile", profile, end)
            .await?;
        self.profile_variable(&session, PRIORITY, Some("1,0"), end)
            .await?;
        let reset = self
            .accepted_command(&session, "Reset", json!({"type":"OnIdle"}), end)
            .await?;
        let new = watch
            .wait(reset.seq, end.saturating_duration_since(Instant::now()))
            .await?;
        self.profile_boot(&new, reset.seq, end).await?;
        let slot = if mode == Mode::Fallback { "0" } else { "1" };
        self.check_settings(&new, &[(ACTIVE, slot)], end).await
    }

    async fn check_idle_evse(
        &mut self,
        session: &ConnectedSession,
        end: Instant,
    ) -> Result<(), String> {
        // A second EVSE might not have sent its first status yet.
        let probe = json!({
            "component":{"name":"EVSE","evse":{"id":2}},
            "variable":{"name":"AvailabilityState"}
        });
        let request = json!({"getVariableData":[probe]});
        let mut expected = probe;
        expected["attributeStatus"] = json!("UnknownComponent");
        expected["component"]["evse"]["connectorId"] = json!({"$exists": false});
        expected["component"]["instance"] = json!({"$exists": false});
        expected["variable"]["instance"] = json!({"$exists": false});
        expected["attributeType"] = json!({"$or":[{"$exists":false},"Actual"]});
        let expected = json!({"getVariableResult":[expected]});
        let reply = self
            .profile_reply(session, "GetVariables", request, end)
            .await?;
        if !match_json(&expected, &reply) {
            self.evidence.expected = Some(expected);
            self.evidence.actual = Some(vars::clip_json(&redacted(&reply)));
            return Err("check_profile_switch needs one idle EVSE and no EVSE 2".to_owned());
        }
        let state = self
            .handle
            .state(session.station())
            .ok_or("station disconnected")?;
        let statuses = state.connector_statuses();
        if state.active_transaction_count() != 0
            || statuses.len() != 1
            || statuses
                .get("1/1")
                .is_none_or(|status| status != "Available")
        {
            return Err(
                "check_profile_switch needs one idle EVSE with connector 1/1 available".to_owned(),
            );
        }
        Ok(())
    }

    async fn profile_boot(
        &mut self,
        session: &ConnectedSession,
        cursor: u64,
        end: Instant,
    ) -> Result<(), String> {
        let station = session.station();
        loop {
            if self.handle.connected_session(station).as_ref() != Some(session)
                || session.protocol_kind() != Some(self.protocol)
            {
                return Err("the station changed connections or OCPP versions".to_owned());
            }
            if boot_and_status(self.handle, self.protocol, station, session.id(), cursor)? {
                // Anchor later waits to this boot instead of the Reset reply on the old socket.
                let (id, at) = self
                    .handle
                    .accepted_boot(station, self.protocol)
                    .filter(|(id, _)| *id == session.id())
                    .ok_or("the station lost its registration")?;
                self.matched_at = Some((at, Some(id)));
                self.matched_wire = None;
                return Ok(());
            }
            self.next_event(end).await.map_err(
                |()| "expected an accepted boot and an acknowledged status for connector 1/1",
            )?;
        }
    }

    async fn check_settings(
        &mut self,
        session: &ConnectedSession,
        settings: &[(&str, &str)],
        end: Instant,
    ) -> Result<(), String> {
        for &(name, wanted) in settings {
            let actual = self.profile_variable(session, name, None, end).await?;
            if actual != wanted {
                self.evidence.expected = Some(json!(wanted));
                self.evidence.actual = Some(vars::clip_json(&json!(actual)));
                return Err(format!("expected {name} to be {wanted}"));
            }
        }
        Ok(())
    }

    async fn profile_reply(
        &mut self,
        session: &ConnectedSession,
        call: &str,
        payload: Value,
        end: Instant,
    ) -> Result<Value, String> {
        let reply = self
            .handle
            .call_session_timeout(
                session,
                call,
                payload,
                end.saturating_duration_since(Instant::now()),
            )
            .await;
        self.check_response(session.station(), call, &reply)?;
        check_answer(reply, call, None, false, &mut self.evidence)
    }

    /// Send one variable at a time to respect a low `ItemsPerMessage` limit.
    async fn profile_variable(
        &mut self,
        session: &ConnectedSession,
        name: &str,
        write: Option<&str>,
        end: Instant,
    ) -> Result<String, String> {
        let controller = if name == "SecurityProfile" {
            "SecurityCtrlr"
        } else {
            "OCPPCommCtrlr"
        };
        let row = json!({"component":{"name":controller}, "variable":{"name":name}});
        let (call, payload, key) = if let Some(value) = write {
            let mut data = row.clone();
            data["attributeValue"] = json!(value);
            (
                "SetVariables",
                json!({"setVariableData":[data]}),
                "setVariableResult",
            )
        } else {
            (
                "GetVariables",
                json!({"getVariableData":[row]}),
                "getVariableResult",
            )
        };
        let response = self.profile_reply(session, call, payload, end).await?;
        let mut expected = row;
        expected["component"]["instance"] = json!({"$exists": false});
        expected["component"]["evse"] = json!({"$exists": false});
        expected["variable"]["instance"] = json!({"$exists": false});
        expected["attributeType"] = json!({"$or":[{"$exists":false},"Actual"]});
        expected["attributeStatus"] = if name == PRIORITY && write.is_some() {
            json!({"$in":["Accepted","RebootRequired"]})
        } else {
            json!("Accepted")
        };
        if write.is_none() {
            expected["attributeValue"] = json!({"$type":"string"});
        }
        let expected = json!({(key): [expected]});
        if match_json(&expected, &response) {
            return Ok(response
                .pointer("/getVariableResult/0/attributeValue")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned());
        }
        self.evidence.expected = Some(expected);
        self.evidence.actual = Some(vars::clip_json(&redacted(&response)));
        Err(format!("{call} did not confirm {controller}.{name}"))
    }
}

#[cfg(test)]
mod tests;
