//! CSMS-specific errors.

use axum::http::StatusCode;
use axum::response::Response;

pub(super) use kirby_ocpp_http::error::{error, reply};

pub(super) fn unknown_station() -> Response {
    error(StatusCode::NOT_FOUND, "unknown_station", "unknown station")
}
