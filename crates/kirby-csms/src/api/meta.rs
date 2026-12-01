//! The CSMS route table, index and health endpoints.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kirby_ocpp_http::meta::{RouteTable, Routes};
use serde_json::json;

use super::ApiState;
use super::error::reply;

/// The version of the API contract (the `/v1` prefix).
const API_VERSION: u32 = 1;

/// Every route: path pattern and the methods its handlers answer (`HEAD` for a `GET` route and
/// `OPTIONS` are implied). The index and the `OPTIONS` answers read this table.
pub(super) const ROUTES: Routes = &[
    ("/v1", &["GET"]),
    ("/v1/health", &["GET"]),
    ("/v1/stations", &["GET"]),
    ("/v1/stations/{id}", &["GET", "DELETE"]),
    ("/v1/stations/{id}/history", &["GET"]),
    ("/v1/transactions", &["GET"]),
    ("/v1/metrics", &["GET"]),
    ("/v1/actions", &["GET"]),
    ("/v1/calls", &["POST"]),
    ("/v1/stations/{id}/calls", &["POST"]),
    ("/v1/stations/{id}/certificates/sign", &["POST"]),
    ("/v1/stations/{id}/rules", &["GET"]),
    (
        "/v1/stations/{id}/rules/{action}",
        &["GET", "PUT", "DELETE"],
    ),
    ("/v1/events", &["GET"]),
    ("/v1/rules", &["GET"]),
    ("/v1/rules/{action}", &["PUT", "DELETE"]),
    ("/v1/faults", &["GET", "POST", "DELETE"]),
    ("/v1/faults/{id}", &["DELETE"]),
];

pub(super) async fn index() -> Response {
    RouteTable::new(ROUTES, None).index(API_VERSION, env!("CARGO_PKG_VERSION"))
}

pub(super) async fn health(State(state): State<ApiState>) -> Response {
    reply(
        StatusCode::OK,
        &json!({
            "ok": true,
            "api_version": API_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "stations": state.handle.stations().len(),
        }),
    )
}
