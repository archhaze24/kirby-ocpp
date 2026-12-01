use std::future::{Future, poll_fn};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kirby_csms_core::{
    CsmsConfig, CsmsError, CsmsEvent, CsmsHandle, CsmsServer, Direction, DisconnectReason, Fault,
    Frame, Scope, SecurityProfile, SubprotocolPolicy, UpstreamConfig,
};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, TlsOpts};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::broadcast;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, accept_hdr_async, connect_async};

use crate::signing::{csr, signing_ca};

const STEP: Duration = Duration::from_secs(5);
const AUTH: &str = "Basic Q1AtQTprZXk=";
type Station = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn within<T>(step: impl Future<Output = T>) -> T {
    timeout(STEP, step).await.expect("step timed out")
}

async fn start(url: &str, protocol: &str, customize: impl FnOnce(&mut CsmsConfig)) -> CsmsHandle {
    let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    config.upstream = Some(UpstreamConfig::new(url.parse().unwrap()));
    config.subprotocol = SubprotocolPolicy::Require(protocol.to_owned());
    customize(&mut config);
    within(CsmsServer::start(config)).await.unwrap()
}

async fn connect_station(
    handle: &CsmsHandle,
    protocol: &str,
    authorization: Option<&str>,
) -> Station {
    let mut request = format!("{}/CP-A", handle.url())
        .into_client_request()
        .unwrap();
    if !protocol.is_empty() {
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, protocol.parse().unwrap());
    }
    if let Some(value) = authorization {
        request
            .headers_mut()
            .insert(AUTHORIZATION, value.parse().unwrap());
    }
    within(connect_async(request)).await.unwrap().0
}

async fn listen() -> (TcpListener, String) {
    let listener = within(TcpListener::bind("127.0.0.1:0")).await.unwrap();
    let url = format!("ws://{}/prefix", listener.local_addr().unwrap());
    (listener, url)
}

async fn accept(
    listener: &TcpListener,
    protocol: &str,
    inspect: impl FnOnce(&Request) + Unpin,
) -> WebSocketStream<TcpStream> {
    let (tcp, _) = within(listener.accept()).await.unwrap();
    #[allow(clippy::result_large_err)]
    let callback = |request: &Request, mut response: Response| -> Result<Response, ErrorResponse> {
        inspect(request);
        if !protocol.is_empty() {
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, protocol.parse().unwrap());
        }
        Ok(response)
    };
    within(accept_hdr_async(tcp, callback)).await.unwrap()
}

async fn pending_upgrade(listener: &TcpListener) -> (TcpStream, String) {
    let (tcp, _) = within(listener.accept()).await.unwrap();
    let mut tcp = BufReader::new(tcp);
    let mut request = String::new();
    within(async {
        loop {
            assert_ne!(tcp.read_line(&mut request).await.unwrap(), 0);
            if request.ends_with("\r\n\r\n") {
                break;
            }
        }
    })
    .await;
    assert!(request.starts_with("GET /prefix/CP-A HTTP/1.1\r\n"));
    let key = request
        .lines()
        .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    (tcp.into_inner(), derive_accept_key(key.as_bytes()))
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut WebSocketStream<S>, text: &str) {
    within(ws.send(Message::text(text))).await.unwrap();
}

async fn recv<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut WebSocketStream<S>) -> Message {
    within(ws.next()).await.unwrap().unwrap()
}

async fn text<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut WebSocketStream<S>) -> String {
    recv(ws).await.into_text().unwrap().to_string()
}

async fn close<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut WebSocketStream<S>, code: u16) {
    within(ws.close(Some(CloseFrame {
        code: code.into(),
        reason: "peer reason".into(),
    })))
    .await
    .unwrap();
}

async fn expect_close<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    code: u16,
    reason: &str,
) {
    let Message::Close(Some(frame)) = recv(ws).await else {
        panic!("expected a close frame")
    };
    assert_eq!(u16::from(frame.code), code);
    assert_eq!(frame.reason.as_str(), reason);
}

