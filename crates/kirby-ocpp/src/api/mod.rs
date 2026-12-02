//! Local HTTP control API for already running stations.

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path as RoutePath, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::middleware;
use axum::response::Response;
use axum::routing::{get, post};
use kirby_ocpp_core::control::{
    StationSnapshot, StepError, event_json, station_summary, step_from_json, steps,
};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::frame::redact_malformed_text;
use kirby_ocpp_core::recording::redact_value;
use kirby_ocpp_core::scenario::{AttachedStep, CancelToken, Step, StepStatus, run_attached_step};
use kirby_ocpp_core::station::Event;
use kirby_ocpp_core::ws::{server_config_from_pem, server_config_with_client_ca};
use kirby_ocpp_core::{Station2Handle, StationHandle};
use kirby_ocpp_http::HttpCore;
use kirby_ocpp_http::auth::auth;
use kirby_ocpp_http::error::{error, reply};
use kirby_ocpp_http::event_log::EventLog;
use kirby_ocpp_http::json::{query_param, query_params, read_json};
use kirby_ocpp_http::limits::{Limits, Streaming};
use kirby_ocpp_http::meta::{RouteTable, Routes, finish_response, method_not_allowed, options};
use kirby_ocpp_http::server::{Server, TlsConfig, wait_stopped};
use kirby_ocpp_http::sse::{self, parse_event_id};
use kirby_ocpp_tui::text::sanitize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::{cli::Cli, headless, usage_error};

mod web;

const API_VERSION: u32 = 1;
const ROUTES: Routes = &[
    ("/v1", &["GET"]),
    ("/v1/health", &["GET"]),
    ("/v1/stations", &["GET"]),
    ("/v1/stations/{id}", &["GET"]),
    ("/v1/stations/{id}/steps", &["POST"]),
    ("/v1/stations/{id}/log", &["GET"]),
    ("/v1/steps", &["GET"]),
    ("/v1/events", &["GET"]),
];

pub struct Plan {
    listener: TcpListener,
    addr: SocketAddr,
    token: Option<String>,
    tls: Option<Arc<TlsConfig>>,
    /// Whether the listener also serves the web UI.
    web: bool,
}

impl Plan {
    pub async fn prepare(cli: &Cli) -> Result<Option<Self>, ExitCode> {
        let token = cli.api_token().map_err(|error| usage_error(&error))?;
        let Some(addr) = cli.api_addr() else {
            return Ok(None);
        };
        let tls = load_tls(cli).map_err(|error| usage_error(&error))?;
        let listener = TcpListener::bind(addr).await.map_err(|error| {
            if cli.api_listen.is_some() {
                eprintln!("error: cannot bind the API listener (--api-listen {addr}): {error}");
            } else {
                eprintln!(
                    "error: cannot bind the API listener {addr}: {error} (the default of --web); \
                     pass --api-listen ADDR to use another address"
                );
            }
            ExitCode::FAILURE
        })?;
        let addr = listener.local_addr().unwrap_or(addr);
        Ok(Some(Self {
            listener,
            addr,
            token,
            tls,
            web: cli.web,
        }))
    }

    pub fn spawn<H: Into<Handle>>(self, handles: impl IntoIterator<Item = H>, json: bool) -> Api {
        let (stop, stopped) = watch::channel(false);
        let limits = Limits::DEFAULT;
        let http = HttpCore::new(
            self.addr.ip(),
            self.token,
            self.web.then_some(web::ASSETS),
            self.tls.is_some(),
            limits,
        );
        let log = http.event_log();
        let mut pumps = JoinSet::new();
        let stations = handles
            .into_iter()
            .map(|handle| {
                let handle = handle.into();
                let id = handle.id().to_owned();
                pumps.spawn(pump(
                    id.clone(),
                    handle.subscribe(),
                    Arc::clone(log),
                    stopped.clone(),
                ));
                Station {
                    id,
                    handle,
                    step: Arc::new(Mutex::new(())),
                }
            })
            .collect();
        let log = Arc::clone(log);
        let pump = tokio::spawn(async move {
            while pumps.join_next().await.is_some() {}
            log.close();
        });
        let app = router(ApiState {
            stations,
            http,
            stopped,
        });
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        let url = format!("{scheme}://{}", self.addr);
        let server = Server::spawn(self.listener, app, limits, self.tls, stop);
        if json {
            headless::stdout_line(&json!({"type":"api_listening","url":url}).to_string(), true);
            if self.web {
                let url = format!("{url}/");
                headless::stdout_line(&json!({"type":"web_ui","url":url}).to_string(), true);
            }
        } else {
            eprintln!("api listening on {url}");
            if self.web {
                eprintln!("web UI on {url}/");
            }
        }
        Api { server, pump }
    }
}

