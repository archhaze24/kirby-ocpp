//! JSON responses and the error shape.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::escape_json_unsafe;

/// A JSON response; text from stations gets the same extra escaping as the `--json` lines.
pub fn reply(status: StatusCode, value: &Value) -> Response {
    let body = escape_json_unsafe(&value.to_string());
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response()
}

/// The error body of every API error: `{"error": {"code": "snake_case", "message": "text"}}`.
/// The code is stable; the message is for people.
pub fn error(status: StatusCode, code: &str, message: &str) -> Response {
    reply(
        status,
        &json!({"error": {"code": code, "message": message}}),
    )
}
