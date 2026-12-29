//! Check the inventory against the chain issued for the current signing request.

use chrono::Utc;
use kirby_csms_core::{ConnectedSession, Protocol, SecurityProfile};
use kirby_ocpp_core::ocpp::messages::{CertificateHashData, HashAlgorithm};
use kirby_ocpp_core::pki::x509::{ParsedCert, hash_data, parse_pem_chain, same_hash};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Delivery, Runner, Status, WirePosition, redacted, vars};

#[cfg(test)]
mod tests;

const LIST: &str = "GetInstalledCertificateIds";
const ROOT: &str = "CSMSRootCertificate";
const V2G: &str = "V2GCertificateChain";

/// A station can choose any of the three algorithms for each entry.
struct Identifiers([CertificateHashData; 3]);

impl Identifiers {
    fn new(cert: &ParsedCert, issuer: &ParsedCert) -> Self {
        use HashAlgorithm::{Sha256, Sha384, Sha512};
        Self([Sha256, Sha384, Sha512].map(|alg| hash_data(cert, Some(issuer), alg)))
    }

    fn sha256(&self) -> &CertificateHashData {
        &self.0[0]
    }

    fn matches(&self, value: &Value) -> bool {
        CertificateHashData::deserialize(value).is_ok_and(|reported| {
            !reported.serial_number.is_empty() && self.0.iter().any(|id| same_hash(id, &reported))
        })
    }
}

struct IssuedChain {
    leaf: Identifiers,
    children: Vec<Identifiers>,
    root: Identifiers,
}

impl IssuedChain {
    fn parse(pem: &str) -> Result<Self, String> {
        let certs = parse_pem_chain(pem)?;
        let Some((root, issued)) = certs.split_last() else {
            return Err("missing signing chain".to_owned());
        };
        if !root.is_self_signed() || !(1..=5).contains(&issued.len()) {
            return Err("use a complete signing chain with up to four intermediate CAs and a self-signed root".to_owned());
        }
        let now = Utc::now();
        if !certs.iter().all(|cert| cert.valid_at(now)) {
            return Err("the signing chain contains an expired or future certificate".to_owned());
        }
        let root = Identifiers::new(root, root);
        let mut ids = Vec::new();
        for (cert, issuer) in issued.iter().zip(certs.iter().skip(1)) {
            if cert.is_self_signed() || !cert.issued_by_name(issuer) || !cert.signed_by(issuer) {
                return Err("each certificate must be signed by the next issuer".to_owned());
            }
            ids.push(Identifiers::new(cert, issuer));
        }
        let mut ids = ids.into_iter();
        let leaf = ids.next().ok_or("missing issued certificate")?;
        if same_hash(leaf.sha256(), root.sha256()) {
            return Err("the issued certificate and test root have the same ID".to_owned());
        }
        Ok(Self {
            leaf,
            children: ids.collect(),
            root,
        })
    }

    fn lists_v2g(&self, entries: &[Value]) -> bool {
        let [entry] = entries else {
            return false;
        };
        if entry["certificateType"] != V2G || !self.leaf.matches(&entry["certificateHashData"]) {
            return false;
        }
        let Some(children) = entry["childCertificateHashData"].as_array() else {
            return false;
        };
        if children.len() != self.children.len() || children.is_empty() {
            return false;
        }
        // Every intermediate must appear exactly once, in any order.
        let mut remaining: Vec<_> = self.children.iter().collect();
        for child in children {
            let Some(index) = remaining.iter().position(|id| id.matches(child)) else {
                return false;
            };
            remaining.swap_remove(index);
        }
        true
    }

    fn has_test_root(&self, entries: &[Value]) -> bool {
        let mut found = false;
        for entry in entries {
            let id = &entry["certificateHashData"];
            let children = entry.get("childCertificateHashData");
            if self.leaf.matches(id)
                || children
                    .and_then(Value::as_array)
                    .is_some_and(|ids| ids.iter().any(|child| self.leaf.matches(child)))
            {
                return false;
            }
            if entry["certificateType"] == ROOT {
                if found || !self.root.matches(id) || children.is_some() {
                    return false;
                }
                found = true;
            }
        }
        found
    }
}

