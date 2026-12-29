//! Validate a station signing request and correlate the reply by frame ID.

use kirby_csms_core::{CheckedCsr, ConnectedSession, Direction, Frame, SecurityProfile};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

use super::{Runner, WirePosition, redacted, vars};

mod inventory;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
enum Status {
    Accepted,
    Rejected,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Accepted => "Accepted",
            Self::Rejected => "Rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Accepted,
    Reconnected,
    ListedV2g,
    ProtectedStation,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CsrCheck {
    response: Status,
    common_name: Option<String>,
    delivery: Option<Delivery>,
}

impl CsrCheck {
    pub(super) fn validate(&self, station: Option<&str>, calls: &[String]) -> Result<(), String> {
        if station.is_none_or(str::is_empty) || calls != ["SignCertificate"] {
            return Err(
                "`csr` requires `station` and only `call = \"SignCertificate\"`".to_owned(),
            );
        }
        if self.delivery.is_some() && self.response == Status::Rejected {
            return Err("`csr.delivery` requires `response = \"Accepted\"`".to_owned());
        }
        if self.common_name.as_deref() == Some("") {
            return Err("`csr.common_name` must not be empty".to_owned());
        }
        if self.delivery == Some(Delivery::ListedV2g) && self.common_name.is_none() {
            return Err("`listed_v2g` needs the SECC ID in `csr.common_name`".to_owned());
        }
        Ok(())
    }
}

impl Runner<'_> {
    pub(super) async fn check_csr(
        &mut self,
        station: &str,
        payload: &Value,
        check: &CsrCheck,
        end: Instant,
    ) -> Result<(), String> {
        let common_name = self.sub_opt(check.common_name.as_deref())?;
        self.validate_request(station, payload, check, common_name.as_deref(), end)
            .await
    }

    pub(super) async fn check_v2g_request(
        &mut self,
        station: &str,
        payload: &Value,
        secc: Option<&str>,
        end: Instant,
    ) -> Result<(), String> {
        // A reported identifier is literal, even if it looks like a variable.
        self.validate_request(
            station,
            payload,
            &CsrCheck {
                response: Status::Accepted,
                common_name: None,
                delivery: Some(Delivery::Accepted),
            },
            secc,
            end,
        )
        .await
    }