async fn expect_upstream_failure(
    events: &mut broadcast::Receiver<CsmsEvent>,
    url: &str,
    reason: Option<&str>,
) {
    within(async {
        loop {
            if let CsmsEvent::UpstreamFailed {
                station,
                url: actual,
                reason: why,
            } = events.recv().await.unwrap()
            {
                assert_eq!(station, "CP-A");
                assert_eq!(actual, format!("{url}/CP-A"));
                assert_ne!(why, "");
                if let Some(reason) = reason {
                    assert_eq!(why, reason);
                }
                break;
            }
        }
        loop {
            if let CsmsEvent::Disconnected { station, reason } = events.recv().await.unwrap() {
                assert_eq!(station, "CP-A");
                assert_eq!(reason, DisconnectReason::UpstreamClosed);
                break;
            }
        }
    })
    .await;
}

const BOOT: &str =
    r#"[ 2, "boot", "BootNotification", {"chargePointModel":"M","chargePointVendor":"V"} ]"#;
const BOOT_RESULT: &str =
    r#"[ 3, "boot", {"status":"Pending","currentTime":"2026-11-28T12:00:00Z","interval":42} ]"#;

#[tokio::test]
async fn relay_boot_wire_and_state() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    send(&mut station, BOOT).await;
    assert_eq!(text(&mut upstream).await, BOOT);
    send(&mut upstream, BOOT_RESULT).await;
    assert_eq!(text(&mut station).await, BOOT_RESULT);
    let boot = relay.state("CP-A").unwrap().boot.unwrap();
    assert_eq!(boot.vendor, "V");
    assert_eq!(boot.model, "M");
    assert_eq!(boot.interval, Some(42));
    assert_eq!(serde_json::to_value(boot.registration).unwrap(), "Pending");
}

async fn local_interception(
    action: &str,
    payload: serde_json::Value,
    reply: Frame,
    setup: impl FnOnce(&CsmsHandle),
) {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    setup(&relay);
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    send(
        &mut station,
        &Frame::call("local", action, payload).to_json_string(),
    )
    .await;
    assert_eq!(Frame::parse(&text(&mut station).await).unwrap(), reply);
    // The next wire frame is the barrier. A leaked CALL would precede it.
    send(&mut station, BOOT).await;
    assert_eq!(text(&mut upstream).await, BOOT);
}

#[tokio::test]
async fn relay_station_rule_intercepts() {
    let payload = json!({"currentTime":"2026-11-28T12:00:00Z"});
    local_interception(
        "Heartbeat",
        json!({}),
        Frame::call_result("local", payload.clone()),
        |relay| {
            relay
                .respond_scoped(&Scope::global(), "Heartbeat", json!({"global":true}))
                .unwrap();
            relay
                .respond_scoped(&Scope::station("CP-A"), "Heartbeat", payload)
                .unwrap();
        },
    )
    .await;
}

#[tokio::test]
async fn relay_fault_intercepts() {
    local_interception(
        "Authorize",
        json!({"idTag":"tag"}),
        Frame::call_error(
            "local",
            kirby_csms_core::ErrorCode::InternalError,
            "injected CALLERROR",
        ),
        |relay| {
            relay
                .respond_scoped(&Scope::station("CP-A"), "Authorize", json!({}))
                .unwrap();
            relay.inject(Fault::call_error("Authorize"));
        },
    )
    .await;
}