fn entries(response: &Value) -> &[Value] {
    response["certificateHashDataChain"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

impl Runner<'_> {
    pub(super) async fn check_inventory_delivery(
        &mut self,
        session: &ConnectedSession,
        request: WirePosition,
        delivery: Delivery,
        issued: Value,
        end: Instant,
    ) -> Result<(), String> {
        let v2g = delivery == Delivery::ListedV2g;
        let kind = if v2g {
            "V2GCertificate"
        } else {
            "ChargingStationCertificate"
        };
        if self.protocol == Protocol::V16 || issued["certificateType"] != kind {
            return Err(format!("this check needs an OCPP 2.x {kind} request"));
        }
        let pem = issued["certificateChain"]
            .as_str()
            .ok_or("missing issued chain")?
            .to_owned();
        let chain = IssuedChain::parse(&pem)?;
        if v2g {
            if chain.children.is_empty() {
                return Err("listed_v2g requires an intermediate CA and its root".to_owned());
            }
        } else {
            self.prepare_test_root(session, &chain, &pem, end).await?;
        }
        let signed = self
            .send_certificate(session, request, issued, Status::Accepted, end)
            .await?;
        if v2g {
            let (listed, response) = self
                .command_reply(
                    session,
                    LIST,
                    json!({"certificateType":[V2G]}),
                    Some("Accepted"),
                    end,
                )
                .await?;
            signed.require_later(Some(listed))?;
            if !chain.lists_v2g(entries(&response)) {
                self.evidence.expected = Some(json!({"certificateHashDataChain":[{
                    "certificateType":V2G,
                    "certificateHashData":chain.leaf.sha256(),
                    "childCertificateHashData":chain.children.iter().map(Identifiers::sha256).collect::<Vec<_>>()
                }]}));
                self.evidence.actual = Some(vars::clip_json(&redacted(&response)));
                return Err(format!(
                    "{LIST}: expected one chain with the issued V2G leaf and every intermediate CA"
                ));
            }
            return Ok(());
        }
        let renewed = self
            .renewed_session(session.station(), signed, &pem, end)
            .await?;
        self.check_protected_leaf(&renewed, &chain, end).await
    }

    async fn prepare_test_root(
        &mut self,
        session: &ConnectedSession,
        chain: &IssuedChain,
        pem: &str,
        end: Instant,
    ) -> Result<(), String> {
        if self.handle.security_profile() != SecurityProfile::MutualTls
            || !self.handle.is_direct_loopback(session)
            || self
                .handle
                .accepted_boot(session.station(), self.protocol)
                .is_none_or(|(id, _)| id != session.id())
        {
            return Err(
                "protected_station requires a fresh profile 3 boot on direct loopback".to_owned(),
            );
        }
        let (_, response) = self
            .command_reply(session, LIST, json!({"certificateType":[ROOT]}), None, end)
            .await?;
        if response["status"] == "Accepted"
            && entries(&response).len() == 1
            && chain.has_test_root(entries(&response))
        {
            return Ok(());
        }
        if response["status"] != "NotFound" || response.get("certificateHashDataChain").is_some() {
            return Err(
                "protected_station needs an empty CSMS root store or only the signing root"
                    .to_owned(),
            );
        }
        // The signer emits one normalized PEM block per certificate, root last.
        let root = pem
            .rfind("-----BEGIN CERTIFICATE-----")
            .and_then(|start| pem.get(start..))
            .ok_or("missing test root")?;
        self.accepted_command(
            session,
            "InstallCertificate",
            json!({
                "certificateType":ROOT, "certificate":root
            }),
            end,
        )
        .await?;
        Ok(())
    }

    async fn check_protected_leaf(
        &mut self,
        renewed: &ConnectedSession,
        chain: &IssuedChain,
        end: Instant,
    ) -> Result<(), String> {
        if !self.handle.is_direct_loopback(renewed) {
            return Err("the renewed connection must use direct loopback".to_owned());
        }
        let (listed, response) = self
            .command_reply(renewed, LIST, json!({}), Some("Accepted"), end)
            .await?;
        let all = entries(&response);
        if !chain.has_test_root(all) {
            self.evidence.expected = Some(json!({
                "certificateType":ROOT, "certificateHashData":chain.root.sha256()
            }));
            self.evidence.actual = Some(vars::clip_json(&redacted(&response)));
            return Err(format!(
                "{LIST}: expected the signing root and no entry for the station leaf"
            ));
        }
        // Only the freshly issued leaf can be a target. The listing supplies no IDs.
        let (deleted, response) = self
            .command_reply(
                renewed,
                "DeleteCertificate",
                json!({
                    "certificateHashData":chain.leaf.sha256()
                }),
                None,
                end,
            )
            .await?;
        listed.require_later(Some(deleted))?;
        if !matches!(response["status"].as_str(), Some("Failed" | "NotFound")) {
            self.evidence.expected = Some(json!({"status":{"$in":["Failed","NotFound"]}}));
            self.evidence.actual = Some(vars::clip_json(&redacted(&response)));
            return Err(
                "DeleteCertificate: expected Failed or NotFound for the active station leaf"
                    .to_owned(),
            );
        }
        Ok(())
    }
}