fn load_tls(cli: &Cli) -> Result<Option<Arc<TlsConfig>>, String> {
    let (Some(cert), Some(key)) = (&cli.api_tls_cert, &cli.api_tls_key) else {
        return Ok(None);
    };
    let read = |path: &Path| {
        std::fs::read(path).map_err(|e| format!("API TLS: cannot read {}: {e}", path.display()))
    };
    let (cert, key) = (read(cert)?, read(key)?);
    let tls = match &cli.api_tls_client_ca {
        Some(ca) => server_config_with_client_ca(&cert, &key, &read(ca)?),
        None => server_config_from_pem(&cert, &key),
    };
    tls.map(Some)
        .map_err(|error| format!("API TLS: TLS setup failed: {error}"))
}

pub struct Api {
    server: Server,
    pump: JoinHandle<()>,
}

impl Api {
    pub async fn finish(self) {
        self.server.finish().await;
        let _ = self.pump.await;
    }
}

pub enum Handle {
    V16(StationHandle),
    V2(Station2Handle),
}

impl From<StationHandle> for Handle {
    fn from(handle: StationHandle) -> Self {
        Self::V16(handle)
    }
}

impl From<Station2Handle> for Handle {
    fn from(handle: Station2Handle) -> Self {
        Self::V2(handle)
    }
}

impl Handle {
    fn id(&self) -> &str {
        match self {
            Self::V16(handle) => &handle.config().charge_point_id,
            Self::V2(handle) => &handle.config().charge_point_id,
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        match self {
            Self::V16(handle) => handle.subscribe(),
            Self::V2(handle) => handle.subscribe(),
        }
    }

    fn protocol(&self) -> Protocol {
        match self {
            Self::V16(_) => Protocol::V16,
            Self::V2(handle) => handle.config().protocol,
        }
    }

    fn describe(&self, include_state: bool) -> Value {
        let (mut summary, state) = match self {
            Self::V16(handle) => {
                let snap = handle.snapshot();
                let summary =
                    station_summary(self.id(), &handle.config().url, StationSnapshot::V16(&snap));
                (summary, include_state.then(|| serde_json::to_value(snap)))
            }
            Self::V2(handle) => {
                let snap = handle.snapshot();
                let summary =
                    station_summary(self.id(), &handle.config().url, StationSnapshot::V2(&snap));
                (summary, include_state.then(|| serde_json::to_value(snap)))
            }
        };
        if let Some(state) = state {
            let mut state = state.unwrap_or(Value::Null);
            redact_value(&mut state);
            summary["state"] = state;
        }
        summary
    }

    async fn run_step(
        &self,
        step: Step,
        timeout: Duration,
        mut stopped: watch::Receiver<bool>,
        cancel: CancelToken,
    ) -> Option<AttachedStep> {
        let mut run = std::pin::pin!(async {
            match self {
                Self::V16(handle) => run_attached_step(handle, step, &cancel, timeout).await,
                Self::V2(handle) => run_attached_step(handle, step, &cancel, timeout).await,
            }
        });
        tokio::select! {
            result = &mut run => result,
            () = wait_stopped(&mut stopped) => {
                cancel.cancel();
                run.await
            }
        }
    }
}

struct Station {
    id: String,
    handle: Handle,
    step: Arc<Mutex<()>>,
}

#[derive(Clone)]
struct ApiState {
    stations: Arc<[Station]>,
    http: HttpCore,
    stopped: watch::Receiver<bool>,
}

impl ApiState {
    fn station(
        &self,
        path: Result<RoutePath<String>, PathRejection>,
    ) -> Result<(usize, &Station), Box<Response>> {
        let Ok(RoutePath(id)) = path else {
            return Err(Box::new(bad_request("invalid station id in the path")));
        };
        self.stations
            .iter()
            .enumerate()
            .find(|(_, station)| station.id == id)
            .ok_or_else(|| {
                Box::new(error(
                    StatusCode::NOT_FOUND,
                    "unknown_station",
                    &format!("no station {}", sanitize(&id)),
                ))
            })
    }
}

fn router(state: ApiState) -> Router {
    let web = state.http.web_assets();
    let table = RouteTable::new(ROUTES, web);
    let mut routes = Router::new()
        .route(
            "/v1",
            get(move || async move { table.index(API_VERSION, env!("CARGO_PKG_VERSION")) }),
        )
        .route("/v1/health", get(health))
        .route("/v1/stations", get(list_stations))
        .route("/v1/stations/{id}", get(get_station))
        .route("/v1/stations/{id}/steps", post(run_step))
        .route("/v1/stations/{id}/log", get(station_log))
        .route("/v1/steps", get(list_steps))
        .route("/v1/events", get(events));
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
}

async fn health(State(state): State<ApiState>) -> Response {
    reply(
        StatusCode::OK,
        &json!({
            "ok": true,
            "api_version": API_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "stations": state.stations.len(),
        }),
    )
}

async fn list_stations(State(state): State<ApiState>) -> Response {
    let stations: Vec<_> = state
        .stations
        .iter()
        .map(|station| station.handle.describe(false))
        .collect();
    reply(StatusCode::OK, &json!({"stations": stations}))
}

async fn get_station(
    State(state): State<ApiState>,
    id: Result<RoutePath<String>, PathRejection>,
) -> Response {
    match state.station(id) {
        Ok((_, station)) => reply(StatusCode::OK, &station.handle.describe(true)),
        Err(response) => *response,
    }
}

fn bad_request(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, "bad_request", message)
}

