//! The shape of one API request, and the encoding of path segments and query values.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

/// Everything but the unreserved characters is percent-encoded, in paths and query values.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A path segment or query value, percent-encoded.
pub fn enc(text: &str) -> String {
    // A dot segment is unreserved, but a normalizing proxy would resolve it into another route.
    match text {
        "." => "%2E".to_owned(),
        ".." => "%2E%2E".to_owned(),
        _ => utf8_percent_encode(text, COMPONENT).to_string(),
    }
}

/// How the answer is printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Json,
    Text,
}

/// One API request.
#[derive(Debug)]
pub struct Spec {
    pub method: &'static str,
    /// The route as written in the OpenAPI document.
    pub route: &'static str,
    /// Path and query, encoded.
    pub path: String,
    pub body: Option<Value>,
    pub kind: Kind,
}

impl Spec {
    pub fn new(method: &'static str, route: &'static str, path: String, kind: Kind) -> Self {
        Self {
            method,
            route,
            path,
            body: None,
            kind,
        }
    }

    /// A request whose answer is JSON.
    pub fn json(method: &'static str, route: &'static str, path: &str) -> Self {
        Self::new(method, route, path.to_owned(), Kind::Json)
    }

    pub fn with_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
}

/// `path` with the given query pairs; absent values are left out, values are encoded.
pub fn with_query(path: &str, pairs: &[(&str, Option<String>)]) -> String {
    let mut out = path.to_owned();
    let mut sep = '?';
    for (name, value) in pairs {
        if let Some(value) = value {
            out.push(sep);
            out.push_str(name);
            out.push('=');
            out.push_str(&enc(value));
            sep = '&';
        }
    }
    out
}

/// Parses `--timeout-ms`: 1 to 86400000.
pub fn parse_millis(text: &str) -> Result<u32, String> {
    let value: u32 = text.parse().map_err(|_| "expected a number".to_owned())?;
    if (1..=86_400_000).contains(&value) {
        Ok(value)
    } else {
        Err("expected 1 to 86400000".to_owned())
    }
}

/// The event stream, optionally for one station.
pub fn events_path(station: Option<&str>) -> String {
    with_query("/v1/events", &[("station", station.map(str::to_owned))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_and_query_values_are_encoded() {
        assert_eq!(enc("CP 1+я/x"), "CP%201%2B%D1%8F%2Fx");
        assert_eq!(enc("."), "%2E");
        assert_eq!(enc(".."), "%2E%2E");
        assert_eq!(enc("..a"), "..a");
        assert_eq!(
            with_query("/a", &[("x", None), ("y", Some("1 2".to_owned()))]),
            "/a?y=1%202"
        );
        assert_eq!(events_path(Some("CP 1")), "/v1/events?station=CP%201");
        assert_eq!(events_path(None), "/v1/events");
    }

    #[test]
    fn milliseconds_are_bounded() {
        assert_eq!(parse_millis("1").unwrap(), 1);
        assert!(parse_millis("0").is_err());
        assert!(parse_millis("86400001").is_err());
        assert!(parse_millis("x").is_err());
    }
}
