//! Routes [`Command2`]s to the module that implements them.
//!
//! Completion rules follow the 1.6 station: state commands are answered as soon as the local
//! state changed, CALL commands when the CSMS answered or the CALL failed.

use super::actor::Station2Actor;
use super::command::{Command2, Outcome2};
use super::types::Reply2;
use crate::station::LogLevel;
use crate::ticket::{CommandState, CommandTicket, Deferred, SlotReady};

impl Station2Actor {
    /// Takes a command from a handle. A ticketed command whose answer waits on a CALL waits
    /// for its slot on the connection while there is one; every other command runs now,
    /// unless its ticket was withdrawn.
    pub(super) fn dispatch(
        &mut self,
        command: Command2,
        reply: Reply2,
        ticket: Option<CommandTicket>,
    ) {
        let Some(ticket) = ticket else {
            self.record_command(&command);
            self.execute(command, reply);
            return;
        };
        if command.awaits_call()
            && let Some(connection) = &self.link.conn
        {
            let deferred = Deferred {
                command,
                reply,
                ticket,
                generation: self.link.generation,
            };
            let withdrawn = self.deferrals.defer(connection, deferred);
            self.log_withdrawn(withdrawn.iter().map(|entry| &entry.command));
            return;
        }
        self.run_ticketed(command, reply, &ticket);
    }

    /// The connection granted or dropped the slot of a deferred command.
    pub(super) fn on_slot_ready(&mut self, ready: SlotReady) {
        let Some(entry) = self.deferrals.take(ready.key) else {
            return;
        };
        if entry.ticket.state() == CommandState::Withdrawn {
            self.log_withdrawn([&entry.command]);
            return;
        }
        if entry.generation != self.link.generation {
            self.dispatch(entry.command, entry.reply, Some(entry.ticket));
            return;
        }
        match (ready.received, &self.link.conn) {
            // CALLs were queued after the grant: wait for the queue to go idle again.
            (Some(received), Some(connection)) if connection.enqueued() != received => {
                let withdrawn = self.deferrals.defer(connection, entry);
                self.log_withdrawn(withdrawn.iter().map(|entry| &entry.command));
            }
            (Some(_), _) => self.run_ticketed(entry.command, entry.reply, &entry.ticket),
            // The link is closing: the command runs once it is gone.
            (None, _) => self.deferrals.park(entry),
        }
    }

    /// Runs, in arrival order, the deferred commands whose link went away.
    pub(super) fn redispatch_stale(&mut self) {
        for entry in self.deferrals.take_stale(self.link.generation) {
            self.dispatch(entry.command, entry.reply, Some(entry.ticket));
        }
    }

    fn run_ticketed(&mut self, command: Command2, reply: Reply2, ticket: &CommandTicket) {
        if ticket.start() {
            self.record_command(&command);
            self.execute(command, reply);
        } else {
            self.log_withdrawn([&command]);
        }
    }

