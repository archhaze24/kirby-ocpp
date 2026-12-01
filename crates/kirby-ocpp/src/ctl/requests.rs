//! The requests `kirby-ocpp ctl` sends, shaped by `docs/kirby-ocpp-openapi.json`.

use kirby_ocpp_http::ctl::request::{Spec, enc, events_path, with_query};
use serde_json::Value;

/// The step timeout of the API when the request names none, in milliseconds.
pub const DEFAULT_STEP_TIMEOUT_MS: u32 = 30_000;

pub fn health() -> Spec {
    Spec::json("GET", "/v1/health", "/v1/health")
}

pub fn index() -> Spec {
    Spec::json("GET", "/v1", "/v1")
}

pub fn stations() -> Spec {
    Spec::json("GET", "/v1/stations", "/v1/stations")
}

pub fn station(id: &str) -> Spec {
    Spec::json(
        "GET",
        "/v1/stations/{id}",
        &format!("/v1/stations/{}", enc(id)),
    )
}

/// Runs one step; without `timeout_ms` the API's default applies.
pub fn step(id: &str, step: Value, timeout_ms: Option<u32>) -> Spec {
    let path = with_query(
        &format!("/v1/stations/{}/steps", enc(id)),
        &[("timeout_ms", timeout_ms.map(|ms| ms.to_string()))],
    );
    Spec::json("POST", "/v1/stations/{id}/steps", &path).with_body(step)
}

pub fn log(id: &str, limit: Option<u32>, since: Option<u64>) -> Spec {
    let path = with_query(
        &format!("/v1/stations/{}/log", enc(id)),
        &[
            ("limit", limit.map(|n| n.to_string())),
            ("since", since.map(|id| id.to_string())),
        ],
    );
    Spec::json("GET", "/v1/stations/{id}/log", &path)
}

pub fn steps(protocol: &str) -> Spec {
    Spec::json(
        "GET",
        "/v1/steps",
        &with_query("/v1/steps", &[("protocol", Some(protocol.to_owned()))]),
    )
}

/// The event stream, optionally for one station.
pub fn events(station: Option<&str>) -> String {
    events_path(station)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn document() -> Value {
        serde_json::from_str(include_str!("../../../../docs/kirby-ocpp-openapi.json")).unwrap()
    }

    #[test]
    fn every_request_names_a_route_and_method_of_the_openapi_document() {
        let document = document();
        for spec in [
            health(),
            index(),
            stations(),
            station("CP-1"),
            step("CP-1", json!({"action": "heartbeat"}), Some(5000)),
            log("CP-1", Some(10), Some(42)),
            steps("ocpp2.1"),
        ] {
            let operation = &document["paths"][spec.route][spec.method.to_lowercase()];
            assert!(operation.is_object(), "{} {}", spec.method, spec.route);
            assert!(spec.path.starts_with('/'));
            assert!(!spec.path.contains(' '), "{}", spec.path);
        }
        assert!(document["paths"]["/v1/events"]["get"].is_object());
    }

    #[test]
    fn paths_and_queries_are_encoded() {
        assert_eq!(station("CP 1/..").path, "/v1/stations/CP%201%2F..");
        assert_eq!(station("..").path, "/v1/stations/%2E%2E");
        assert_eq!(
            step("CP-1", json!({}), None).path,
            "/v1/stations/CP-1/steps"
        );
        assert_eq!(
            step("CP-1", json!({}), Some(9)).path,
            "/v1/stations/CP-1/steps?timeout_ms=9"
        );
        assert_eq!(
            log("CP-1", Some(5), Some(7)).path,
            "/v1/stations/CP-1/log?limit=5&since=7"
        );
        assert_eq!(log("CP-1", None, None).path, "/v1/stations/CP-1/log");
        assert_eq!(steps("ocpp1.6").path, "/v1/steps?protocol=ocpp1.6");
        assert_eq!(events(Some("CP 1")), "/v1/events?station=CP%201");
    }
}
