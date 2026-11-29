//! Bounded JSON body reading and query parameter parsing.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, Uri, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::Value;

use super::HttpCore;
use super::error::error;
use super::limits::{BODY_TIMEOUT, MAX_BODY_BYTES};

/// The request body (at most 1 MiB, read within 10 s) parsed as JSON. The bytes buffered
/// while it arrives are charged to the shared read budget (the declared length, or 1 MiB
/// when none is declared); the charge is returned once the body is parsed, and a body that
/// does not fit is refused with `429` instead of waiting.
pub async fn read_json(
    core: &HttpCore,
    request: Request<Body>,
) -> Result<(Value, usize), Box<Response>> {
    let too_large = || {
        Box::new(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "request body is larger than 1 MiB",
        ))
    };
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    if declared.is_some_and(|length| length > MAX_BODY_BYTES) {
        return Err(too_large());
    }
    let charge = u32::try_from(declared.unwrap_or(MAX_BODY_BYTES)).unwrap_or(u32::MAX);
    let Ok(_reads) = Arc::clone(&core.body_reads).try_acquire_many_owned(charge) else {
        return Err(Box::new(error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "too many request bodies are being received; retry shortly",
        )));
    };
    let collect = async {
        let mut chunks = request.into_body().into_data_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| {
                Box::new(error(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "cannot read the request body",
                ))
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    let bytes = match tokio::time::timeout(BODY_TIMEOUT, collect).await {
        Ok(bytes) => bytes?,
        Err(_) => {
            return Err(Box::new(error(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "the request body did not arrive in 10 s",
            )));
        }
    };
    let length = bytes.len();
    serde_json::from_slice(&bytes)
        .map(|value| (value, length))
        .map_err(|e| {
            Box::new(error(
                StatusCode::BAD_REQUEST,
                "bad_request",
                &format!("invalid JSON: {e}"),
            ))
        })
}

/// The value of the query parameter `name`, percent-decoded (`%XX` only; `+` stays a plus).
/// Any other parameter, and a repeated one, is an error.
pub fn query_param(uri: &Uri, name: &str) -> Result<Option<String>, String> {
    let Some(query) = uri.query() else {
        return Ok(None);
    };
    let mut found = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        match pair.split_once('=') {
            Some((key, _)) if key == name && found.is_some() => {
                return Err(format!("repeated query parameter `{name}`"));
            }
            Some((key, value)) if key == name => found = Some(percent_decode(value)),
            _ => return Err(format!("unknown query parameter; supported: {name}")),
        }
    }
    Ok(found)
}

/// The query parameters of the request, percent-decoded, as pairs in the order of `names`
/// (`None` for a parameter that was not sent). A parameter that is not in `names`, and a
/// repeated one, is an error.
pub fn query_params<const N: usize>(
    uri: &Uri,
    names: [&str; N],
) -> Result<[Option<String>; N], String> {
    let mut found: [Option<String>; N] = std::array::from_fn(|_| None);
    let Some(query) = uri.query() else {
        return Ok(found);
    };
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let Some(slot) = names.iter().position(|name| *name == key) else {
            return Err(format!(
                "unknown query parameter; supported: {}",
                names.join(", ")
            ));
        };
        if pair.split_once('=').is_none() {
            return Err(format!("query parameter `{key}` needs a value"));
        }
        let Some(cell) = found.get_mut(slot) else {
            continue;
        };
        if cell.is_some() {
            return Err(format!("repeated query parameter `{key}`"));
        }
        *cell = Some(percent_decode(value));
    }
    Ok(found)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let hex = |offset: usize| {
            bytes
                .get(index + offset)
                .and_then(|digit| char::from(*digit).to_digit(16))
        };
        if byte == b'%'
            && let (Some(high), Some(low)) = (hex(1), hex(2))
        {
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