    async fn validate_request(
        &mut self,
        station: &str,
        payload: &Value,
        check: &CsrCheck,
        common_name: Option<&str>,
        end: Instant,
    ) -> Result<(), String> {
        let csr = payload
            .get("csr")
            .and_then(Value::as_str)
            .ok_or("missing CSR")?;
        let v2g = matches!(
            payload.get("certificateType").and_then(Value::as_str),
            Some("V2GCertificate" | "V2G20Certificate")
        );
        let request = CheckedCsr::from_pem(csr, v2g, common_name).map_err(|why| {
            self.evidence.expected =
                Some(json!({"csr":"a signed PEM request", "common_name":common_name}));
            self.evidence.actual = Some(why.to_owned());
            format!("SignCertificate: {why}")
        })?;
        let position = self
            .matched_wire
            .ok_or("SignCertificate is missing from the station history")?;
        let result = self.signing_reply(station, position, end).await?;
        self.expect_certificate_status(&result, "SignCertificate", check.response)?;
        let Some(delivery) = check.delivery else {
            return Ok(());
        };
        if v2g && delivery == Delivery::Reconnected {
            return Err(
                "a V2G certificate cannot establish the station's CSMS connection".to_owned(),
            );
        }
        if delivery == Delivery::ListedV2g && common_name.is_none_or(|id| id.trim().is_empty()) {
            return Err("`listed_v2g` needs a nonempty SECC ID".to_owned());
        }
        let (session, issued, expected) = if delivery == Delivery::Invalid {
            if self.handle.signs_certificates() {
                return Err(
                    "invalid certificate delivery needs automatic signing disabled".to_owned(),
                );
            }
            let session = self
                .handle
                .connected_session(station)
                .ok_or("station disconnected")?;
            (session, invalid_chain(payload), Status::Rejected)
        } else {
            let hold = self
                .deferred
                .remove(station)
                .ok_or("use defer_signing before triggering a certificate delivery")?;
            let (session, mut batch) = hold.issue(1)?;
            let issued = batch.pop().ok_or("no accepted signing request")?;
            if issued.get("requestId") != payload.get("requestId")
                || issued.get("certificateType") != payload.get("certificateType")
                || !issued["certificateChain"]
                    .as_str()
                    .is_some_and(|chain| request.matches_leaf(chain))
            {
                return Err("CertificateSigned does not match the signing request".to_owned());
            }
            (session, issued, Status::Accepted)
        };
        if session.id() != position.session || session.protocol_kind() != Some(self.protocol) {
            return Err("certificate delivery needs the original connection".to_owned());
        }
        if matches!(delivery, Delivery::ListedV2g | Delivery::ProtectedStation) {
            return self
                .check_inventory_delivery(&session, position, delivery, issued, end)
                .await;
        }
        let chain = issued["certificateChain"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let reply = self
            .send_certificate(&session, position, issued, expected, end)
            .await?;
        if delivery == Delivery::Reconnected {
            self.renewed_session(station, reply, &chain, end).await?;
        }
        Ok(())
    }

    async fn send_certificate(
        &mut self,
        session: &ConnectedSession,
        position: WirePosition,
        issued: Value,
        expected: Status,
        end: Instant,
    ) -> Result<WirePosition, String> {
        let (reply, response) = self
            .command_reply(session, "CertificateSigned", issued, None, end)
            .await?;
        self.expect_certificate_status(&response, "CertificateSigned", expected)?;
        position.require_later(Some(reply))
    }

    async fn renewed_session(
        &mut self,
        station: &str,
        response: WirePosition,
        chain: &str,
        end: Instant,
    ) -> Result<ConnectedSession, String> {
        let now = Instant::now();
        let grace = Duration::from_secs(3).min(end.saturating_duration_since(now) / 3);
        let mut close_at = Some(now + grace);
        loop {
            if let Some(session) =
                self.handle
                    .session_with_certificate(station, self.protocol, response.seq, chain)
            {
                return Ok(session);
            }
            if Instant::now() >= end {
                return Err(
                    "no mutual TLS reconnect with the issued certificate before the timeout"
                        .to_owned(),
                );
            }
            if close_at.is_some_and(|limit| Instant::now() >= limit) {
                // Some stations wait for the CSMS to release the original connection.
                let _ = self.handle.close_session(station, response.session);
                close_at = None;
            }
            if self.next_event(close_at.unwrap_or(end)).await.is_err() && close_at.is_none() {
                return Err(
                    "no mutual TLS reconnect with the issued certificate before the timeout"
                        .to_owned(),
                );
            }
        }
    }

    pub(super) async fn deliver_certificates(
        &mut self,
        station: &str,
        count: usize,
        min_accepted: usize,
        end: Instant,
    ) -> Result<(), String> {
        let hold = self
            .deferred
            .remove(station)
            .ok_or("no matching defer_signing for this station")?;
        let (mut session, payloads) = hold.issue(count)?;
        if session.protocol_kind() != Some(self.protocol) {
            return Err("station and script use different OCPP versions".to_owned());
        }
        let mut accepted = 0;
        for (index, payload) in payloads.into_iter().enumerate() {
            let client = payload
                .get("certificateType")
                .is_none_or(|t| t == "ChargingStationCertificate");
            let chain = payload
                .get("certificateChain")
                .and_then(Value::as_str)
                .ok_or("missing certificate chain")?
                .to_owned();
            let cursor = self.handle.frame_cursor();
            let budget = end.saturating_duration_since(Instant::now());
            let result = self
                .handle
                .call_session_timeout(&session, "CertificateSigned", payload, budget)
                .await;
            self.check_response(station, "CertificateSigned", &result)?;
            let position = if let Ok(frame) = &result {
                let position = self.mark_response(station, cursor, frame)?;
                if position.session != session.id() {
                    return Err("certificate answer arrived on a different connection".to_owned());
                }
                Some(position)
            } else {
                None
            };
            let response =
                super::check_answer(result, "CertificateSigned", None, false, &mut self.evidence)?;
            match response.get("status").and_then(Value::as_str) {
                Some("Accepted") => accepted += 1,
                Some("Rejected") => continue,
                _ => {
                    return Err(format!(
                        "CertificateSigned reply {} needs status Accepted or Rejected",
                        index + 1
                    ));
                }
            }
            if client
                && index + 1 < count
                && self.handle.security_profile() == SecurityProfile::MutualTls
            {
                // A station can close the old session immediately after its answer.
                session = self
                    .renewed_session(
                        station,
                        position.ok_or("missing certificate answer")?,
                        &chain,
                        end,
                    )
                    .await?;
            }
        }
        if accepted < min_accepted {
            self.evidence.expected = Some(json!({"min_accepted":min_accepted}));
            self.evidence.actual = Some(format!("{accepted} of {count} accepted"));
            return Err(format!(
                "expected at least {min_accepted} accepted certificates, got {accepted}"
            ));
        }
        Ok(())
    }

    async fn signing_reply(
        &mut self,
        station: &str,
        request: WirePosition,
        end: Instant,
    ) -> Result<Value, String> {
        const LOST: &str = "the SignCertificate exchange is missing from the station history";
        loop {
            let page = self
                .handle
                .history_since(station, Some(request.seq.saturating_sub(1)))
                .ok_or(LOST)?;
            let ((seq, entry), rest) = page.frames.split_first().ok_or(LOST)?;
            if *seq != request.seq || entry.frame.action() != Some("SignCertificate") {
                return Err(LOST.to_owned());
            }
            for (seq, reply) in rest {
                if reply.direction == Direction::Out
                    && reply.frame.id() == entry.frame.id()
                    && matches!(
                        reply.frame,
                        Frame::CallResult { .. } | Frame::CallError { .. }
                    )
                {
                    if self.handle.frame_session(station, *seq) != Some(request.session) {
                        return Err(
                            "SignCertificate reply came from a different connection".to_owned()
                        );
                    }
                    return match &reply.frame {
                        Frame::CallResult { payload, .. } => Ok(payload.clone()),
                        _ => Err("SignCertificate: received CALLERROR".to_owned()),
                    };
                }
            }
            self.next_event(end)
                .await
                .map_err(|()| "SignCertificate: no reply before the timeout")?;
        }
    }

    fn expect_certificate_status(
        &mut self,
        result: &Value,
        action: &str,
        expected: Status,
    ) -> Result<(), String> {
        if result.get("status").and_then(Value::as_str) == Some(expected.name()) {
            return Ok(());
        }
        self.evidence.expected = Some(json!({"status":expected.name()}));
        self.evidence.actual = Some(vars::clip_json(&redacted(result)));
        Err(format!("{action}: expected status {}", expected.name()))
    }
}

fn invalid_chain(request: &Value) -> Value {
    let mut invalid = json!({"certificateChain":"invalid test chain"});
    for key in ["certificateType", "requestId"] {
        if let Some(value) = request.get(key) {
            invalid[key] = value.clone();
        }
    }
    invalid
}

#[cfg(test)]
mod tests {
    #[test]
    fn invalid_delivery_echoes_only_the_fields_present_in_the_request() {
        for fields in [
            serde_json::json!({}),
            serde_json::json!({"certificateType":"ChargingStationCertificate"}),
            serde_json::json!({"requestId":0}),
        ] {
            let payload = super::invalid_chain(&fields);
            assert_eq!(payload.get("requestId"), fields.get("requestId"));
            assert_eq!(
                payload.get("certificateType"),
                fields.get("certificateType")
            );
        }
    }

    use super::super::Script;

    #[test]
    fn csr_options_require_one_station_and_one_signing_request() {
        let base = r#"name = "signing"
ocpp_version = "2.0.1"
[[steps]]
action = "wait_call"
station = "CP-1"
call = "SignCertificate"
csr = { response = "Accepted", delivery = "reconnected", common_name = "CP-1" }
"#;
        Script::from_toml(base).unwrap();
        for bad in [
            base.replace("station = \"CP-1\"", ""),
            base.replace(
                "\"SignCertificate\"",
                "[\"Heartbeat\", \"SignCertificate\"]",
            ),
            base.replace("SignCertificate", "Heartbeat"),
            base.replace("common_name = \"CP-1\"", "common_name = \"\""),
            base.replace("Accepted", "Rejected"),
            base.replace("reconnected", "listed_v2g")
                .replace(", common_name = \"CP-1\"", ""),
            base.replace("reconnected", "protected_station")
                .replace("common_name", "certificate_hash_data"),
            base.replace("reconnected", "done"),
            base.replace("delivery", "deliver"),
        ] {
            assert!(Script::from_toml(&bad).is_err(), "{bad}");
        }
    }
}