fn number(text: Option<&str>, default: u64, max: u64, name: &str) -> Result<u64, String> {
    match text {
        None => Ok(default),
        Some(text) => parse_event_id(text)
            .filter(|value| (1..=max).contains(value))
            .ok_or_else(|| format!("`{name}` must be an integer from 1 to {max}")),
    }
}

/// Cancels a step's runner when the request that started it ends, finished or not.
struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn run_step(
    State(state): State<ApiState>,
    id: Result<RoutePath<String>, PathRejection>,
    request: Request,
) -> Response {
    let (index, station) = match state.station(id) {
        Ok(station) => station,
        Err(response) => return *response,
    };
    let timeout = match query_param(request.uri(), "timeout_ms")
        .and_then(|value| number(value.as_deref(), 30_000, 86_400_000, "timeout_ms"))
    {
        Ok(ms) => Duration::from_millis(ms),
        Err(message) => return bad_request(&message),
    };
    let (body, _) = match read_json(&state.http, request).await {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let step = match step_from_json(&body, station.handle.protocol()) {
        Ok(step) => step,
        Err(error @ StepError::Unsupported(_)) => {
            return kirby_ocpp_http::error::error(
                StatusCode::BAD_REQUEST,
                "unsupported_step",
                &error.to_string(),
            );
        }
        Err(error) => return bad_request(&error.to_string()),
    };
    let Ok(guard) = Arc::clone(&station.step).try_lock_owned() else {
        return error(
            StatusCode::CONFLICT,
            "station_busy",
            &format!("a step is already running on {}", sanitize(&station.id)),
        );
    };
    // A client that closes its connection drops this handler: the runner is cancelled, and a
    // command still waiting for its turn is withdrawn. The slot is kept until the runner
    // finishes.
    let cancel = CancelToken::new();
    let _disconnect = CancelOnDrop(cancel.clone());
    let task = tokio::spawn(async move {
        let _guard = guard;
        state.stations[index]
            .handle
            .run_step(step, timeout, state.stopped, cancel)
            .await
    });
    let Ok(Some(AttachedStep {
        report: step,
        command,
    })) = task.await
    else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "cannot run the step",
        );
    };
    let ok = step.status == StepStatus::Passed;
    let answer = step.detail.answer.clone().unwrap_or(Value::Null);
    let mut result = json!({"ok":ok,"step":step,"command":command,"answer":answer});
    if let Some(Value::Object(fields)) = result.get_mut("step") {
        for key in ["reason", "params", "expected", "actual"] {
            fields.entry(key).or_insert(Value::Null);
        }
    }
    redact_value(&mut result);
    reply(StatusCode::OK, &result)
}

