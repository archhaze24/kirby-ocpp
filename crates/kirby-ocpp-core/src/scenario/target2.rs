//! The OCPP 2.0.1 and 2.1 scenario target: runs scenario steps against a
//! [`Station2Handle`](crate::station2::Station2Handle).
//!
//! The runner handles `sleep`, `expect_call`, variables and reports itself. This module maps
//! the remaining steps to [`Command2`]s, checks each outcome against the step's `expect`,
//! answers `wait_for` from the station snapshot and arms scripted replies.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::matcher::json_subset;
use super::model::{Action, Expect, Step};
use super::model2::{Action2, Condition2};
use super::runner::{Evidence, ScenarioTarget, WaitFailure, scripted_reply, sealed};
use super::vars;
use crate::error::StationError;
use crate::ocpp::Protocol;
use crate::ocpp::schema::SchemaRegistry;
use crate::ocpp::v2::registry::actions_for;
use crate::ocpp::v2::types::{Component, Evse};
use crate::platform::time::timeout;
use crate::station::Event;
use crate::station2::{Command2, Outcome2, Snapshot2, Station2Handle, TransactionLimit2};
use crate::ws::{ClientCertificate, ConnectionState};

impl Condition2 {
    /// Does `snapshot` satisfy the condition?
    fn holds(&self, snapshot: &Snapshot2, requested: Option<ClientCertificate>) -> bool {
        let transaction = |evse: u32| snapshot.evse(evse).map(|evse| evse.transaction.as_ref());
        match self {
            Self::Connected {} => snapshot.connection == ConnectionState::Connected,
            Self::BasicAuth {
                current_boot,
                updated,
            } => {
                snapshot.connection == ConnectionState::Connected
                    && snapshot.basic_auth
                    && (updated.is_none() || snapshot.basic_auth_updated == *updated)
                    && (!current_boot || snapshot.basic_auth_boot.0.is_some())
            }
            Self::ClientCertificate { .. } => {
                snapshot.connection == ConnectionState::Connected
                    && snapshot.security_profile == 3
                    && snapshot.client_certificate.is_some()
                    && requested.is_none_or(|leaf| {
                        snapshot.installed_client_certificate == Some(leaf)
                            && snapshot.client_certificate == Some(leaf)
                    })
            }
            Self::Disconnected {} => snapshot.connection == ConnectionState::Disconnected,
            Self::Registration { status } => snapshot.registration == Some(*status),
            Self::ConnectorStatus {
                evse,
                connector,
                status,
            } => snapshot
                .evse(*evse)
                .and_then(|e| e.connectors.iter().find(|c| c.id == *connector))
                .is_some_and(|c| c.status == *status),
            Self::TxActive { evse } => transaction(*evse).is_some_and(|tx| tx.is_some()),
            Self::TxIdle { evse } => transaction(*evse).is_some_and(|tx| tx.is_none()),
            Self::TxCost {
                evse,
                transaction_id,
                total,
                final_cost,
            } => snapshot.evse(*evse).is_some_and(|e| {
                if *final_cost {
                    e.transaction.is_none()
                        && e.last_transaction.as_ref().is_some_and(|last| {
                            last.transaction_id == *transaction_id
                                && last.total_cost == Some(*total)
                        })
                } else {
                    e.transaction
                        .as_ref()
                        .is_some_and(|tx| tx.transaction_id == *transaction_id)
                        && e.total_cost == Some(*total)
                }
            }),
            Self::ChargingState { evse, state } => transaction(*evse)
                .flatten()
                .is_some_and(|tx| tx.charging_state == *state),
            Self::NoPendingMessages {} => snapshot.queued_events == 0,
            Self::CertificateInstalled {
                certificate_type, ..
            } => match requested {
                Some(leaf) => match certificate_type.as_str() {
                    "ChargingStationCertificate" => {
                        snapshot.installed_client_certificate == Some(leaf)
                    }
                    "V2GCertificate" => snapshot.installed_v2g_certificate == Some(leaf),
                    _ => false,
                },
                None => snapshot
                    .certificates
                    .iter()
                    .any(|certificate| certificate.kind == *certificate_type),
            },
        }
    }
}