#[tokio::test]
async fn relay_does_not_sign_a_request_the_upstream_accepted() {
    let (listener, url) = listen().await;
    let (ca, _) = signing_ca();
    let relay = start(&url, "ocpp1.6", |config| config.signing_ca = Some(ca)).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    // The local CA refuses this CSR (its common name is not the station id) before any
    // await of the signing task: an attempt to sign emits `SigningRefused` at once. The task
    // would be spawned before the answer is written to the station, so on this
    // single-threaded test runtime it runs before the station reads the answer.
    let call =
        Frame::call("sign", "SignCertificate", json!({ "csr": csr("CP-OTHER") })).to_json_string();
    send(&mut station, &call).await;
    assert_eq!(text(&mut upstream).await, call);
    let accepted = r#"[3,"sign",{"status":"Accepted"}]"#;
    send(&mut upstream, accepted).await;
    assert_eq!(text(&mut station).await, accepted);
    // The request is still tracked, as if this server had answered it.
    assert!(relay.state("CP-A").unwrap().certificate_request.is_some());
    send(&mut upstream, "upstream barrier").await;
    assert_eq!(text(&mut station).await, "upstream barrier");
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(
                &event,
                CsmsEvent::SigningRefused { .. }
                    | CsmsEvent::Frame {
                        frame: Frame::Call { .. },
                        direction: Direction::Out,
                        ..
                    }
            ),
            "the relay tried to sign locally: {event:?}"
        );
    }
}

#[tokio::test]
async fn relay_folds_a_locally_answered_call_before_publishing_it_and_signs_it() {
    let (listener, url) = listen().await;
    let (ca, _) = signing_ca();
    let relay = start(&url, "ocpp1.6", |config| config.signing_ca = Some(ca)).await;
    let accepted = json!({ "status": "Accepted" });
    relay
        .respond_scoped(&Scope::station("CP-A"), "SignCertificate", accepted.clone())
        .unwrap();
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let _upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    let call = Frame::call("sign", "SignCertificate", json!({ "csr": csr("CP-A") }));
    send(&mut station, &call.to_json_string()).await;
    assert_eq!(
        Frame::parse(&text(&mut station).await).unwrap(),
        Frame::call_result("sign", accepted)
    );
    let Frame::Call { action, .. } = Frame::parse(&text(&mut station).await).unwrap() else {
        panic!("expected the CertificateSigned of the local CA")
    };
    assert_eq!(action, "CertificateSigned");
    // Whoever sees the CALL frame (a script's `wait_call`) also sees its effect.
    let mut changed = false;
    within(async {
        loop {
            match events.recv().await.unwrap() {
                CsmsEvent::Connected { .. } => changed = false,
                CsmsEvent::StateChanged { station } if station == "CP-A" => changed = true,
                CsmsEvent::Frame {
                    frame: Frame::Call { action, .. },
                    ..
                } if action == "SignCertificate" => break,
                _ => {}
            }
        }
    })
    .await;
    assert!(changed, "the state change comes before the CALL frame");
}

#[tokio::test]
async fn relay_upstream_remote_start() {
    for (protocol, call) in [
        (
            "ocpp1.6",
            r#"[ 2, "remote", "RemoteStartTransaction", {"idTag":"tag"} ]"#,
        ),
        (
            "ocpp2.0.1",
            r#"[ 2, "remote", "RequestStartTransaction", {"remoteStartId":17,"idToken":{"idToken":"tag","type":"Local"}} ]"#,
        ),
    ] {
        let (listener, url) = listen().await;
        let relay = start(&url, protocol, |_| {}).await;
        let mut station = connect_station(&relay, protocol, None).await;
        let mut upstream = accept(&listener, protocol, |_| {}).await;
        send(&mut upstream, call).await;
        assert_eq!(text(&mut station).await, call);
        let result = r#"[ 3, "remote", {"status":"Accepted"} ]"#;
        send(&mut station, result).await;
        assert_eq!(text(&mut upstream).await, result);
    }
}

