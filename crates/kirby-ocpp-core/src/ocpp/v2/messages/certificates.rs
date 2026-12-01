//! Certificate management (blocks A and M): `CertificateSigned`, `SignCertificate`,
//! `InstallCertificate`, `DeleteCertificate`, `GetInstalledCertificateIds`,
//! `GetCertificateStatus`, `Get15118EVCertificate` and the 2.1-only
//! `GetCertificateChainStatus`.
//!
//! Fields and values that only OCPP 2.1 defines are marked; a 2.0.1 connection rejects them by
//! schema before decoding.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ocpp::v2::types::{
    CertificateHashData, CertificateHashDataChain, CustomData, GetCertificateIdUse,
    OcspRequestData, StatusInfo, helpers, payload, wire_enum,
};

wire_enum! {
    /// What a signed certificate is for (`CertificateSigningUseEnumType`).
    CertificateSigningUse {
        ChargingStationCertificate = "ChargingStationCertificate",
        V2gCertificate = "V2GCertificate",
        /// OCPP 2.1.
        V2g20Certificate = "V2G20Certificate",
    }
}

wire_enum! {
    /// Result of `CertificateSigned` (`CertificateSignedStatusEnumType`).
    CertificateSignedStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
    }
}

wire_enum! {
    /// Result of `SignCertificate` (`GenericStatusEnumType`).
    SignCertificateStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
    }
}

wire_enum! {
    /// Kind of an installed root certificate (`InstallCertificateUseEnumType`).
    InstallCertificateUse {
        V2gRootCertificate = "V2GRootCertificate",
        MoRootCertificate = "MORootCertificate",
        ManufacturerRootCertificate = "ManufacturerRootCertificate",
        CsmsRootCertificate = "CSMSRootCertificate",
        /// OCPP 2.1.
        OemRootCertificate = "OEMRootCertificate",
    }
}

wire_enum! {
    /// Result of `InstallCertificate` (`InstallCertificateStatusEnumType`).
    InstallCertificateStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
        Failed = "Failed",
    }
}

wire_enum! {
    /// Result of `DeleteCertificate` (`DeleteCertificateStatusEnumType`).
    DeleteCertificateStatus {
        Accepted = "Accepted",
        Failed = "Failed",
        NotFound = "NotFound",
    }
}

wire_enum! {
    /// Result of `GetInstalledCertificateIds` (`GetInstalledCertificateStatusEnumType`).
    GetInstalledCertificateStatus {
        Accepted = "Accepted",
        NotFound = "NotFound",
    }
}

wire_enum! {
    /// Result of `GetCertificateStatus` (`GetCertificateStatusEnumType`).
    GetCertificateStatusResult {
        Accepted = "Accepted",
        Failed = "Failed",
    }
}

wire_enum! {
    /// Install or update an ISO 15118 contract certificate (`CertificateActionEnumType`).
    CertificateAction {
        Install = "Install",
        Update = "Update",
    }
}

wire_enum! {
    /// Result of `Get15118EVCertificate` (`Iso15118EVCertificateStatusEnumType`).
    Iso15118EvCertificateStatus {
        Accepted = "Accepted",
        Failed = "Failed",
    }
}

wire_enum! {
    /// Revocation source of `GetCertificateChainStatus` (`CertificateStatusSourceEnumType`,
    /// OCPP 2.1).
    CertificateStatusSource {
        Crl = "CRL",
        Ocsp = "OCSP",
    }
}

wire_enum! {
    /// Revocation status of one certificate (`CertificateStatusEnumType`, OCPP 2.1).
    CertificateStatus {
        Good = "Good",
        Revoked = "Revoked",
        Unknown = "Unknown",
        Failed = "Failed",
    }
}

payload! {
    /// `CertificateSigned.req`.
    CertificateSignedRequest {
        /// PEM chain, leaf first. Max 10000 characters.
        pub certificate_chain: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub certificate_type: Option<CertificateSigningUse>,
        /// OCPP 2.1: the `requestId` of the `SignCertificate` this answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<i32>,
    }
}