impl sealed::Sealed for Station2Handle {
    fn basic_auth_boot(&self) -> Option<std::sync::Arc<str>> {
        self.watch_snapshot().borrow().basic_auth_boot.0.clone()
    }
}

impl ScenarioTarget for Station2Handle {
    fn protocol(&self) -> Protocol {
        station_protocol(self)
    }

    fn station_id(&self) -> String {
        self.snapshot().charge_point_id
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        Station2Handle::subscribe(self)
    }

    async fn wait_for(&self, step: &Step) -> Result<(), WaitFailure> {
        let Action::V201(action) = &step.action else {
            return Err(WaitFailure {
                reason: not_for_2_x(step, station_protocol(self)),
                expected: None,
            });
        };
        let Action2::WaitFor {
            condition,
            timeout_ms,
        } = &**action
        else {
            return Err(WaitFailure {
                reason: format!("`{}` is not a wait_for step", action.name()),
                expected: None,
            });
        };
        if matches!(
            condition,
            Condition2::BasicAuth { .. } | Condition2::ClientCertificate { .. }
        ) && self.config().ws_subprotocol != self.config().protocol.token()
        {
            return Err(WaitFailure {
                reason: "authentication checks require the WebSocket subprotocol of the selected OCPP version".to_owned(),
                expected: serde_json::to_value(condition).ok(),
            });
        }
        if matches!(
            condition,
            Condition2::BasicAuth {
                updated: Some(_),
                ..
            }
        ) && !self.config().bootstrap_basic_auth
        {
            return Err(WaitFailure {
                reason: "checking a password update requires a fresh station with \
                         --bootstrap-basic-auth and --no-persist"
                    .to_owned(),
                expected: serde_json::to_value(condition).ok(),
            });
        }
        let requested = condition
            .requested_leaf(true)
            .map_err(|reason| WaitFailure {
                reason,
                expected: None,
            })?;
        let mut rx = self.watch_snapshot();
        match (
            timeout(
                Duration::from_millis(*timeout_ms),
                rx.wait_for(|s| condition.holds(s, requested)),
            )
            .await,
            condition,
        ) {
            (Ok(Ok(snapshot)), _) => {
                drop(snapshot);
                Ok(())
            }
            (Ok(Err(_)), _) => Err(WaitFailure {
                reason: "station stopped".to_owned(),
                expected: None,
            }),
            (Err(_), Condition2::ClientCertificate { .. }) => {
                let expected = if requested.is_some() {
                    "the installed client certificate issued for the CSR"
                } else {
                    "a client certificate"
                };
                Err(WaitFailure {
                    reason: format!(
                        "timed out after {timeout_ms} ms waiting for a verified profile 3 connection using {expected}"
                    ),
                    expected: Some(
                        json!({"kind":"client_certificate", "require_installed": requested.is_some()}),
                    ),
                })
            }
            (
                Err(_),
                Condition2::CertificateInstalled {
                    certificate_type, ..
                },
            ) if requested.is_some() => Err(WaitFailure {
                reason: format!(
                    "timed out after {timeout_ms} ms waiting for the {certificate_type} issued for the CSR"
                ),
                expected: Some(
                    json!({"kind":"certificate_installed", "certificate_type":certificate_type, "require_issued":true}),
                ),
            }),
            (Err(_), _) => Err(WaitFailure {
                reason: format!("timed out after {timeout_ms} ms waiting for {condition:?}"),
                expected: serde_json::to_value(condition).ok(),
            }),
        }
    }