async fn upstream_id_collision(protocol: &str, reply_prefix: &str, reply_fields: &str) {
    let (listener, url) = listen().await;
    let relay = start(&url, protocol, |_| {}).await;
    let mut station = connect_station(&relay, protocol, None).await;
    let mut upstream = accept(&listener, protocol, |_| {}).await;
    let station_reply = async {
        let call = Frame::parse(&text(&mut station).await).unwrap();
        let reply = Frame::call_result(call.id(), json!({"status":"Accepted"}));
        send(&mut station, &reply.to_json_string()).await;
        reply
    };
    let (local, result) = tokio::join!(
        within(relay.call("CP-A", "Reset", json!({"type":"Soft"}))),
        station_reply
    );
    assert_eq!(local.unwrap(), result);
    let id = result.id();
    let call_fields = r#", "Reset", { "z":1.00, "a":"\u0061" } ]"#;
    send(&mut upstream, &format!(r#"[ 2, "{id}"{call_fields}"#)).await;
    assert_eq!(
        text(&mut station).await,
        format!(r#"[ 2, "csms-u1"{call_fields}"#)
    );
    let sent = relay.history_tail("CP-A", 1).unwrap().pop().unwrap();
    assert_eq!(sent.direction, Direction::Out);
    assert_eq!(sent.frame.id(), "csms-u1");
    send(
        &mut station,
        &format!(r#"{reply_prefix}"csms-u1"{reply_fields}"#),
    )
    .await;
    assert_eq!(
        text(&mut upstream).await,
        format!(r#"{reply_prefix}"{id}"{reply_fields}"#)
    );
    let received = relay.history_tail("CP-A", 1).unwrap().pop().unwrap();
    assert_eq!(received.direction, Direction::In);
    assert_eq!(received.frame.id(), "csms-u1");
}

#[tokio::test]
async fn relay_restores_upstream_id_in_call_result() {
    upstream_id_collision("ocpp1.6", "[ 3, ", r#", {"status": "Accepted"} ]"#).await;
}

#[tokio::test]
async fn relay_restores_upstream_id_in_call_error() {
    upstream_id_collision(
        "ocpp1.6",
        "[ 4, ",
        r#", "InternalError", "didn't \u0072eset", { "attempts": 1.00 } ]"#,
    )
    .await;
}

#[tokio::test]
async fn relay_restores_upstream_id_in_call_result_error() {
    upstream_id_collision(
        "ocpp2.1",
        "[ 5, ",
        r#", "FormatViolation", "bad response", { "attempts": 1.00 } ]"#,
    )
    .await;
}

#[tokio::test]
async fn relay_preserves_unreserved_upstream_id_and_wire_text() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    let call = r#"[ 2, "abc-7", "Reset", { "type": "Soft" } ]"#;
    send(&mut upstream, call).await;
    assert_eq!(text(&mut station).await, call);
    let reply = r#"[ 3, "abc-7", { "status": "Accepted" } ]"#;
    send(&mut station, reply).await;
    assert_eq!(text(&mut upstream).await, reply);
}

#[tokio::test]
async fn relay_local_call_waits_for_upstream_call() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    let remote = r#"[2,"csms-1","RemoteStartTransaction",{"idTag":"tag"}]"#;
    send(&mut upstream, remote).await;
    assert_eq!(
        text(&mut station).await,
        r#"[2,"csms-u1","RemoteStartTransaction",{"idTag":"tag"}]"#
    );
    let local = relay.call("CP-A", "Reset", json!({"type":"Soft"}));
    tokio::pin!(local);
    poll_fn(|cx| {
        assert!(local.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    send(&mut upstream, "upstream barrier").await;
    assert_eq!(text(&mut station).await, "upstream barrier");
    let response = r#"[ 3, "csms-u1", {"status":"Accepted"} ]"#;
    send(&mut station, response).await;
    assert_eq!(
        text(&mut upstream).await,
        r#"[ 3, "csms-1", {"status":"Accepted"} ]"#
    );
    let Frame::Call { id, action, .. } = Frame::parse(&text(&mut station).await).unwrap() else {
        panic!("expected queued local CALL")
    };
    assert_eq!(action, "Reset");
    assert_eq!(id, "csms-1");
    let result = Frame::call_result(id, json!({"status":"Accepted"}));
    send(&mut station, &result.to_json_string()).await;
    assert_eq!(within(local).await.unwrap(), result);
    send(&mut station, BOOT).await;
    assert_eq!(text(&mut upstream).await, BOOT);
}

#[tokio::test]
async fn relay_upstream_calls_wait_for_late_local_reply_in_order() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    let station_and_upstream = async {
        let call = Frame::parse(&text(&mut station).await).unwrap();
        assert_eq!(call.id(), "csms-1");
        let first = r#"[ 2, "csms-1", "RemoteStartTransaction", {"idTag":"tag"} ]"#;
        let second = r#"[ 2, "next", "RemoteStopTransaction", {"transactionId":42} ]"#;
        send(&mut upstream, first).await;
        send(&mut upstream, second).await;
        send(&mut upstream, "queued barrier").await;
        assert_eq!(text(&mut station).await, "queued barrier");
        second
    };
    let (local, second) = within(async {
        tokio::join!(
            relay.call_timeout(
                "CP-A",
                "Reset",
                json!({"type":"Soft"}),
                Duration::from_secs(1)
            ),
            station_and_upstream,
        )
    })
    .await;
    assert!(matches!(local, Err(CsmsError::Timeout { .. })));
    send(&mut upstream, "timeout barrier").await;
    assert_eq!(text(&mut station).await, "timeout barrier");
    send(&mut station, r#"[3,"csms-1",{"status":"Rejected"}]"#).await;
    assert_eq!(
        text(&mut station).await,
        r#"[ 2, "csms-u1", "RemoteStartTransaction", {"idTag":"tag"} ]"#
    );
    let reply = r#"[ 3, "csms-u1", {"status":"Accepted"} ]"#;
    send(&mut station, reply).await;
    assert_eq!(
        text(&mut upstream).await,
        r#"[ 3, "csms-1", {"status":"Accepted"} ]"#
    );
    assert_eq!(text(&mut station).await, second);
}

#[tokio::test]
async fn relay_upstream_call_queue_is_bounded() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    let first = r#"[2,"outstanding","RemoteStartTransaction",{"idTag":"tag"}]"#;
    send(&mut upstream, first).await;
    assert_eq!(text(&mut station).await, first);
    for n in 0..64 {
        send(
            &mut upstream,
            &Frame::call(n.to_string(), "Reset", json!({"type":"Soft"})).to_json_string(),
        )
        .await;
    }
    send(&mut upstream, "queue within cap").await;
    assert_eq!(text(&mut station).await, "queue within cap");
    send(&mut upstream, r#"[2,"overflow","Reset",{"type":"Soft"}]"#).await;
    expect_close(&mut upstream, 1011, "").await;
    expect_close(&mut station, 1011, "upstream closed").await;
    expect_upstream_failure(&mut events, &url, Some("relay queue full")).await;
}

#[tokio::test]
async fn relay_transparent_malformed_and_unknown_replies() {
    let (listener, url) = listen().await;
    let relay = start(&url, "", |config| {
        config.subprotocol = SubprotocolPolicy::Omit;
    })
    .await;
    relay.respond("Heartbeat", |_| panic!("relay invoked the responder"));
    let mut station = connect_station(&relay, "", None).await;
    let mut upstream = accept(&listener, "", |request| {
        assert!(!request.headers().contains_key(SEC_WEBSOCKET_PROTOCOL));
    })
    .await;
    let malformed = r#"[2,"bad","Heartbeat",[]]"#;
    send(&mut station, malformed).await;
    assert_eq!(text(&mut upstream).await, malformed);
    let invalid_payload = r#"[2,"invalid","Heartbeat",{"unexpected":1}]"#;
    send(&mut station, invalid_payload).await;
    assert_eq!(text(&mut upstream).await, invalid_payload);
    let unknown_reply = r#"[ 3, "unknown", {"unrecognized":1} ]"#;
    send(&mut upstream, unknown_reply).await;
    assert_eq!(text(&mut station).await, unknown_reply);
}

#[tokio::test]
async fn relay_rejects_oversized_upstream_message() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |config| config.max_message_size = 256).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    send(&mut upstream, &"x".repeat(257)).await;
    expect_close(&mut station, 1011, "upstream closed").await;
    expect_upstream_failure(&mut events, &url, Some("closed by upstream (1006)")).await;
}

#[tokio::test]
async fn relay_http_refusal() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |config| {
        let url = &mut config.upstream.as_mut().unwrap().url;
        url.set_username("upstream-user").unwrap();
        url.set_password(Some("upstream-pass")).unwrap();
    })
    .await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let (tcp, _) = within(listener.accept()).await.unwrap();
    #[allow(clippy::result_large_err)]
    let reject = |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
        Err(Response::builder().status(401).body(None).unwrap())
    };
    assert!(within(accept_hdr_async(tcp, reject)).await.is_err());
    expect_close(&mut station, 1011, "upstream unavailable").await;
    expect_upstream_failure(&mut events, &url, None).await;
}

#[tokio::test]
async fn relay_upstream_unreachable() {
    // Keep the port bound without listening except on macOS, where that can queue connects.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = socket.local_addr().unwrap();
    let _bound = if cfg!(target_os = "macos") {
        None
    } else {
        Some(socket)
    };
    let url = format!("ws://{addr}/prefix");
    let relay = start(&url, "ocpp1.6", |config| {
        config.upstream.as_mut().unwrap().connect_timeout = Duration::from_secs(2);
    })
    .await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    expect_close(&mut station, 1011, "upstream unavailable").await;
    expect_upstream_failure(&mut events, &url, None).await;
}

#[tokio::test]
async fn relay_upstream_close_code() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    close(&mut upstream, 4000).await;
    expect_close(&mut station, 4000, "upstream closed").await;
    expect_upstream_failure(&mut events, &url, Some("closed by upstream (4000)")).await;
}

#[tokio::test]
async fn relay_station_close_code() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let mut upstream = accept(&listener, "ocpp1.6", |_| {}).await;
    send(&mut station, BOOT).await;
    assert_eq!(text(&mut upstream).await, BOOT);
    close(&mut station, 1001).await;
    expect_close(&mut upstream, 1001, "").await;
}

