use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, put};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use super::HttpCore;
use super::json::read_json;
use super::limits::{Limits, Streaming};
use super::server::Server;
use super::sse;

async fn serve_route(
    path: &str,
    route: MethodRouter<HttpCore>,
    limits: Limits,
) -> (SocketAddr, Server) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let core = HttpCore::new(addr.ip(), None, None, false, limits);
    let app = Router::new().route(path, route).with_state(core);
    let server = Server::spawn(listener, app, limits, None, watch::channel(false).0);
    (addr, server)
}

async fn events(
    State(core): State<HttpCore>,
    Extension(streaming): Extension<Streaming>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    sse::events(&core, streaming, &headers, &uri, |_| {})
}

async fn read_body(State(core): State<HttpCore>, request: Request) -> Response {
    match read_json(&core, request).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(response) => *response,
    }
}

/// No limit gets in the way.
const LONG: Limits = Limits {
    write_stall: Duration::from_secs(600),
    response_deadline: Duration::from_secs(600),
    stream_max_age: Duration::from_secs(600),
    ..Limits::DEFAULT
};

#[tokio::test]
async fn event_streams_end_at_their_maximum_age_with_a_note() {
    let (addr, api) = serve_route(
        "/v1/events",
        get(events),
        Limits {
            stream_max_age: Duration::from_millis(300),
            ..LONG
        },
    )
    .await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(format!("GET /v1/events HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .expect("stream did not end")
        .ok();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("200 OK"), "{text}");
    assert!(text.contains("maximum age"), "{text}");
    api.finish().await;
}

/// Bodies that are still arriving are charged against their own budget: a body that does not
/// fit gets 429 at once, and the share comes back when the slow body ends.
#[tokio::test]
async fn request_bodies_being_received_are_capped() {
    let (addr, api) = serve_route(
        "/v1/rules/Heartbeat",
        put(read_body),
        Limits {
            body_read_budget: 2000,
            ..LONG
        },
    )
    .await;
    let put = move |declared: usize, sent: usize| async move {
        let head = format!(
            "PUT /v1/rules/Heartbeat HTTP/1.1\r\nHost: {addr}\r\n\
             Connection: close\r\nContent-Length: {declared}\r\n\r\n"
        );
        let mut body = String::from("{\"pad\":\"");
        body.push_str(&"a".repeat(declared.saturating_sub(10)));
        body.push_str("\"}");
        body.truncate(sent);
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
        stream
    };
    let answer = |mut stream: TcpStream| async move {
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw).await;
        String::from_utf8_lossy(&raw).into_owned()
    };
    // A slow body that declares 1500 bytes and sends 20.
    let slow = put(1500, 20).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = answer(put(1000, 1000).await).await;
        if reply.contains(" 429 ") {
            assert!(reply.contains("too_many_requests"), "{reply}");
            break;
        }
        assert!(reply.contains(" 200 "), "{reply}");
        assert!(Instant::now() < deadline, "never saw 429");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A body that fits next to the slow one is still served.
    let reply = answer(put(400, 400).await).await;
    assert!(reply.contains(" 200 "), "{reply}");
    // The slow body goes away; its share returns.
    drop(slow);
    loop {
        let reply = answer(put(1000, 1000).await).await;
        if reply.contains(" 200 ") {
            break;
        }
        assert!(reply.contains(" 429 "), "{reply}");
        assert!(Instant::now() < deadline, "the share never came back");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    api.finish().await;
}

/// Reads an event stream to its end; returns the text.
async fn read_stream(addr: std::net::SocketAddr, headers: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(format!("GET /v1/events HTTP/1.1\r\nHost: {addr}\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .expect("stream did not end")
        .ok();
    String::from_utf8_lossy(&raw).into_owned()
}

/// The note that ends a stream at its maximum age carries an id a client can resume from:
/// reconnecting with it is no `resync`, and nothing between is lost.
#[tokio::test]
async fn the_id_of_the_maximum_age_note_resumes_the_stream() {
    let (addr, api) = serve_route(
        "/v1/events",
        get(events),
        Limits {
            stream_max_age: Duration::from_millis(300),
            ..LONG
        },
    )
    .await;
    let first = read_stream(addr, "").await;
    assert!(first.contains("maximum age"), "{first}");
    let last_id = first
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .next_back()
        .expect("the note has an id")
        .to_owned();
    let second = read_stream(addr, &format!("Last-Event-ID: {last_id}\r\n")).await;
    assert!(!second.contains("resync"), "{second}");
    assert!(second.contains("maximum age"), "{second}");
    // An id from before this run is a resync.
    let stale = read_stream(addr, "Last-Event-ID: 5\r\n").await;
    assert!(stale.contains("event: resync"), "{stale}");
    api.finish().await;
}