    async fn run_command_step(
        &self,
        step: &Step,
        tag: u64,
        evidence: &mut Evidence,
    ) -> Result<Option<Value>, String> {
        if let Action::Reply {
            call,
            result,
            error,
            times,
            delay_ms,
            ..
        } = &step.action
        {
            let protocol = station_protocol(self);
            let action = canonical_action(protocol, call)?;
            let registry = SchemaRegistry::for_protocol(protocol).ok();
            let reply = scripted_reply(
                tag,
                action,
                result.as_ref(),
                error.as_ref(),
                *times,
                *delay_ms,
                registry.as_deref(),
            )?;
            self.send_ticketed(Command2::ArmScriptedReply { reply }, &evidence.new_ticket())
                .await
                .map_err(|error| format!("reply: {error}"))?;
            return Ok(None);
        }
        let commands = to_commands(step, station_protocol(self))?;
        // Commands run in order; the first failure decides the step. The outcome of the last
        // one is the step's.
        let mut result = Ok(Outcome2::Done);
        for command in commands {
            // Outside a transaction `AdvanceMeter` already sent the reading; a sample would
            // repeat it. The snapshot is read after `AdvanceMeter` was answered: the actor
            // publishes after replying, so a snapshot read earlier can miss a transaction the
            // previous step started.
            if let Command2::SampleMeter { evse } = &command
                && self
                    .snapshot()
                    .evse(*evse)
                    .is_some_and(|evse| evse.transaction.is_none())
            {
                continue;
            }
            // Each command has its own ticket; the last one sent decides what the step reports
            // when it is cut short. A dropped step sends none of the commands after it.
            result = self.send_ticketed(command, &evidence.new_ticket()).await;
            if result.is_err() {
                break;
            }
        }
        check(step, result, evidence)
    }

    async fn clear_replies(&self) -> Option<Value> {
        // Never bounded or withdrawn: the actor answers at once, and a clear that is dropped
        // would leave the replies armed. A stopped station took its replies with it.
        match self.send(Command2::ClearScriptedReplies).await {
            Ok(Outcome2::Response { payload }) => Some(payload),
            _ => None,
        }
    }
}

/// The OCPP version of `station`: 2.1 or 2.0.1.
fn station_protocol(station: &Station2Handle) -> Protocol {
    if station.config().protocol == Protocol::V21 {
        Protocol::V21
    } else {
        Protocol::V201
    }
}

/// Failure reason of a step that is written for another protocol.
fn not_for_2_x(step: &Step, protocol: Protocol) -> String {
    format!(
        "`{}` is an OCPP 1.6 step; this station speaks OCPP {}",
        step.action.name(),
        protocol.ocpp_version()
    )
}

/// Canonical spelling of a CSMS command of `protocol` (case-insensitive), for a `reply` step.
fn canonical_action(protocol: Protocol, name: &str) -> Result<&'static str, String> {
    actions_for(protocol)
        .iter()
        .find(|info| info.direction.csms_may_send() && info.name.eq_ignore_ascii_case(name.trim()))
        .map(|info| info.name)
        .ok_or_else(|| {
            format!(
                "reply: unknown action `{}` (expected one of the CSMS commands, e.g. Reset)",
                vars::clip_text(name.trim())
            )
        })
}

fn evse_ref(id: u32) -> Result<Evse, String> {
    Ok(Evse {
        id: i32::try_from(id).map_err(|_| format!("`evse` {id} is out of range"))?,
        connector_id: None,
        custom_data: None,
    })
}

