//! OCPP 2.1 periodic event streams (N11.FR.03, N12-N15): `OpenPeriodicEventStream`,
//! `ClosePeriodicEventStream`, `GetPeriodicEventStream`, `AdjustPeriodicEventStream` and the
//! SEND message `NotifyPeriodicEventStream`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ocpp::v2::types::{CustomData, StatusInfo, payload, wire_enum};

wire_enum! {
    GenericStreamStatus {
        Accepted = "Accepted",
        Rejected = "Rejected",
    }
}

payload! {
    /// When to flush a stream: every `interval` seconds and/or once `values` values are
    /// buffered.
    PeriodicEventStreamParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub interval: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub values: Option<u32>,
    }
}

payload! {
    ConstantStreamData {
        pub id: u32,
        pub params: PeriodicEventStreamParams,
        pub variable_monitoring_id: u32,
    }
}

payload! {
    OpenPeriodicEventStreamRequest {
        pub constant_stream_data: ConstantStreamData,
    }
}

payload! {
    OpenPeriodicEventStreamResponse {
        pub status: GenericStreamStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

action! {
    OpenPeriodicEventStream = "OpenPeriodicEventStream", OpenPeriodicEventStreamRequest => OpenPeriodicEventStreamResponse, OutboundAction
}

payload! {
    ClosePeriodicEventStreamRequest {
        pub id: u32,
    }
}

payload! {
    ClosePeriodicEventStreamResponse {}
}

action! {
    ClosePeriodicEventStream = "ClosePeriodicEventStream", ClosePeriodicEventStreamRequest => ClosePeriodicEventStreamResponse, OutboundAction
}

payload! {
    GetPeriodicEventStreamRequest {}
}

payload! {
    GetPeriodicEventStreamResponse {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub constant_stream_data: Option<Vec<ConstantStreamData>>,
    }
}

action! {
    GetPeriodicEventStream = "GetPeriodicEventStream", GetPeriodicEventStreamRequest => GetPeriodicEventStreamResponse, InboundAction
}

payload! {
    AdjustPeriodicEventStreamRequest {
        pub id: u32,
        pub params: PeriodicEventStreamParams,
    }
}

payload! {
    AdjustPeriodicEventStreamResponse {
        pub status: GenericStreamStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status_info: Option<StatusInfo>,
    }
}

action! {
    AdjustPeriodicEventStream = "AdjustPeriodicEventStream", AdjustPeriodicEventStreamRequest => AdjustPeriodicEventStreamResponse, InboundAction
}

payload! {
    /// One value of a stream: `t` seconds after `basetime`.
    StreamDataElement {
        pub t: f64,
        pub v: String,
    }
}

payload! {
    /// The payload of the SEND message `NotifyPeriodicEventStream`.
    NotifyPeriodicEventStreamPayload {
        pub data: Vec<StreamDataElement>,
        pub id: u32,
        pub pending: u32,
        pub basetime: DateTime<Utc>,
    }
}

/// The action name of the SEND message.
pub const NOTIFY_PERIODIC_EVENT_STREAM: &str = "NotifyPeriodicEventStream";

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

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
    fn stream_payloads_validate_and_roundtrip() {
        let data = json!({"id": 2, "variableMonitoringId": 3,
            "params": {"interval": 10, "values": 30}, "customData": {"vendorId": "v"}});
        roundtrip::<OpenPeriodicEventStream>(
            &json!({"constantStreamData": data}),
            &json!({"status": "Rejected", "statusInfo": {"reasonCode": "x"}}),
        );
        roundtrip::<ClosePeriodicEventStream>(&json!({"id": 2}), &json!({}));
        roundtrip::<GetPeriodicEventStream>(&json!({}), &json!({"constantStreamData": [data]}));
        roundtrip::<GetPeriodicEventStream>(&json!({}), &json!({}));
        roundtrip::<AdjustPeriodicEventStream>(
            &json!({"id": 2, "params": {"values": 45}}),
            &json!({"status": "Accepted"}),
        );
        let send = json!({"id": 2, "pending": 0, "basetime": "2026-01-01T00:00:00Z",
            "data": [{"t": 0.0, "v": "1"}, {"t": 1.5, "v": "2"}]});
        SchemaRegistry::for_protocol(Protocol::V21)
            .unwrap()
            .validate_send(NOTIFY_PERIODIC_EVENT_STREAM, &send)
            .unwrap();
        let typed: NotifyPeriodicEventStreamPayload = serde_json::from_value(send.clone()).unwrap();
        assert_eq!(serde_json::to_value(&typed).unwrap(), send);
    }
}
