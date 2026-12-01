//! OCPP 2.1 DER control (R04, R05): `SetDERControl`, `GetDERControl`, `ClearDERControl`,
//! `ReportDERControl`, `NotifyDERStartStop` and `NotifyDERAlarm`. Control bodies stay JSON
//! values: the station keeps them as received and reports them back unchanged.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ocpp::v2::types::{CustomData, StatusInfo, payload, wire_enum};

wire_enum! {
    DerControlStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
        NotSupported = "NotSupported",
        NotFound = "NotFound",
    }
}

payload! {
    SetDerControlRequest {
        pub is_default: bool,
        pub control_id: String,
        pub control_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub curve: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub enter_service: Option<Value>,
        #[serde(default, rename = "fixedPFAbsorb", skip_serializing_if = "Option::is_none")]
        pub fixed_pf_absorb: Option<Value>,
        #[serde(default, rename = "fixedPFInject", skip_serializing_if = "Option::is_none")]
        pub fixed_pf_inject: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub fixed_var: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub freq_droop: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub gradient: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub limit_max_discharge: Option<Value>,
    }
}

payload! {
    SetDerControlResponse {
        pub status: DerControlStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub superseded_ids: Option<Vec<String>>,
    }
}

action! {
    SetDerControl = "SetDERControl", SetDerControlRequest => SetDerControlResponse, InboundAction
}

payload! {
    GetDerControlRequest {
        pub request_id: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub is_default: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub control_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub control_id: Option<String>,
    }
}

payload! {
    GetDerControlResponse {
        pub status: DerControlStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

action! {
    GetDerControl = "GetDERControl", GetDerControlRequest => GetDerControlResponse, InboundAction
}

payload! {
    ClearDerControlRequest {
        pub is_default: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub control_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub control_id: Option<String>,
    }
}

payload! {
    ClearDerControlResponse {
        pub status: DerControlStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

action! {
    ClearDerControl = "ClearDERControl", ClearDerControlRequest => ClearDerControlResponse, InboundAction
}

payload! {
    /// The `*GetType` arrays hold JSON objects as the schema shapes them.
    ReportDerControlRequest {
        pub request_id: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub tbc: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub curve: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub enter_service: Option<Vec<Value>>,
        #[serde(default, rename = "fixedPFAbsorb", skip_serializing_if = "Option::is_none")]
        pub fixed_pf_absorb: Option<Vec<Value>>,
        #[serde(default, rename = "fixedPFInject", skip_serializing_if = "Option::is_none")]
        pub fixed_pf_inject: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub fixed_var: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub freq_droop: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub gradient: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub limit_max_discharge: Option<Vec<Value>>,
    }
}

payload! {
    ReportDerControlResponse {}
}

action! {
    ReportDerControl = "ReportDERControl", ReportDerControlRequest => ReportDerControlResponse, OutboundAction
}

payload! {
    NotifyDerStartStopRequest {
        pub control_id: String,
        pub started: bool,
        pub timestamp: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub superseded_ids: Option<Vec<String>>,
    }
}

payload! {
    NotifyDerStartStopResponse {}
}

action! {
    NotifyDerStartStop = "NotifyDERStartStop", NotifyDerStartStopRequest => NotifyDerStartStopResponse, OutboundAction
}

payload! {
    NotifyDerAlarmRequest {
        pub control_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub grid_event_fault: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub alarm_ended: Option<bool>,
        pub timestamp: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub extra_info: Option<String>,
    }
}

payload! {
    NotifyDerAlarmResponse {}
}

action! {
    NotifyDerAlarm = "NotifyDERAlarm", NotifyDerAlarmRequest => NotifyDerAlarmResponse, OutboundAction
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ocpp::Protocol;
    use crate::ocpp::action::Action;
    use crate::ocpp::schema::SchemaRegistry;

    fn roundtrip<A: Action>(request: &Value, response: &Value) {
        let registry = SchemaRegistry::for_protocol(Protocol::V21).unwrap();
        registry.validate_request(A::NAME, request).unwrap();
        registry.validate_response(A::NAME, response).unwrap();
        let typed: A::Req = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(
            &serde_json::to_value(&typed).unwrap(),
            request,
            "{}",
            A::NAME
        );
        let typed: A::Res = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(
            &serde_json::to_value(&typed).unwrap(),
            response,
            "{}",
            A::NAME
        );
    }

    #[test]
    fn der_payloads_validate_and_roundtrip() {
        let fixed = json!({"priority": 1, "displacement": 0.9, "excitation": true});
        roundtrip::<SetDerControl>(
            &json!({"isDefault": true, "controlId": "a", "controlType": "FixedPFAbsorb",
                "fixedPFAbsorb": fixed, "customData": {"vendorId": "v"}}),
            &json!({"status": "Accepted", "supersededIds": ["b"],
                "statusInfo": {"reasonCode": "x"}}),
        );
        roundtrip::<GetDerControl>(
            &json!({"requestId": 1, "isDefault": false, "controlType": "FreqDroop", "controlId": "a"}),
            &json!({"status": "NotFound"}),
        );
        roundtrip::<ClearDerControl>(
            &json!({"isDefault": false, "controlType": "FreqDroop", "controlId": "a"}),
            &json!({"status": "NotSupported"}),
        );
        roundtrip::<ReportDerControl>(
            &json!({"requestId": 1, "tbc": true, "fixedPFInject": [
                {"id": "a", "isDefault": true, "isSuperseded": false, "fixedPF": fixed}]}),
            &json!({}),
        );
        roundtrip::<NotifyDerStartStop>(
            &json!({"controlId": "a", "started": true, "timestamp": "2026-01-01T00:00:00Z",
                "supersededIds": ["b"]}),
            &json!({}),
        );
        roundtrip::<NotifyDerAlarm>(
            &json!({"controlType": "FreqDroop", "gridEventFault": "OverFrequency",
                "alarmEnded": true, "timestamp": "2026-01-01T00:00:00Z", "extraInfo": "x"}),
            &json!({}),
        );
    }
}
