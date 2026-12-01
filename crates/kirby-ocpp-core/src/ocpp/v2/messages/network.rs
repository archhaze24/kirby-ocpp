//! `SetNetworkProfile` (B09), OCPP 2.0.1 and 2.1. The enumerations of the connection data
//! stay text: the schemas of the session already checked them, and 2.1 added values (the
//! `Any` interface, the `OCPP201` and `OCPP21` versions). The APN and VPN blocks stay JSON:
//! the station does not support them and only needs to know that they are there.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ocpp::v2::types::{CustomData, StatusInfo, payload, wire_enum};

wire_enum! {
    /// `SetNetworkProfileStatusEnumType`.
    SetNetworkProfileStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
        Failed = "Failed",
    }
}

/// `NetworkConnectionProfileType`. `basicAuthPassword` (2.1) is a secret: `Debug` masks it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkConnectionProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apn: Option<Value>,
    /// Required in 2.0.1, ignored in 2.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocpp_version: Option<String>,
    pub ocpp_interface: String,
    pub ocpp_transport: String,
    pub message_timeout: i64,
    pub ocpp_csms_url: String,
    pub security_profile: i64,
    /// OCPP 2.1: the Basic Auth user name and station identity of this profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// OCPP 2.1: the Basic Auth password of this profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basic_auth_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpn: Option<Value>,
    /// Vendor extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_data: Option<CustomData>,
}

impl std::fmt::Debug for NetworkConnectionProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkConnectionProfile")
            .field("ocpp_csms_url", &self.ocpp_csms_url)
            .field("security_profile", &self.security_profile)
            .field("identity", &self.identity)
            .field(
                "basic_auth_password",
                &self.basic_auth_password.as_ref().map(|_| "***"),
            )
            .finish_non_exhaustive()
    }
}

/// `SetNetworkProfileRequest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetNetworkProfileRequest {
    pub configuration_slot: i64,
    pub connection_data: NetworkConnectionProfile,
    /// Vendor extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_data: Option<CustomData>,
}

payload! {
    SetNetworkProfileResponse {
        pub status: SetNetworkProfileStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

action! {
    SetNetworkProfile = "SetNetworkProfile", SetNetworkProfileRequest => SetNetworkProfileResponse,
        InboundAction
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ocpp::Protocol;
    use crate::ocpp::action::Action;
    use crate::ocpp::schema::SchemaRegistry;

    fn roundtrip(protocol: Protocol, request: &Value, response: &Value) {
        let registry = SchemaRegistry::for_protocol(protocol).unwrap();
        registry
            .validate_request(SetNetworkProfile::NAME, request)
            .unwrap();
        registry
            .validate_response(SetNetworkProfile::NAME, response)
            .unwrap();
        let typed: SetNetworkProfileRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&typed).unwrap(), request);
        let typed: SetNetworkProfileResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&typed).unwrap(), response);
    }

    #[test]
    fn network_profile_payloads_validate_and_roundtrip() {
        roundtrip(
            Protocol::V201,
            &json!({"configurationSlot": 1, "connectionData": {
                "ocppVersion": "OCPP20", "ocppTransport": "JSON", "ocppInterface": "Wired0",
                "ocppCsmsUrl": "ws://csms/ocpp", "messageTimeout": 30, "securityProfile": 1,
                "apn": {"apn": "apn.example", "apnAuthentication": "AUTO"},
                "vpn": {"server": "s", "user": "u", "password": "p", "key": "k", "type": "IPSec"},
                "customData": {"vendorId": "v"}}}),
            &json!({"status": "Accepted"}),
        );
        roundtrip(
            Protocol::V21,
            &json!({"configurationSlot": 2, "connectionData": {
                "ocppTransport": "JSON", "ocppInterface": "Any",
                "ocppCsmsUrl": "wss://csms/ocpp", "messageTimeout": 30, "securityProfile": 2,
                "identity": "CP-2", "basicAuthPassword": "secret-password-1"}}),
            &json!({"status": "Rejected", "statusInfo": {"reasonCode": "InvalidConfSlot"}}),
        );
    }

    #[test]
    fn debug_masks_the_password() {
        let request: SetNetworkProfileRequest = serde_json::from_value(json!({
            "configurationSlot": 1, "connectionData": {
                "ocppTransport": "JSON", "ocppInterface": "Any", "ocppCsmsUrl": "ws://c/o",
                "messageTimeout": 30, "securityProfile": 1, "basicAuthPassword": "s3cr3t-value"}
        }))
        .unwrap();
        let text = format!("{request:?}");
        assert!(!text.contains("s3cr3t-value"), "{text}");
    }
}