payload! {
    /// `CertificateSigned.conf`.
    CertificateSignedResponse {
        pub status: CertificateSignedStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

payload! {
    /// `SignCertificate.req`.
    SignCertificateRequest {
        /// PEM PKCS#10 request. Max 5500 characters.
        pub csr: String,
        /// Absent for a combined certificate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub certificate_type: Option<CertificateSigningUse>,
        /// OCPP 2.1: the V2G root the certificate should chain to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub hash_root_certificate: Option<CertificateHashData>,
        /// OCPP 2.1: echoed by the `CertificateSigned` that answers it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<i32>,
    }
}

payload! {
    /// `SignCertificate.conf`.
    SignCertificateResponse {
        pub status: SignCertificateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

payload! {
    /// `InstallCertificate.req`.
    InstallCertificateRequest {
        pub certificate_type: InstallCertificateUse,
        /// PEM certificate. Max 5500 characters in 2.0.1, 10000 in 2.1.
        pub certificate: String,
    }
}

payload! {
    /// `InstallCertificate.conf`.
    InstallCertificateResponse {
        pub status: InstallCertificateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

payload! {
    /// `DeleteCertificate.req`.
    DeleteCertificateRequest {
        pub certificate_hash_data: CertificateHashData,
    }
}

payload! {
    /// `DeleteCertificate.conf`.
    DeleteCertificateResponse {
        pub status: DeleteCertificateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

payload! {
    /// `GetInstalledCertificateIds.req`. No types means all types.
    GetInstalledCertificateIdsRequest {
        #[serde(default, skip_serializing_if = "helpers::omit_empty")]
        pub certificate_type: Option<Vec<GetCertificateIdUse>>,
    }
}

payload! {
    /// `GetInstalledCertificateIds.conf`.
    GetInstalledCertificateIdsResponse {
        pub status: GetInstalledCertificateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
        #[serde(default, skip_serializing_if = "helpers::omit_empty")]
        pub certificate_hash_data_chain: Option<Vec<CertificateHashDataChain>>,
    }
}

payload! {
    /// `GetCertificateStatus.req`.
    GetCertificateStatusRequest {
        pub ocsp_request_data: OcspRequestData,
    }
}

payload! {
    /// `GetCertificateStatus.conf`.
    GetCertificateStatusResponse {
        pub status: GetCertificateStatusResult,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
        /// Base64 DER `OCSPResponse`. Max 5500 characters in 2.0.1, 18000 in 2.1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ocsp_result: Option<String>,
    }
}

payload! {
    /// `Get15118EVCertificate.req`.
    Get15118EvCertificateRequest {
        /// Max 50 characters.
        #[serde(rename = "iso15118SchemaVersion")]
        pub iso15118_schema_version: String,
        pub action: CertificateAction,
        /// Base64 EXI request from the EV. Max 5600 characters in 2.0.1, 11000 in 2.1.
        pub exi_request: String,
        /// OCPP 2.1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub maximum_contract_certificate_chains: Option<i32>,
        /// OCPP 2.1: 1 to 8 eMAIDs, max 255 characters each.
        #[serde(rename = "prioritizedEMAIDs", default, skip_serializing_if = "helpers::omit_empty")]
        pub prioritized_emaids: Option<Vec<String>>,
    }
}

payload! {
    /// `Get15118EVCertificate.conf`.
    Get15118EvCertificateResponse {
        pub status: Iso15118EvCertificateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
        /// Base64 EXI response for the EV. Max 5600 characters in 2.0.1, 17000 in 2.1.
        pub exi_response: String,
        /// OCPP 2.1: contract certificates still to be fetched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub remaining_contracts: Option<i32>,
    }
}

payload! {
    /// One certificate of `GetCertificateChainStatus.req` (`CertificateStatusRequestInfoType`,
    /// OCPP 2.1).
    CertificateStatusRequestInfo {
        pub certificate_hash_data: CertificateHashData,
        pub source: CertificateStatusSource,
        /// 1 to 5 URLs, max 2000 characters each.
        pub urls: Vec<String>,
    }
}

payload! {
    /// `GetCertificateChainStatus.req` (OCPP 2.1).
    GetCertificateChainStatusRequest {
        /// 1 to 4 entries.
        pub certificate_status_requests: Vec<CertificateStatusRequestInfo>,
    }
}

payload! {
    /// One certificate of `GetCertificateChainStatus.conf` (`CertificateStatusType`,
    /// OCPP 2.1).
    CertificateStatusEntry {
        pub certificate_hash_data: CertificateHashData,
        pub source: CertificateStatusSource,
        pub status: CertificateStatus,
        #[serde(with = "helpers::ts")]
        pub next_update: DateTime<Utc>,
    }
}

payload! {
    /// `GetCertificateChainStatus.conf` (OCPP 2.1).
    GetCertificateChainStatusResponse {
        /// 1 to 4 entries.
        pub certificate_status: Vec<CertificateStatusEntry>,
    }
}

action! {
    /// `CertificateSigned` (CSMS -> station).
    CertificateSigned = "CertificateSigned", CertificateSignedRequest => CertificateSignedResponse, InboundAction
}
action! {
    /// `SignCertificate` (station -> CSMS).
    SignCertificate = "SignCertificate", SignCertificateRequest => SignCertificateResponse, OutboundAction
}
action! {
    /// `InstallCertificate` (CSMS -> station).
    InstallCertificate = "InstallCertificate", InstallCertificateRequest => InstallCertificateResponse, InboundAction
}
action! {
    /// `DeleteCertificate` (CSMS -> station).
    DeleteCertificate = "DeleteCertificate", DeleteCertificateRequest => DeleteCertificateResponse, InboundAction
}
action! {
    /// `GetInstalledCertificateIds` (CSMS -> station).
    GetInstalledCertificateIds = "GetInstalledCertificateIds", GetInstalledCertificateIdsRequest => GetInstalledCertificateIdsResponse, InboundAction
}
action! {
    /// `GetCertificateStatus` (station -> CSMS).
    GetCertificateStatus = "GetCertificateStatus", GetCertificateStatusRequest => GetCertificateStatusResponse, OutboundAction
}
action! {
    /// `Get15118EVCertificate` (station -> CSMS).
    Get15118EvCertificate = "Get15118EVCertificate", Get15118EvCertificateRequest => Get15118EvCertificateResponse, OutboundAction
}
action! {
    /// `GetCertificateChainStatus` (station -> CSMS, OCPP 2.1).
    GetCertificateChainStatus = "GetCertificateChainStatus", GetCertificateChainStatusRequest => GetCertificateChainStatusResponse, OutboundAction
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::ocpp::action::{Action, InboundAction, OutboundAction};
    use crate::ocpp::schema::PayloadKind;
    use crate::ocpp::v2::test_support::{check_action, check_enum};
    use crate::ocpp::v2::types::WireEnum;
    use crate::ocpp::{Protocol, SchemaRegistry};

    fn cd() -> Value {
        json!({"vendorId": "acme", "x": {"y": [1, null, "z"]}})
    }

    fn status_info() -> Value {
        json!({"customData": cd(), "reasonCode": "Reason", "additionalInfo": "detail"})
    }

    fn hash(serial: &str) -> Value {
        json!({
            "customData": cd(),
            "hashAlgorithm": "SHA256",
            "issuerNameHash": "a1b2",
            "issuerKeyHash": "c3d4",
            "serialNumber": serial
        })
    }

    /// Asserts that `fixture` is valid for the OCPP 2.1 schema of `A`'s `kind` payload,
    /// decodes into `T` and encodes back unchanged (for payloads with 2.1-only content).
    fn check_v21<A: Action, T: Serialize + DeserializeOwned>(kind: PayloadKind, fixture: &Value) {
        let validate = |registry: &SchemaRegistry| match kind {
            PayloadKind::Request => registry.validate_request(A::NAME, fixture),
            PayloadKind::Response => registry.validate_response(A::NAME, fixture),
        };
        let registry = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        validate(&registry)
            .unwrap_or_else(|e| panic!("{}: fixture invalid in 2.1: {e:?}", A::NAME));
        let typed: T = serde_json::from_value(fixture.clone())
            .unwrap_or_else(|e| panic!("{}: decode failed: {e}", A::NAME));
        let back = serde_json::to_value(&typed).unwrap();
        assert_eq!(&back, fixture, "{}: roundtrip changed the payload", A::NAME);
        // The 2.1-only content is refused by the 2.0.1 schema, if the action exists there.
        if let Ok(v201) = SchemaRegistry::for_protocol(Protocol::V201)
            && v201.knows_action(A::NAME)
        {
            assert!(
                validate(&v201).is_err(),
                "{}: expected a 2.1-only fixture",
                A::NAME
            );
        }
    }

    fn check_request_v21<A: Action>(fixture: &Value) {
        check_v21::<A, A::Req>(PayloadKind::Request, fixture);
    }

    fn check_response_v21<A: Action>(fixture: &Value) {
        check_v21::<A, A::Res>(PayloadKind::Response, fixture);
    }

    /// `E` lists exactly the values of definition `def` in the 2.1 schema `file` (for enums
    /// of 2.1-only actions).
    fn check_enum_v21<E: WireEnum>(file: &str, def: &str) {
        let path = format!("{}/schemas/ocpp21/{file}", env!("CARGO_MANIFEST_DIR"));
        let schema: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let expected: BTreeSet<String> = schema["definitions"][def]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let actual: BTreeSet<String> = E::ALL.iter().map(|v| v.as_str().to_owned()).collect();
        assert_eq!(actual, expected, "{file}#{def}");
    }

    #[test]
    fn enums_match_schema() {
        check_enum::<CertificateSigningUse>(
            "SignCertificateRequest.json",
            "CertificateSigningUseEnumType",
        );
        check_enum::<CertificateSigningUse>(
            "CertificateSignedRequest.json",
            "CertificateSigningUseEnumType",
        );
        check_enum::<CertificateSignedStatus>(
            "CertificateSignedResponse.json",
            "CertificateSignedStatusEnumType",
        );
        check_enum::<SignCertificateStatus>(
            "SignCertificateResponse.json",
            "GenericStatusEnumType",
        );
        check_enum::<InstallCertificateUse>(
            "InstallCertificateRequest.json",
            "InstallCertificateUseEnumType",
        );
        check_enum::<InstallCertificateStatus>(
            "InstallCertificateResponse.json",
            "InstallCertificateStatusEnumType",
        );
        check_enum::<DeleteCertificateStatus>(
            "DeleteCertificateResponse.json",
            "DeleteCertificateStatusEnumType",
        );
        check_enum::<GetCertificateIdUse>(
            "GetInstalledCertificateIdsResponse.json",
            "GetCertificateIdUseEnumType",
        );
        check_enum::<GetInstalledCertificateStatus>(
            "GetInstalledCertificateIdsResponse.json",
            "GetInstalledCertificateStatusEnumType",
        );
        check_enum::<GetCertificateStatusResult>(
            "GetCertificateStatusResponse.json",
            "GetCertificateStatusEnumType",
        );
        check_enum::<CertificateAction>(
            "Get15118EVCertificateRequest.json",
            "CertificateActionEnumType",
        );
        check_enum::<Iso15118EvCertificateStatus>(
            "Get15118EVCertificateResponse.json",
            "Iso15118EVCertificateStatusEnumType",
        );
        check_enum_v21::<CertificateStatusSource>(
            "GetCertificateChainStatusRequest.json",
            "CertificateStatusSourceEnumType",
        );
        check_enum_v21::<CertificateStatus>(
            "GetCertificateChainStatusResponse.json",
            "CertificateStatusEnumType",
        );
    }

    #[test]
    fn directions() {
        fn inbound<A: InboundAction>() -> &'static str {
            A::NAME
        }
        fn outbound<A: OutboundAction>() -> &'static str {
            A::NAME
        }
        assert_eq!(inbound::<CertificateSigned>(), "CertificateSigned");
        assert_eq!(inbound::<InstallCertificate>(), "InstallCertificate");
        assert_eq!(inbound::<DeleteCertificate>(), "DeleteCertificate");
        assert_eq!(
            inbound::<GetInstalledCertificateIds>(),
            "GetInstalledCertificateIds"
        );
        assert_eq!(outbound::<SignCertificate>(), "SignCertificate");
        assert_eq!(outbound::<GetCertificateStatus>(), "GetCertificateStatus");
        assert_eq!(outbound::<Get15118EvCertificate>(), "Get15118EVCertificate");
        assert_eq!(
            outbound::<GetCertificateChainStatus>(),
            "GetCertificateChainStatus"
        );
    }

    #[test]
    fn certificate_signed() {
        check_action::<CertificateSigned>(
            &json!({
                "customData": cd(),
                "certificateChain": "-----BEGIN CERTIFICATE-----",
                "certificateType": "V2GCertificate"
            }),
            &json!({"customData": cd(), "status": "Rejected", "statusInfo": status_info()}),
        );
        check_action::<CertificateSigned>(
            &json!({"certificateChain": "x"}),
            &json!({"status": "Accepted"}),
        );
        check_request_v21::<CertificateSigned>(&json!({
            "certificateChain": "x",
            "certificateType": "V2G20Certificate",
            "requestId": 7
        }));
        check_request_v21::<CertificateSigned>(&json!({"certificateChain": "x", "requestId": 7}));
    }

    #[test]
    fn sign_certificate() {
        check_action::<SignCertificate>(
            &json!({
                "customData": cd(),
                "csr": "-----BEGIN CERTIFICATE REQUEST-----",
                "certificateType": "ChargingStationCertificate"
            }),
            &json!({"customData": cd(), "status": "Accepted", "statusInfo": status_info()}),
        );
        check_action::<SignCertificate>(&json!({"csr": "x"}), &json!({"status": "Rejected"}));
        check_request_v21::<SignCertificate>(&json!({
            "customData": cd(),
            "csr": "x",
            "certificateType": "V2GCertificate",
            "hashRootCertificate": hash("1f"),
            "requestId": 3
        }));
    }

    #[test]
    fn install_certificate() {
        check_action::<InstallCertificate>(
            &json!({
                "customData": cd(),
                "certificateType": "CSMSRootCertificate",
                "certificate": "-----BEGIN CERTIFICATE-----"
            }),
            &json!({"customData": cd(), "status": "Failed", "statusInfo": status_info()}),
        );
        for kind in [
            "V2GRootCertificate",
            "MORootCertificate",
            "ManufacturerRootCertificate",
        ] {
            check_action::<InstallCertificate>(
                &json!({"certificateType": kind, "certificate": "x"}),
                &json!({"status": "Accepted"}),
            );
        }
        check_request_v21::<InstallCertificate>(
            &json!({"certificateType": "OEMRootCertificate", "certificate": "x"}),
        );
        // 2.1 allows 10000 characters, 2.0.1 5500.
        check_request_v21::<InstallCertificate>(&json!({
            "certificateType": "CSMSRootCertificate",
            "certificate": "A".repeat(10_000)
        }));
    }

    #[test]
    fn delete_certificate() {
        check_action::<DeleteCertificate>(
            &json!({"customData": cd(), "certificateHashData": hash("0")}),
            &json!({"customData": cd(), "status": "NotFound", "statusInfo": status_info()}),
        );
        check_action::<DeleteCertificate>(
            &json!({"certificateHashData": {
                "hashAlgorithm": "SHA512",
                "issuerNameHash": "n",
                "issuerKeyHash": "k",
                "serialNumber": "abc"
            }}),
            &json!({"status": "Accepted"}),
        );
    }

    #[test]
    fn get_installed_certificate_ids() {
        check_action::<GetInstalledCertificateIds>(
            &json!({
                "customData": cd(),
                "certificateType": ["V2GRootCertificate", "V2GCertificateChain"]
            }),
            &json!({
                "customData": cd(),
                "status": "Accepted",
                "statusInfo": status_info(),
                "certificateHashDataChain": [
                    {
                        "customData": cd(),
                        "certificateType": "V2GCertificateChain",
                        "certificateHashData": hash("10"),
                        "childCertificateHashData": [hash("11"), hash("12")]
                    },
                    {"certificateType": "CSMSRootCertificate", "certificateHashData": hash("13")}
                ]
            }),
        );
        check_action::<GetInstalledCertificateIds>(&json!({}), &json!({"status": "NotFound"}));
        check_request_v21::<GetInstalledCertificateIds>(
            &json!({"certificateType": ["OEMRootCertificate"]}),
        );
        check_response_v21::<GetInstalledCertificateIds>(&json!({
            "status": "Accepted",
            "certificateHashDataChain": [
                {"certificateType": "OEMRootCertificate", "certificateHashData": hash("1")}
            ]
        }));
    }

    #[test]
    fn empty_optional_arrays_are_omitted() {
        let request = GetInstalledCertificateIdsRequest {
            certificate_type: Some(Vec::new()),
            custom_data: None,
        };
        assert_eq!(serde_json::to_value(&request).unwrap(), json!({}));
    }

    #[test]
    fn get_certificate_status() {
        check_action::<GetCertificateStatus>(
            &json!({
                "customData": cd(),
                "ocspRequestData": {
                    "customData": cd(),
                    "hashAlgorithm": "SHA384",
                    "issuerNameHash": "n",
                    "issuerKeyHash": "k",
                    "serialNumber": "5",
                    "responderURL": "http://ocsp.example/"
                }
            }),
            &json!({
                "customData": cd(),
                "status": "Accepted",
                "statusInfo": status_info(),
                "ocspResult": "MIIB"
            }),
        );
        check_action::<GetCertificateStatus>(
            &json!({"ocspRequestData": {
                "hashAlgorithm": "SHA256",
                "issuerNameHash": "n",
                "issuerKeyHash": "k",
                "serialNumber": "5",
                "responderURL": "http://ocsp.example/"
            }}),
            &json!({"status": "Failed"}),
        );
    }

    #[test]
    fn get_15118_ev_certificate() {
        check_action::<Get15118EvCertificate>(
            &json!({
                "customData": cd(),
                "iso15118SchemaVersion": "urn:iso:15118:2:2013:MsgDef",
                "action": "Install",
                "exiRequest": "gAAA"
            }),
            &json!({
                "customData": cd(),
                "status": "Accepted",
                "statusInfo": status_info(),
                "exiResponse": "gBBB"
            }),
        );
        check_action::<Get15118EvCertificate>(
            &json!({"iso15118SchemaVersion": "v", "action": "Update", "exiRequest": "e"}),
            &json!({"status": "Failed", "exiResponse": ""}),
        );
        check_request_v21::<Get15118EvCertificate>(&json!({
            "iso15118SchemaVersion": "v",
            "action": "Install",
            "exiRequest": "e",
            "maximumContractCertificateChains": 2,
            "prioritizedEMAIDs": ["NL-ABC-123", "DE-XYZ-9"]
        }));
        check_response_v21::<Get15118EvCertificate>(&json!({
            "status": "Accepted",
            "exiResponse": "r",
            "remainingContracts": 1
        }));
    }

    #[test]
    fn get_certificate_chain_status() {
        check_request_v21::<GetCertificateChainStatus>(&json!({
            "customData": cd(),
            "certificateStatusRequests": [
                {
                    "customData": cd(),
                    "certificateHashData": hash("1"),
                    "source": "OCSP",
                    "urls": ["http://ocsp.example/"]
                },
                {"certificateHashData": hash("2"), "source": "CRL", "urls": ["http://a/", "http://b/"]}
            ]
        }));
        check_response_v21::<GetCertificateChainStatus>(&json!({
            "certificateStatus": [
                {
                    "customData": cd(),
                    "certificateHashData": hash("1"),
                    "source": "OCSP",
                    "status": "Revoked",
                    "nextUpdate": "2026-12-01T10:00:00.000Z"
                }
            ]
        }));
    }
}
