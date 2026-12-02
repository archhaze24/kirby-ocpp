//! CSMS-specific errors.

use axum::http::StatusCode;
use axum::response::Response;

pub(super) use kirby_ocpp_http::error::{error, reply};

/// `404 unknown_station`, naming the station (sanitized: the id comes from the request).
pub(super) fn unknown_station(id: &str) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "unknown_station",
        &format!("unknown station {}", kirby_ocpp_tui::text::sanitize(id)),
    )
}
