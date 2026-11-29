//! Path and transaction IDs used by the CSMS API.

use axum::extract::Path;
use axum::extract::rejection::PathRejection;
use axum::http::StatusCode;
use axum::response::Response;
use kirby_ocpp_core::text::is_unsafe_char;
use serde_json::Value;

use super::error::error;
pub(super) use kirby_ocpp_http::json::{query_param, query_params, read_json};

/// Turns the integer `id` of every transaction object into a string: transaction ids are
/// integers in OCPP 1.6 and strings in 2.x, and the API serves strings for both. Applies to
/// a station object (`active_transactions`, `state.transactions`, `state.v2.transactions`) and
/// a `state` event.
pub(super) fn stringify_transaction_ids(value: &mut Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if let Some(Value::Object(state)) = object.get_mut("state") {
        state.get_mut("transactions").map(stringify_list);
        if let Some(Value::Object(v2)) = state.get_mut("v2") {
            v2.get_mut("transactions").map(stringify_list);
        }
    }
    object.get_mut("active_transactions").map(stringify_list);
}

fn stringify_list(list: &mut Value) {
    let Value::Array(items) = list else {
        return;
    };
    for item in items {
        if let Some(Value::Number(id)) = item.get("id").cloned()
            && let Some(object) = item.as_object_mut()
        {
            object.insert("id".to_owned(), id.to_string().into());
        }
    }
}

/// The decoded station id of the path, refused when it is longer than 128 bytes or holds
/// control or bidi characters.
pub(super) fn station_id(id: Result<Path<String>, PathRejection>) -> Result<String, Box<Response>> {
    let Ok(Path(id)) = id else {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "invalid station id in the path",
        )));
    };
    if id.len() > kirby_csms_core::MAX_STATION_ID_LEN {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "station id is longer than 128 bytes",
        )));
    }
    if id.chars().any(is_unsafe_char) {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "station id has control or bidirectional characters",
        )));
    }
    Ok(id)
}