/// The commands a step sends, in order (variables already substituted).
fn to_commands(step: &Step, protocol: Protocol) -> Result<Vec<Command2>, String> {
    let action = match &step.action {
        Action::Connect {} => Command2::Connect,
        Action::Disconnect {} => Command2::Disconnect,
        Action::Reconnect {} => Command2::Reconnect,
        Action::Boot {} => Command2::Boot,
        Action::Heartbeat {} => Command2::Heartbeat,
        Action::SendRaw {
            call,
            payload,
            validate,
        } => Command2::SendRaw {
            action: call.clone(),
            payload: payload.clone(),
            validate: *validate,
        },
        Action::SetRule { .. } | Action::ClearRules { .. } | Action::RequestCertificate {} => {
            return Err(format!(
                "`{}` is not available for OCPP {}",
                step.action.name(),
                protocol.ocpp_version()
            ));
        }
        Action::V201(action) => return v201_commands(action),
        Action::Sleep { .. }
        | Action::SetTime { .. }
        | Action::WaitFor { .. }
        | Action::ExpectCall { .. }
        | Action::ExpectReply { .. }
        | Action::Reply { .. }
        | Action::Repeat { .. } => return Err("not a command".to_owned()),
        _ => return Err(not_for_2_x(step, protocol)),
    };
    Ok(vec![action])
}