async fn station_log(
    State(state): State<ApiState>,
    id: Result<RoutePath<String>, PathRejection>,
    uri: Uri,
) -> Response {
    let (_, station) = match state.station(id) {
        Ok(station) => station,
        Err(response) => return *response,
    };
    let [limit, since] = match query_params(&uri, ["limit", "since"]) {
        Ok(values) => values,
        Err(message) => return bad_request(&message),
    };
    let limit = match number(limit.as_deref(), 100, 1000, "limit") {
        Ok(limit) => usize::try_from(limit).unwrap_or(1000),
        Err(message) => return bad_request(&message),
    };
    let next = match since.as_deref() {
        None => 0,
        Some(text) => match parse_event_id(text) {
            Some(id) => id.saturating_add(1),
            None => return bad_request("`since` must be an event id (ASCII digits)"),
        },
    };
    let (batch, latest) = state
        .http
        .event_log()
        .read_with_latest(next, Some(&station.id), limit);
    let entries: Vec<_> = batch
        .entries
        .iter()
        .map(|entry| {
            let data = serde_json::from_str::<Value>(&entry.data).unwrap_or(Value::Null);
            json!({"id":entry.id.to_string(),"event":entry.event,"data":data})
        })
        .collect();
    reply(
        StatusCode::OK,
        &json!({
            "station": station.id,
            "entries": entries,
            "next_cursor": batch.entries.last().map(|entry| entry.id.to_string()),
            "gap": since.is_some() && batch.lagged.is_some(),
            "latest": latest.to_string(),
        }),
    )
}

/// `GET /v1/steps?protocol=`: the steps a station of the protocol accepts, with their keys.
async fn list_steps(uri: Uri) -> Response {
    let protocol = match query_param(&uri, "protocol") {
        Ok(Some(protocol)) => protocol,
        Ok(None) => return bad_request("the query parameter `protocol` is required"),
        Err(message) => return bad_request(&message),
    };
    match Protocol::from_token(&protocol) {
        Some(protocol) => reply(StatusCode::OK, &steps::catalog_json(protocol)),
        None => bad_request(&format!(
            "no step catalog for protocol {}; supported: ocpp1.6, ocpp2.0.1, ocpp2.1",
            sanitize(&protocol)
        )),
    }
}

async fn events(
    State(state): State<ApiState>,
    Extension(streaming): Extension<Streaming>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    sse::events(&state.http, streaming, &headers, &uri, |_| {})
}

async fn pump(
    station: String,
    mut events: broadcast::Receiver<Event>,
    log: Arc<EventLog>,
    mut stopped: watch::Receiver<bool>,
) {
    let publish = |event: &Event| {
        let mut value = event_json(event);
        if let Some(text) = value["frame"].as_str() {
            value["frame"] = redact_malformed_text(text, false).into();
        }
        redact_value(&mut value);
        value["station"] = json!(station);
        let kind = value["type"].as_str().unwrap_or("message");
        log.push(Some(station.clone()), kind, &value.to_string());
    };
    let lost = |missed: u64| {
        let text = format!("{missed} events were dropped");
        let data = json!({"type":"note","station":station,"text":text});
        log.push(Some(station.clone()), "note", &data.to_string());
    };
    loop {
        tokio::select! {
            received = events.recv() => match received {
                Ok(event) => publish(&event),
                Err(broadcast::error::RecvError::Lagged(missed)) => lost(missed),
                Err(broadcast::error::RecvError::Closed) => break,
            },
            () = wait_stopped(&mut stopped) => {
                loop {
                    match events.try_recv() {
                        Ok(event) => publish(&event),
                        Err(broadcast::error::TryRecvError::Lagged(missed)) => lost(missed),
                        Err(_) => break,
                    }
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