#[tokio::test]
async fn relay_station_close_aborts_pending_upgrade() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let (mut upstream, _) = pending_upgrade(&listener).await;
    close(&mut station, 1001).await;
    within(async {
        tokio::join!(expect_close(&mut station, 1001, "peer reason"), async {
            assert_eq!(upstream.read(&mut [0]).await.unwrap(), 0);
        });
        loop {
            match events.recv().await.unwrap() {
                CsmsEvent::Disconnected { station, reason } => {
                    assert_eq!(station, "CP-A");
                    assert_eq!(reason, DisconnectReason::Closed);
                    break;
                }
                CsmsEvent::UpstreamFailed { .. } => panic!("unexpected upstream failure"),
                _ => {}
            }
        }
    })
    .await;
}

#[tokio::test]
async fn relay_buffers_station_text_during_pending_upgrade() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let (mut tcp, accept) = pending_upgrade(&listener).await;
    send(&mut station, BOOT).await;
    let heartbeat = r#"[2,"hb","Heartbeat",{}]"#;
    send(&mut station, heartbeat).await;
    // The pong confirms the relay read both CALLs before the upstream upgrade.
    let ping = vec![1, 2, 3].into();
    within(station.send(Message::Ping(ping))).await.unwrap();
    assert_eq!(
        recv(&mut station).await,
        Message::Pong(vec![1, 2, 3].into())
    );
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: ocpp1.6\r\n\r\n"
    );
    within(tcp.write_all(response.as_bytes())).await.unwrap();
    let mut upstream = within(WebSocketStream::from_raw_socket(tcp, Role::Server, None)).await;
    assert_eq!(text(&mut upstream).await, BOOT);
    assert_eq!(text(&mut upstream).await, heartbeat);
    send(&mut upstream, BOOT_RESULT).await;
    assert_eq!(text(&mut station).await, BOOT_RESULT);
}

