//! Route metadata and headers shared by HTTP control APIs.

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::error::{error, reply};
use super::web::WebAssets;

/// Explicit API paths and their methods, excluding implicit `HEAD` and `OPTIONS`.
pub type Routes = &'static [(&'static str, &'static [&'static str])];

/// API routes and optional web assets used to derive method responses and headers.
#[derive(Debug, Clone, Copy)]
pub struct RouteTable {
    routes: Routes,
    web: Option<WebAssets>,
}

impl RouteTable {
    /// Uses the API route declarations and, when enabled, the web asset paths.
    pub fn new(routes: Routes, web: Option<WebAssets>) -> Self {
        Self { routes, web }
    }

    /// The methods of the route that `path` matches (`{name}` matches one non-empty segment).
    /// Web asset paths also match, with GET as their only explicit method.
    fn route_methods(&self, path: &str) -> Option<&'static [&'static str]> {
        self.routes
            .iter()
            .find_map(|(pattern, methods)| {
                let mut want = pattern.split('/');
                let mut have = path.split('/');
                loop {
                    match (want.next(), have.next()) {
                        (None, None) => return Some(*methods),
                        (Some(w), Some(h)) if w.starts_with('{') && !h.is_empty() => {}
                        (Some(w), Some(h)) if w == h => {}
                        _ => return None,
                    }
                }
            })
            .or_else(|| {
                self.web
                    .is_some_and(|web| web.is_asset(path))
                    .then_some(&["GET"][..])
            })
    }

    /// The `Allow` value of a known path: its methods plus `HEAD` (for a `GET` route) and
    /// `OPTIONS`, sorted, joined by a comma and a space.
    fn allow_value(&self, path: &str) -> Option<HeaderValue> {
        let methods = self.route_methods(path)?;
        let mut allow: Vec<&str> = methods.to_vec();
        if methods.contains(&"GET") {
            allow.push("HEAD");
        }
        allow.push("OPTIONS");
        allow.sort_unstable();
        HeaderValue::from_str(&allow.join(", ")).ok()
    }

    /// Lists the API routes and the supplied API and application versions in a JSON response.
    pub fn index(&self, api_version: u32, version: &str) -> Response {
        let resources: Vec<Value> = self
            .routes
            .iter()
            .map(|(path, methods)| json!({"path": path, "methods": methods}))
            .collect();
        reply(
            StatusCode::OK,
            &json!({
                "api_version": api_version,
                "version": version,
                "resources": resources,
            }),
        )
    }
}

/// `OPTIONS` on a known path: `204` (the `Allow` header is set by [`finish_response`]) and no
/// CORS headers. Apply this middleware inside [`auth`] so the token and `Host` rules apply.
///
/// [`auth`]: super::auth::auth
pub async fn options(State(table): State<RouteTable>, request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS && table.route_methods(request.uri().path()).is_some() {
        return StatusCode::NO_CONTENT.into_response();
    }
    next.run(request).await
}

/// The one place that shapes headers common to every response: `Connection: close` (so one
/// connection serves one request) and `Allow`. Any `Allow` the router set is dropped; it is
/// written back only on a `405` and on the `204` answer to `OPTIONS`, derived from the route table.
/// Apply this middleware around the whole router so it sees the final response headers.
pub async fn finish_response(
    State(table): State<RouteTable>,
    request: Request,
    next: Next,
) -> Response {
    let options = request.method() == Method::OPTIONS;
    let allow = table.allow_value(request.uri().path());
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.remove(header::ALLOW);
    let status = response.status();
    if (status == StatusCode::METHOD_NOT_ALLOWED || (options && status == StatusCode::NO_CONTENT))
        && let Some(allow) = allow
    {
        response.headers_mut().insert(header::ALLOW, allow);
    }
    response
}

/// Fallback for paths whose handlers do not support the request method.
pub fn method_not_allowed() -> Response {
    error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed",
    )
}
