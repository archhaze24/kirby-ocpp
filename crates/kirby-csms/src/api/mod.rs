//! Local HTTP control API (`--api-listen`): JSON in and out, plain HTTP or HTTPS
//! (`--api-tls-cert`), optional bearer token.
//! It only uses [`CsmsHandle`] and the command code shared with the stdin handler.
//!
//! The listener, authentication and streaming use `kirby-ocpp-http`.

mod error;
mod event_log;
mod export;
mod json;
#[cfg(test)]
mod limits;
mod meta;
mod metrics;
mod routes_actions;
mod routes_calls;
mod routes_history;
mod routes_rules;
mod routes_stations;
mod sse;
#[cfg(test)]
mod tests;
mod web;

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::routing::{delete, get, post, put};
use kirby_csms_core::{CsmsEvent, CsmsHandle};
use kirby_ocpp_http::HttpCore;
use kirby_ocpp_http::auth::auth;
use kirby_ocpp_http::limits::Limits;
use kirby_ocpp_http::meta::{RouteTable, finish_response, method_not_allowed, options};
pub use kirby_ocpp_http::server::{Server as Api, TlsConfig};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};

use self::error::error;
use self::event_log::spawn_pump;
use self::meta::{ROUTES, health, index};
use self::metrics::{Metrics, metrics};
use self::routes_actions::actions;
use self::routes_calls::{bulk, call, sign_certificate};
use self::routes_history::{history, transactions};
use self::routes_rules::{
    clear_faults, delete_rule, delete_station_rule, faults_remaining, get_station_rule,
    inject_fault, list_rules, list_station_rules, put_rule, put_station_rule, remove_fault,
};
use self::routes_stations::{forget_station, get_station, list_stations};
use self::sse::events;

#[derive(Clone)]
struct ApiState {
    handle: CsmsHandle,
    commands: crate::commands::CommandLimits,
    http: HttpCore,
    /// Counters served by `GET /v1/metrics`.
    metrics: Arc<Metrics>,
}

/// Binds the API listener (before the CSMS starts, so a busy port fails early).
pub async fn bind(addr: SocketAddr) -> io::Result<TcpListener> {
    TcpListener::bind(addr).await
}

/// How the API authenticates, encrypts and what it serves besides `/v1`.
#[derive(Default)]
pub struct Access {
    /// The bearer token every request needs.
    pub token: Option<String>,
    /// With a configuration the listener serves HTTPS (HTTP/1.1 only), otherwise plain HTTP.
    pub tls: Option<Arc<TlsConfig>>,
    /// Serve the web UI (see `web`).
    pub web: bool,
}

/// Serves the API on `listener` until [`Api::finish`].
/// With `tls` the listener serves HTTPS (HTTP/1.1 only), otherwise plain HTTP.
#[cfg(test)]
pub fn spawn(
    listener: TcpListener,
    handle: CsmsHandle,
    commands: crate::commands::CommandLimits,
    token: Option<String>,
    tls: Option<Arc<TlsConfig>>,
) -> Api {
    let events = handle.subscribe();
    let access = Access {
        token,
        tls,
        web: false,
    };
    spawn_with_events(listener, handle, commands, access, events)
}

/// Serves the API with an event subscription taken before the first station was accepted.
pub fn spawn_with_events(
    listener: TcpListener,
    handle: CsmsHandle,
    commands: crate::commands::CommandLimits,
    access: Access,
    events: broadcast::Receiver<CsmsEvent>,
) -> Api {
    let Access { token, tls, web } = access;
    let https = tls.is_some();
    let (stop, stopped) = watch::channel(false);
    let bound = listener
        .local_addr()
        .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |addr| addr.ip());
    let limits = Limits::DEFAULT;
    let state = ApiState {
        handle,
        commands,
        http: HttpCore::new(bound, token, web.then_some(web::ASSETS), https, limits),
        metrics: Metrics::new(),
    };
    spawn_pump(
        &state.handle,
        events,
        Arc::clone(state.http.event_log()),
        Arc::clone(&state.metrics),
        stopped,
    );
    let app = router(state);
    Api::spawn(listener, app, limits, tls, stop)
}

fn router(state: ApiState) -> Router {
    // `finish_response` wraps the whole router: layers added with `Router::layer` sit inside
    // each route's method router, which sets its own `Allow` after them. The response counter
    // is the outermost layer, so it also counts the `401`, `403` and `404` answers.
    let counters = Arc::clone(&state.metrics);
    let web = state.http.web_assets();
    let table = RouteTable::new(ROUTES, web);
    let mut routes = Router::new()
        .route("/v1", get(index))
        .route("/v1/health", get(health))
        .route("/v1/stations", get(list_stations))
        .route("/v1/stations/{id}", get(get_station).delete(forget_station))
        .route("/v1/stations/{id}/history", get(history))
        .route("/v1/transactions", get(transactions))
        .route("/v1/metrics", get(metrics))
        .route("/v1/actions", get(actions))
        .route("/v1/calls", post(bulk))
        .route("/v1/stations/{id}/calls", post(call))
        .route(
            "/v1/stations/{id}/certificates/sign",
            post(sign_certificate),
        )
        .route("/v1/events", get(events))
        .route("/v1/stations/{id}/rules", get(list_station_rules))
        .route(
            "/v1/stations/{id}/rules/{action}",
            get(get_station_rule)
                .put(put_station_rule)
                .delete(delete_station_rule),
        )
        .route("/v1/rules", get(list_rules))
        .route("/v1/rules/{action}", put(put_rule).delete(delete_rule))
        .route(
            "/v1/faults",
            get(faults_remaining)
                .post(inject_fault)
                .delete(clear_faults),
        )
        .route("/v1/faults/{id}", delete(remove_fault));
    // The web UI is not part of `/v1`: its pages are not in the route table or the OpenAPI
    // document. Without `--web` these paths stay unknown (`404`).
    if let Some(web) = web {
        for path in web.paths() {
            routes = routes.route(
                path,
                get(move |request: Request| async move { web.serve(request.uri().path()) }),
            );
        }
    }
    let routes = routes
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not_found", "not found") })
        .method_not_allowed_fallback(|| async { method_not_allowed() })
        .layer(middleware::from_fn_with_state(table, options))
        .layer(middleware::from_fn_with_state(state.http.clone(), auth))
        .with_state(state);
    Router::new()
        .fallback_service(routes)
        .layer(middleware::from_fn_with_state(table, finish_response))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            let counters = Arc::clone(&counters);
            async move {
                let response = next.run(request).await;
                counters.count_response(response.status());
                response
            }
        }))
}