    pub(super) fn log_withdrawn<'a>(&self, commands: impl IntoIterator<Item = &'a Command2>) {
        for command in commands {
            self.log(
                LogLevel::Info,
                format!(
                    "{} withdrawn: its request ended before it was sent",
                    command.name()
                ),
            );
        }
    }

    /// Runs one command; the answer goes to `reply` now or when the CSMS has answered.
    pub(super) fn execute(&mut self, command: Command2, reply: Reply2) {
        match command {
            Command2::Connect => self.cmd_connect(reply),
            Command2::Disconnect => self.cmd_disconnect(reply),
            Command2::CheckSubprotocol => self.cmd_check_subprotocol(reply),
            Command2::Reconnect => self.cmd_reconnect(reply),
            Command2::Boot => self.cmd_boot(reply),
            Command2::Heartbeat => self.cmd_heartbeat(reply),
            Command2::CancelCall { action } => {
                let result = self.cancel_call(&action).map(|()| Outcome2::Done);
                let _ = reply.send(result);
            }
            Command2::PresentToken {
                evse,
                id_token,
                token_type,
            } => self.cmd_present_token(evse, id_token, token_type, reply),
            Command2::PresentMasterPass {
                id_token,
                token_type,
            } => {
                self.present_master_pass(id_token, token_type, reply);
            }
            Command2::SelectMasterPass { evse } => {
                let _ = reply.send(self.select_master_pass(evse).map(|()| Outcome2::Done));
            }
            Command2::Authorize {
                id_token,
                token_type,
            } => self.cmd_authorize(id_token, token_type, reply),
            Command2::StopTransaction { evse, reason } => {
                self.cmd_stop_transaction(evse, reason, reply);
            }
            Command2::AdvanceMeter { evse, wh_delta } => {
                self.cmd_advance_meter(evse, wh_delta, reply);
            }
            Command2::SetChargingState { evse, state } => {
                self.cmd_set_charging_state(evse, state, reply);
            }
            Command2::Fault { evse, connector } => self.cmd_fault(evse, connector, reply),
            Command2::ClearFault { evse, connector } => {
                self.cmd_clear_fault(evse, connector, reply);
            }
            Command2::StatusNotification { evse, connector } => {
                self.cmd_status_notification(evse, connector, reply);
            }
            Command2::SendSecurityEvent {
                event_type,
                tech_info,
            } => self.cmd_send_security_event(event_type, tech_info, reply),
            Command2::DataTransfer {
                vendor_id,
                message_id,
                data,
            } => self.cmd_data_transfer(vendor_id, message_id, data, reply),
            Command2::SendRaw {
                action,
                payload,
                validate,
            } => self.cmd_send_raw(action, payload, validate, reply),
            Command2::SetVariable {
                component,
                variable,
                value,
            } => self.cmd_set_variable(component, variable, value, reply),
            Command2::SampleMeter { evse } => self.cmd_sample_meter(evse, reply),
            Command2::SetExternalLimit {
                evse,
                limit,
                local_generation,
            } => {
                self.cmd_set_external_limit(evse, &limit, local_generation, reply);
            }
            Command2::SetTransactionLimit { evse, limit } => {
                let _ = reply.send(Ok(self.set_transaction_limit(evse, limit)));
            }
            Command2::SetPriorityCharging { evse, activate } => {
                let _ = reply.send(self.set_priority_charging(evse, activate));
            }
            Command2::ClearExternalLimit { evse } => self.cmd_clear_external_limit(evse, reply),
            Command2::ArmScriptedReply { reply: scripted } => {
                self.cmd_arm_scripted_reply(scripted, reply);
            }
            Command2::ClearScriptedReplies => self.cmd_clear_scripted_replies(reply),
            // The actor loop stops the station before commands are executed.
            Command2::Shutdown => {
                let _ = reply.send(Ok(Outcome2::Done));
            }
            other => self.execute_hardware(other, reply),
        }
    }

    /// The physical controls of the simulated station.
    fn execute_hardware(&mut self, command: Command2, reply: Reply2) {
        match command {
            // The actor loop handles power loss and waits for power to return.
            Command2::PowerOff | Command2::PowerOn => {
                let reason = if self.protocol() == crate::ocpp::Protocol::V21 {
                    "the station is already on"
                } else {
                    "power interruptions require OCPP 2.1"
                };
                let _ = reply.send(Err(crate::error::StationError::InvalidState {
                    connector: None,
                    reason: reason.into(),
                }));
            }
            Command2::PlugIn { .. }
            | Command2::Unplug { .. }
            | Command2::PlugLoose { .. }
            | Command2::UnplugStation { .. }
            | Command2::SetEvReady { .. }
                if self.swap_refuses_cable().is_err() =>
            {
                let _ = reply.send(self.swap_refuses_cable().map(|()| Outcome2::Done));
            }
            Command2::PlugIn { evse } => self.cmd_plug_in(evse, reply),
            Command2::Unplug { evse } => self.cmd_unplug(evse, reply),
            Command2::SetEvReady { evse, ready } => {
                let _ = reply.send(self.set_ev_ready(evse, ready).map(|()| Outcome2::Done));
            }
            Command2::PlugLoose { evse } => {
                let _ = reply.send(self.plug_loose(evse).map(|()| Outcome2::Done));
            }
            Command2::UnplugStation { evse } => {
                let _ = reply.send(self.unplug_station(evse).map(|()| Outcome2::Done));
            }
            Command2::Park { evse } => self.cmd_park(evse, true, reply),
            Command2::Unpark { evse } => self.cmd_park(evse, false, reply),
            other => self.execute_device(other, reply),
        }
    }

    /// The external limit update (K29), payment (C), certificate (A, M), DER control (R),
    /// periodic event stream (N) and battery swap (S) commands.
    fn execute_device(&mut self, command: Command2, reply: Reply2) {
        match command {
            Command2::UpdateExternalLimit {
                evse,
                profile_id,
                limit,
                unit,
                local_generation,
                setpoint,
            } => self.cmd_update_external_limit(
                super::smart_charging::ExternalUpdate {
                    evse,
                    profile_id,
                    limit,
                    unit,
                    local_generation,
                    setpoint,
                },
                reply,
            ),
            Command2::PayByCard {
                evse,
                psp_ref,
                details,
                settlement,
            } => self.cmd_pay_by_card(evse, psp_ref, &details, settlement, reply),
            Command2::ValidateVatNumber { vat_number, evse } => {
                self.cmd_validate_vat_number(vat_number, evse, reply);
            }
            Command2::WebPaymentUrl {
                evse,
                max_energy_wh,
                max_time_s,
                max_cost,
            } => {
                let limit = super::TransactionLimit2 {
                    max_energy_wh,
                    max_time_s,
                    max_cost,
                };
                let _ = reply.send(self.web_payment_url(evse, limit));
            }
            Command2::RequestCertificate { certificate_type } => {
                self.cmd_request_certificate(certificate_type, reply);
            }
            Command2::CertificateStatus => self.request_certificate_status(Some(reply)),
            Command2::EvCertificate {
                action,
                exi_request,
                schema_version,
                max_chains,
            } => self.cmd_ev_certificate(action, exi_request, schema_version, max_chains, reply),
            Command2::DerAlarm {
                control_type,
                grid_event_fault,
                ended,
                extra_info,
            } => self.cmd_der_alarm(&control_type, &grid_event_fault, ended, extra_info, reply),
            Command2::OpenEventStream {
                component,
                variable,
                sample_s,
                interval,
                values,
            } => {
                let params = (interval, values);
                self.cmd_open_event_stream(component, variable, sample_s, params, reply);
            }
            Command2::CloseEventStream { id, remove_monitor } => {
                self.cmd_close_event_stream(id, remove_monitor, reply);
            }
            Command2::EvChargingNeeds {
                evse,
                departure_s,
                target_soc,
            } => self.cmd_ev_charging_needs(evse, departure_s, target_soc, reply),
            // OCPP 2.1 battery swap (S01-S04).
            command @ (Command2::BatteryIn { .. }
            | Command2::BatteryOut { .. }
            | Command2::BatterySwap { .. }) => self.execute_battery_swap(command, reply),
            // `execute` handles every other command.
            other => {
                let _ = reply.send(Err(crate::error::StationError::NotImplemented {
                    command: other.name(),
                }));
            }
        }
    }
}