#[allow(clippy::too_many_lines, reason = "one arm per step")]
fn v201_commands(action: &Action2) -> Result<Vec<Command2>, String> {
    Ok(match action.clone() {
        Action2::CheckSubprotocol {} => vec![Command2::CheckSubprotocol],
        Action2::PowerOff {} => vec![Command2::PowerOff],
        Action2::PowerOn {} => vec![Command2::PowerOn],
        Action2::Plug { evse } => vec![Command2::PlugIn { evse }],
        Action2::Unplug { evse } => vec![Command2::Unplug { evse }],
        Action2::EvReady { evse, ready } => vec![Command2::SetEvReady { evse, ready }],
        Action2::PlugLoose { evse } => vec![Command2::PlugLoose { evse }],
        Action2::UnplugStation { evse } => vec![Command2::UnplugStation { evse }],
        Action2::Park { evse } => vec![Command2::Park { evse }],
        Action2::Unpark { evse } => vec![Command2::Unpark { evse }],
        Action2::Authorize {
            id_token,
            token_type,
        } => vec![Command2::Authorize {
            id_token,
            token_type,
        }],
        Action2::StartTx {
            evse,
            id_token,
            token_type,
        } => vec![Command2::PresentToken {
            evse: Some(evse),
            id_token,
            token_type,
        }],
        Action2::PresentToken {
            evse,
            id_token,
            token_type,
        } => vec![Command2::PresentToken {
            evse,
            id_token,
            token_type,
        }],
        Action2::PresentMasterPass {
            id_token,
            token_type,
        } => {
            vec![Command2::PresentMasterPass {
                id_token,
                token_type,
            }]
        }
        Action2::SelectMasterPass { evse } => vec![Command2::SelectMasterPass { evse }],
        Action2::StopTx { evse, reason } => vec![Command2::StopTransaction { evse, reason }],
        Action2::Meter { evse, wh_delta } => vec![
            Command2::AdvanceMeter { evse, wh_delta },
            Command2::SampleMeter { evse },
        ],
        Action2::SetTransactionLimit {
            evse,
            max_energy_wh,
            max_time_s,
            max_cost,
        } => vec![Command2::SetTransactionLimit {
            evse,
            limit: TransactionLimit2 {
                max_energy_wh,
                max_time_s,
                max_cost,
            },
        }],
        Action2::ChargingState { evse, state } => {
            vec![Command2::SetChargingState { evse, state }]
        }
        Action2::Fault { evse, connector } => vec![Command2::Fault { evse, connector }],
        Action2::ClearFault { evse, connector } => {
            vec![Command2::ClearFault { evse, connector }]
        }
        Action2::StatusNotification { evse, connector } => {
            vec![Command2::StatusNotification { evse, connector }]
        }
        Action2::SetVariable {
            component,
            variable,
            value,
        } => {
            let evse = component.evse.map(evse_ref).transpose()?;
            vec![Command2::SetVariable {
                component: Component {
                    evse,
                    name: component.name,
                    instance: component.instance,
                    custom_data: None,
                },
                variable: crate::ocpp::v2::types::Variable {
                    name: variable.name,
                    instance: variable.instance,
                    custom_data: None,
                },
                value,
            }]
        }
        Action2::SecurityEvent {
            event_type,
            tech_info,
        } => vec![Command2::SendSecurityEvent {
            event_type,
            tech_info,
        }],
        Action2::DataTransfer {
            vendor_id,
            message_id,
            data,
        } => vec![Command2::DataTransfer {
            vendor_id,
            message_id,
            data,
        }],
        action @ (Action2::DerAlarm { .. }
        | Action2::OpenEventStream { .. }
        | Action2::CloseEventStream { .. }) => der_stream_commands(action)?,
        Action2::PayByCard {
            evse,
            psp_ref,
            details,
            settlement,
        } => vec![Command2::PayByCard {
            evse,
            psp_ref,
            details,
            settlement: settlement.unwrap_or_default(),
        }],
        Action2::ValidateVatNumber { vat_number, evse } => {
            vec![Command2::ValidateVatNumber { vat_number, evse }]
        }
        Action2::WebPaymentUrl {
            evse,
            max_energy_wh,
            max_time_s,
            max_cost,
        } => vec![Command2::WebPaymentUrl {
            evse,
            max_energy_wh,
            max_time_s,
            max_cost,
        }],
        Action2::BatteryIn {
            evse,
            serial,
            soc,
            soh,
            capacity_wh,
        } => vec![Command2::BatteryIn {
            evse,
            serial,
            soc,
            soh,
            capacity_wh,
        }],
        Action2::BatteryOut { evse } => vec![Command2::BatteryOut { evse }],
        Action2::BatterySwap {
            id_token,
            token_type,
            batteries,
            take,
        } => vec![Command2::BatterySwap {
            id_token,
            token_type,
            batteries,
            take,
        }],
        Action2::ExternalLimit {
            evse,
            limit,
            local_generation,
        } => vec![Command2::SetExternalLimit {
            evse,
            limit,
            local_generation,
        }],
        Action2::UpdateExternalLimit {
            evse,
            profile_id,
            limit,
            unit,
            local_generation,
            setpoint,
        } => vec![Command2::UpdateExternalLimit {
            evse,
            profile_id,
            limit,
            unit,
            local_generation,
            setpoint,
        }],
        Action2::ClearExternalLimit { evse } => vec![Command2::ClearExternalLimit { evse }],
        Action2::EvChargingNeeds {
            evse,
            departure_s,
            target_soc,
        } => vec![Command2::EvChargingNeeds {
            evse,
            departure_s,
            target_soc,
        }],
        Action2::WaitFor { .. } => return Err("not a command".to_owned()),
        Action2::RequestCertificate { certificate_type } => {
            vec![Command2::RequestCertificate { certificate_type }]
        }
        Action2::CertificateStatus {} => vec![Command2::CertificateStatus],
        Action2::EvCertificate {
            certificate_action,
            exi_request,
            schema_version,
            max_chains,
        } => vec![Command2::EvCertificate {
            action: certificate_action,
            exi_request,
            schema_version,
            max_chains,
        }],
    })
}

/// The commands of the OCPP 2.1 DER alarm and event stream steps.
fn der_stream_commands(action: Action2) -> Result<Vec<Command2>, String> {
    Ok(match action {
        Action2::DerAlarm {
            control_type,
            grid_event_fault,
            ended,
            extra_info,
        } => vec![Command2::DerAlarm {
            control_type,
            grid_event_fault,
            ended,
            extra_info,
        }],
        Action2::OpenEventStream {
            component,
            variable,
            evse,
            connector,
            instance,
            sample_s,
            interval,
            values,
        } => {
            let evse = evse
                .map(|id| {
                    let mut evse = evse_ref(id)?;
                    evse.connector_id = connector
                        .map(|c| {
                            i32::try_from(c).map_err(|_| format!("`connector` {c} is out of range"))
                        })
                        .transpose()?;
                    Ok::<_, String>(evse)
                })
                .transpose()?;
            vec![Command2::OpenEventStream {
                component: Component {
                    evse,
                    name: component,
                    instance: None,
                    custom_data: None,
                },
                variable: crate::ocpp::v2::types::Variable {
                    name: variable,
                    instance,
                    custom_data: None,
                },
                sample_s,
                interval,
                values,
            }]
        }
        Action2::CloseEventStream { id, remove_monitor } => {
            vec![Command2::CloseEventStream { id, remove_monitor }]
        }
        _ => return Err("not a DER or event stream step".to_owned()),
    })
}