#[tokio::test]
async fn relay_pending_upgrade_queue_is_bounded() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |_| {}).await;
    let mut events = relay.subscribe();
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    let (mut upstream, _) = pending_upgrade(&listener).await;
    for _ in 0..64 {
        send(&mut station, BOOT).await;
    }
    within(station.send(Message::Ping(vec![1].into())))
        .await
        .unwrap();
    assert_eq!(recv(&mut station).await, Message::Pong(vec![1].into()));
    send(&mut station, BOOT).await;
    expect_close(&mut station, 1011, "relay queue full").await;
    assert_eq!(within(upstream.read(&mut [0])).await.unwrap(), 0);
    expect_upstream_failure(&mut events, &url, Some("relay queue full")).await;
}

#[tokio::test]
async fn relay_passes_authorization_and_subprotocol() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp1.6", |config| {
        config.security.profile = SecurityProfile::BasicAuth;
        config.security.default_key = Some("key".to_owned());
    })
    .await;
    let mut station = connect_station(&relay, "ocpp1.6", Some(AUTH)).await;
    let mut upstream = accept(&listener, "ocpp1.6", |request| {
        assert_eq!(request.headers()[AUTHORIZATION], AUTH);
        assert_eq!(request.headers()[SEC_WEBSOCKET_PROTOCOL], "ocpp1.6");
        assert_eq!(request.uri().path(), "/prefix/CP-A");
    })
    .await;
    send(&mut station, BOOT).await;
    assert_eq!(text(&mut upstream).await, BOOT);
}

