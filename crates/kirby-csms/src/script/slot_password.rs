//! Disposable profile 2 passwords for an unused slot on a loopback simulator.

use kirby_csms_core::{ConnectedSession, Protocol, SecurityProfile};
use serde_json::Value;
use url::{Host, Url};

use super::Runner;

const NEEDS_SLOT: &str =
    "generate_slot_password needs one NetworkConfiguration slot with a loopback URL and profile 2";
const EMPTY: &str = "supply one empty BasicAuthPassword attribute for generate_slot_password";

impl Runner<'_> {
    pub(super) fn slot_password(
        &self,
        station: &str,
        call: &str,
        payload: &mut Value,
    ) -> Result<ConnectedSession, String> {
        let session = self
            .handle
            .connected_session(station)
            .ok_or("station disconnected")?;
        if self.protocol != Protocol::V21
            || session.protocol_kind() != Some(self.protocol)
            || self.handle.security_profile() != SecurityProfile::BasicAuthTls
            || self.handle.show_secrets()
            || !self.handle.is_direct_loopback(&session)
        {
            return Err("generate_slot_password needs OCPP 2.1 on a loopback profile 2 listener with no proxy and secret logging off".to_owned());
        }
        let target = placeholder(call, payload)?;
        *target = Value::String(uuid::Uuid::new_v4().simple().to_string());
        Ok(session)
    }
}

fn loopback(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| Url::parse(s).ok())
        .is_some_and(|url| {
            matches!(url.scheme(), "ws" | "wss")
                && url.username().is_empty()
                && url.password().is_none()
                && match url.host() {
                    Some(Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                }
        })
}

fn placeholder<'a>(call: &str, payload: &'a mut Value) -> Result<&'a mut Value, &'static str> {
    if call == "SetNetworkProfile" {
        if payload["configurationSlot"].as_u64().is_none_or(|n| n == 0) {
            return Err(NEEDS_SLOT);
        }
        let data = payload.get_mut("connectionData").ok_or(NEEDS_SLOT)?;
        if data["securityProfile"] != 2
            || !loopback(&data["ocppCsmsUrl"])
            || data.get("basicAuthPassword").is_some()
        {
            return Err(
                "generate_slot_password needs a loopback profile 2 connectionData without basicAuthPassword",
            );
        }
        return Ok(&mut data["basicAuthPassword"]);
    }
    let rows = payload
        .get_mut("setVariableData")
        .and_then(Value::as_array_mut)
        .ok_or(NEEDS_SLOT)?;
    let mut slot = None;
    let mut names = std::collections::BTreeSet::new();
    let mut target = None;
    for (i, row) in rows.iter().enumerate() {
        let component = &row["component"];
        let instance = component["instance"].as_str().ok_or(NEEDS_SLOT)?;
        let name = row["variable"]["name"].as_str().ok_or(NEEDS_SLOT)?;
        if component["name"] != "NetworkConfiguration"
            || component.get("evse").is_some()
            || instance.parse::<u32>().ok().is_none_or(|n| n == 0)
            || slot.replace(instance).is_some_and(|s| s != instance)
            || !names.insert(name)
        {
            return Err(NEEDS_SLOT);
        }
        let value = &row["attributeValue"];
        match name {
            "OcppCsmsUrl" if !loopback(value) => return Err(NEEDS_SLOT),
            "SecurityProfile" if value != "2" => return Err(NEEDS_SLOT),
            "BasicAuthPassword" if value == "" => target = Some(i),
            "BasicAuthPassword" => return Err(EMPTY),
            _ => {}
        }
    }
    if !names.contains("OcppCsmsUrl") || !names.contains("SecurityProfile") {
        return Err(NEEDS_SLOT);
    }
    rows.get_mut(target.ok_or(EMPTY)?)
        .and_then(|row| row.get_mut("attributeValue"))
        .ok_or(EMPTY)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn generated_passwords_are_confined_to_one_test_slot() {
        let entry = |name, value| {
            json!({"component":{"name":"NetworkConfiguration","instance":"1"},
            "variable":{"name":name}, "attributeValue":value})
        };
        let data = json!({"setVariableData":[
            entry("OcppCsmsUrl", "ws://127.0.0.1:8000/"),
            entry("SecurityProfile","2"),
            entry("BasicAuthPassword",""),
        ]});
        assert!(placeholder("SetVariables", &mut data.clone()).is_ok());
        for (path, value) in [
            ("/setVariableData/0/attributeValue", "wss://remote.invalid/"),
            ("/setVariableData/1/attributeValue", "1"),
            ("/setVariableData/2/attributeValue", "already set"),
            ("/setVariableData/2/component/name", "SecurityCtrlr"),
            ("/setVariableData/2/component/instance", "2"),
        ] {
            let mut other = data.clone();
            *other.pointer_mut(path).unwrap() = json!(value);
            assert!(placeholder("SetVariables", &mut other).is_err());
        }
        let mut profile = json!({"configurationSlot":1, "connectionData":{
            "ocppCsmsUrl":"wss://[::1]:8000/", "securityProfile":2}});
        assert!(placeholder("SetNetworkProfile", &mut profile).is_ok());
        assert!(placeholder("SetNetworkProfile", &mut profile).is_err());
        assert!(!loopback(&json!("ws://localhost/")));
    }
}