/// The `status` an outcome carries, for `expect.status`.
fn outcome_status(action: &Action, outcome: &Outcome2) -> Option<String> {
    if matches!(action, Action::V201(step) if matches!(**step, Action2::SetTransactionLimit { .. }))
    {
        return match outcome {
            Outcome2::Done => Some("Accepted".to_owned()),
            Outcome2::Rejected { .. } => Some("Rejected".to_owned()),
            _ => None,
        };
    }
    match outcome {
        Outcome2::Authorized { status, .. } => Some(status.clone()),
        Outcome2::TransactionStarted { .. } => Some("Accepted".to_owned()),
        Outcome2::Response { payload } => payload
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    }
}

/// What a `capture` can read from the outcome of a step: the CALLRESULT payload, or for the
/// token steps (`authorize`, `start_tx`, `present_token`) a synthesized answer with the keys
/// `status`, `transaction_id` and `evse` (null when unknown).
fn answer(action: &Action, outcome: Outcome2) -> Option<Value> {
    let requested = match action {
        Action::V201(action) => match &**action {
            Action2::Authorize { .. } => Some(None),
            Action2::StartTx { evse, .. } => Some(Some(*evse)),
            Action2::PresentToken { evse, .. } => Some(*evse),
            _ => None,
        },
        _ => None,
    };
    match (outcome, requested) {
        (Outcome2::Response { payload }, _) => Some(payload),
        (
            Outcome2::TransactionStarted {
                evse,
                transaction_id,
            },
            Some(_),
        ) => Some(json!({
            "status": "Accepted",
            "transaction_id": transaction_id,
            "evse": evse,
        })),
        (Outcome2::Authorized { status, .. }, Some(evse)) => Some(json!({
            "status": status,
            "transaction_id": null,
            "evse": evse,
        })),
        _ => None,
    }
}

