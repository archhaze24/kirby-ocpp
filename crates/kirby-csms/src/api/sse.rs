//! Connects the HTTP event stream to the CSMS metrics.

use axum::extract::{Extension, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use kirby_ocpp_http::limits::Streaming;
use kirby_ocpp_http::sse;

use super::ApiState;

pub(super) async fn events(
    State(state): State<ApiState>,
    Extension(streaming): Extension<Streaming>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let metrics = state.metrics;
    sse::events(&state.http, streaming, &headers, &uri, move |skipped| {
        metrics.add_stream_events_dropped(skipped);
    })
}