#[tokio::test]
async fn relay_rejects_wrong_or_missing_subprotocol() {
    for protocol in ["ocpp2.0.1", ""] {
        let (listener, url) = listen().await;
        let relay = start(&url, "ocpp1.6", |_| {}).await;
        let mut events = relay.subscribe();
        let mut station = connect_station(&relay, "ocpp1.6", None).await;
        let _upstream = accept(&listener, protocol, |_| {}).await;
        expect_close(&mut station, 1011, "upstream unavailable").await;
        expect_upstream_failure(&mut events, &url, None).await;
    }
}

#[tokio::test]
async fn relay_upstream_wss() {
    let upstream = within(MockCsms::start(CsmsOptions {
        tls: Some(TlsOpts::default()),
        ..CsmsOptions::default()
    }))
    .await
    .unwrap();
    let cert =
        CertificateDer::from_pem_slice(upstream.tls_material().unwrap().ca_cert_pem().as_bytes())
            .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let relay = start(upstream.url(), "ocpp1.6", |config| {
        config.upstream.as_mut().unwrap().tls = Some(Arc::new(tls));
    })
    .await;
    let mut station = connect_station(&relay, "ocpp1.6", None).await;
    send(&mut station, BOOT).await;
    assert_eq!(
        upstream
            .wait_for_call("BootNotification", STEP)
            .await
            .unwrap()["chargePointModel"],
        "M"
    );
    assert!(
        matches!(Frame::parse(&text(&mut station).await).unwrap(), Frame::CallResult { id, .. } if id == "boot")
    );
}

#[tokio::test]
async fn relay_v21_send_and_call_result_error_both_ways() {
    let (listener, url) = listen().await;
    let relay = start(&url, "ocpp2.1", |_| {}).await;
    let mut station = connect_station(&relay, "ocpp2.1", None).await;
    let mut upstream = accept(&listener, "ocpp2.1", |_| {}).await;
    for raw in [
        r#"[ 6, "send", "MeterValues", {"evseId":1,"meterValue":[]} ]"#,
        r#"[ 5, "result", "FormatViolation", "bad response", {} ]"#,
    ] {
        send(&mut station, raw).await;
        assert_eq!(text(&mut upstream).await, raw);
        send(&mut upstream, raw).await;
        assert_eq!(text(&mut station).await, raw);
    }
}