/// Checks the outcome of a step against its `expect`; returns what a `capture` may read.
fn check(
    step: &Step,
    result: Result<Outcome2, StationError>,
    evidence: &mut Evidence,
) -> Result<Option<Value>, String> {
    let name = step.action.name();
    let default = Expect::default();
    let expect = step.expect.as_ref().unwrap_or(&default);
    let outcome = match result {
        Err(_) if expect.error => return Ok(None),
        Err(error) => return Err(format!("{name}: {error}")),
        Ok(_) if expect.error => {
            return Err(format!("{name}: expected an error, but it succeeded"));
        }
        Ok(outcome) => outcome,
    };
    let (implicit, starts_transaction) = match &step.action {
        Action::V201(action) => (
            matches!(
                **action,
                Action2::Authorize { .. }
                    | Action2::StartTx { .. }
                    | Action2::SetTransactionLimit { .. }
                    | Action2::PayByCard { .. }
                    | Action2::BatterySwap { .. }
            ),
            matches!(**action, Action2::StartTx { .. }),
        ),
        _ => (false, false),
    };
    let wanted = match (&expect.status, implicit) {
        (Some(status), _) => Some(status.as_str()),
        (None, true) => Some("Accepted"),
        (None, false) => None,
    };
    if starts_transaction && wanted == Some("Accepted") {
        // An accepted token starts a transaction only once the start point is reached; a token
        // that ends a running authorization starts none either.
        let actual = match &outcome {
            Outcome2::Authorized { status, .. } if status == "Accepted" => Some("authorized"),
            Outcome2::Done => Some("done"),
            _ => None,
        };
        if let Some(actual) = actual {
            evidence.expected = Some(json!({"outcome": "transaction_started"}));
            evidence.actual = Some(actual.to_owned());
            return Err(format!(
                "{name}: the token was accepted, but no transaction started"
            ));
        }
    }
    if let Some(wanted) = wanted {
        match outcome_status(&step.action, &outcome) {
            Some(actual) if actual == wanted => {}
            Some(actual) => {
                evidence.expected = Some(Value::String(wanted.to_owned()));
                evidence.actual = Some(vars::clip_text(&actual));
                let reason = match &outcome {
                    Outcome2::Rejected { reason } => format!(" ({})", vars::clip_text(reason)),
                    _ => String::new(),
                };
                return Err(format!(
                    "{name}: expected status {wanted}, got {}{reason}",
                    vars::clip_text(&actual)
                ));
            }
            None => {
                evidence.expected = Some(Value::String(wanted.to_owned()));
                return Err(format!(
                    "{name}: expected status {wanted}, but the outcome carries none"
                ));
            }
        }
    }
    if let Some(wanted) = &expect.payload {
        match &outcome {
            Outcome2::Response { payload } if json_subset(wanted, payload) => {}
            Outcome2::Response { payload } => {
                let (wanted, payload) = (super::redacted(wanted), super::redacted(payload));
                evidence.expected = Some(wanted.clone());
                evidence.actual = Some(vars::clip_json(&payload));
                return Err(format!(
                    "{name}: response {} does not contain {}",
                    vars::clip_json(&payload),
                    vars::clip_json(&wanted)
                ));
            }
            _ => {
                return Err(format!(
                    "{name}: expected a response payload, the outcome has none"
                ));
            }
        }
    }
    Ok(answer(&step.action, outcome))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod security_tests {
    use super::*;
    use crate::StationConfig;
    use crate::scenario::parse_json_step;
    use rcgen::{CertificateParams, KeyPair};

    #[test]
    fn basic_auth_update_needs_evidence_for_the_current_link_and_boot() {
        let auth = |updated, current_boot| Condition2::BasicAuth {
            current_boot,
            updated,
        };
        let mut snapshot = Snapshot2::initial(&StationConfig::new("ws://127.0.0.1"));
        snapshot.connection = ConnectionState::Connected;
        snapshot.basic_auth = true;
        let initial = auth(Some(false), false);
        let updated = auth(Some(true), false);
        let boot = auth(Some(true), true);
        assert!(auth(None, false).holds(&snapshot, None));
        assert!(!initial.holds(&snapshot, None));
        assert!(!updated.holds(&snapshot, None));
        snapshot.basic_auth_updated = Some(false);
        assert!(initial.holds(&snapshot, None));
        assert!(!updated.holds(&snapshot, None));
        snapshot.basic_auth_updated = Some(true);
        assert!(!initial.holds(&snapshot, None));
        assert!(updated.holds(&snapshot, None));
        assert!(!boot.holds(&snapshot, None));
        snapshot.basic_auth_boot.0 = Some("boot".into());
        assert!(boot.holds(&snapshot, None));
        assert!(
            serde_json::to_value(&snapshot)
                .unwrap()
                .get("basic_auth_updated")
                .is_none()
        );
        snapshot.basic_auth = false;
        assert!(!boot.holds(&snapshot, None));
        snapshot.basic_auth = true;
        snapshot.connection = ConnectionState::Disconnected;
        assert!(!boot.holds(&snapshot, None));
    }

    #[test]
    fn basic_auth_update_requires_a_boolean_when_present() {
        for protocol in [Protocol::V201, Protocol::V21] {
            for value in [json!(false), json!(true), json!(null), json!("false")] {
                let step = json!({
                    "action":"wait_for",
                    "condition":{"kind":"basic_auth", "updated":value, "current_boot":true},
                });
                let parsed = parse_json_step(&step, protocol);
                assert_eq!(parsed.is_ok(), value.is_boolean());
                if let Ok(parsed) = parsed {
                    assert!(parsed.action.selects_current_boot());
                }
            }
        }
    }

    #[tokio::test]
    async fn basic_auth_update_explains_the_bootstrap_requirement() {
        let mut config = StationConfig::new("ws://127.0.0.1:1").without_persistence();
        config.protocol = Protocol::V201;
        config.ws_subprotocol = config.protocol.token().to_owned();
        let (station, task) = crate::station2::Station2::spawn(
            config,
            std::sync::Arc::new(crate::clock::SystemClock),
        );
        let step = parse_json_step(
            &json!({"action":"wait_for", "condition":{"kind":"basic_auth", "updated":false}}),
            Protocol::V201,
        )
        .unwrap();
        let error = station.wait_for(&step).await.unwrap_err();
        assert!(error.reason.contains("--bootstrap-basic-auth"));
        drop(station);
        timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn client_certificate_rejects_partial_and_invalid_inputs() {
        for protocol in [Protocol::V201, Protocol::V21] {
            for fields in [
                json!({"csr":"${request}"}),
                json!({"certificate_chain":"${chain}"}),
                json!({"csr":null,"certificate_chain":null}),
                json!({"csr":"","certificate_chain":"${chain}"}),
                json!({"csr":"invalid","certificate_chain":"invalid"}),
                json!({"csr":"a".repeat(5501),"certificate_chain":"${chain}"}),
            ] {
                let mut condition = fields;
                condition["kind"] = json!("client_certificate");
                let value = json!({"action":"wait_for", "condition":condition});
                assert!(parse_json_step(&value, protocol).is_err());
            }
        }
    }

    #[test]
    fn client_certificate_matches_the_active_installed_leaf_and_csr() {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::default();
        let csr = params.serialize_request(&key).unwrap().pem().unwrap();
        let leaf = params.self_signed(&key).unwrap();
        let expected = ClientCertificate::from_der(leaf.der());
        let condition = Condition2::ClientCertificate {
            csr: Some(csr),
            certificate_chain: Some(leaf.pem()),
            root_certificate: None,
        };
        let requested = condition.requested_leaf(true).unwrap();
        assert_eq!(requested, Some(expected));
        let mut snapshot = Snapshot2::initial(&StationConfig::new("wss://localhost"));
        snapshot.security_profile = 3;
        snapshot.connection = ConnectionState::Connected;
        snapshot.installed_client_certificate = requested;
        assert!(!condition.holds(&snapshot, requested));
        // Even a certificate for the same key can be an older issuance.
        let mut prior = CertificateParams::default();
        prior.serial_number = Some(42_u64.into());
        let prior = ClientCertificate::from_der(prior.self_signed(&key).unwrap().der());
        snapshot.client_certificate = Some(prior);
        assert!(!condition.holds(&snapshot, requested));
        snapshot.client_certificate = requested;
        assert!(condition.holds(&snapshot, requested));
        snapshot.installed_client_certificate = Some(prior);
        assert!(!condition.holds(&snapshot, requested));
        snapshot.installed_client_certificate = requested;
        snapshot.connection = ConnectionState::Disconnected;
        assert!(!condition.holds(&snapshot, requested));
        let wrong = Condition2::ClientCertificate {
            csr: Some(
                params
                    .serialize_request(&KeyPair::generate().unwrap())
                    .unwrap()
                    .pem()
                    .unwrap(),
            ),
            certificate_chain: Some(leaf.pem()),
            root_certificate: None,
        };
        assert!(wrong.requested_leaf(true).is_err());
    }
}
