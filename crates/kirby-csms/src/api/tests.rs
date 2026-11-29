use std::sync::Arc;
use std::time::{Duration, Instant};

use kirby_csms_core::{CsmsConfig, CsmsServer};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use super::limits::PAYLOAD_BUDGET;
use super::meta::ROUTES;
use super::{bind, spawn};

fn check_openapi_refs(value: &serde_json::Value, root: &serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            if let Some(reference) = object.get("$ref").and_then(serde_json::Value::as_str) {
                assert!(
                    reference.starts_with("#/"),
                    "external reference: {reference}"
                );
                let resolved = reference[2..]
                    .split('/')
                    .try_fold(root, |current, key| current.get(key));
                assert!(resolved.is_some(), "unresolved reference: {reference}");
            }
            for child in object.values() {
                check_openapi_refs(child, root);
            }
        }
        serde_json::Value::Array(array) => {
            for child in array {
                check_openapi_refs(child, root);
            }
        }
        _ => {}
    }
}

/// The paths of `router()` are exactly the paths of `ROUTES`: the index lists every route
/// and no phantom one.
#[test]
fn routes_table_matches_the_router_definition() {
    let source = include_str!("mod.rs");
    let start = source.find("fn router(").unwrap();
    let end = start + source[start..].find("\n}\n").unwrap();
    let mut paths: Vec<&str> = Vec::new();
    let mut rest = &source[start..end];
    while let Some(at) = rest.find("\"/v1") {
        let tail = &rest[at + 1..];
        let close = tail.find('"').unwrap();
        paths.push(&tail[..close]);
        rest = &tail[close..];
    }
    let mut table: Vec<&str> = ROUTES.iter().map(|(path, _)| *path).collect();
    paths.sort_unstable();
    table.sort_unstable();
    assert_eq!(paths, table);
}

/// The published OpenAPI document covers exactly the routes and methods served by the API.
#[test]
fn openapi_document_matches_the_route_table() {
    let document: serde_json::Value =
        serde_json::from_str(include_str!("../../../../docs/kirby-csms-openapi.json")).unwrap();
    assert_eq!(document["openapi"], "3.1.0");
    let paths = document["paths"].as_object().unwrap();
    let mut documented = Vec::new();
    let mut operation_ids = Vec::new();
    for (path, item) in paths {
        let methods = item.as_object().unwrap();
        let templated: Vec<&str> = path
            .split('/')
            .filter_map(|part| {
                part.strip_prefix('{')
                    .and_then(|name| name.strip_suffix('}'))
            })
            .collect();
        for method in ["get", "post", "put", "delete", "patch", "options", "head"] {
            let Some(operation) = methods.get(method) else {
                continue;
            };
            operation_ids.push(operation["operationId"].as_str().unwrap());
            documented.push((path.as_str(), method.to_ascii_uppercase()));
            for name in &templated {
                let declared = item["parameters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(operation["parameters"].as_array().into_iter().flatten())
                    .any(|parameter| {
                        let parameter = parameter["$ref"]
                            .as_str()
                            .and_then(|reference| {
                                reference.strip_prefix("#/components/").map(|tail| {
                                    tail.split('/')
                                        .fold(&document["components"], |current, key| {
                                            current.get(key).unwrap_or(&serde_json::Value::Null)
                                        })
                                })
                            })
                            .unwrap_or(parameter);
                        parameter["name"] == *name
                            && parameter["in"] == "path"
                            && parameter["required"] == true
                    });
                assert!(
                    declared,
                    "{method} {path} lacks required path parameter {name}"
                );
            }
        }
    }
    let mut expected: Vec<(String, String)> = ROUTES
        .iter()
        .flat_map(|(path, methods)| {
            methods
                .iter()
                .map(|method| ((*path).to_owned(), method.to_ascii_lowercase()))
        })
        .collect();
    let mut actual: Vec<(String, String)> = documented
        .into_iter()
        .map(|(path, method)| (path.to_owned(), method.to_ascii_lowercase()))
        .collect();
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
    operation_ids.sort_unstable();
    operation_ids.dedup();
    assert_eq!(
        operation_ids.len(),
        expected.len(),
        "operationId values must be unique"
    );

    check_openapi_refs(&document, &document);
}

#[tokio::test]
async fn bulk_admission_is_shared_and_rejects_before_any_call() {
    use kirby_ocpp_core::station::Snapshot;
    use kirby_ocpp_core::{Station, StationConfig, SystemClock};

    async fn post(addr: std::net::SocketAddr) -> String {
        let body = r#"{"station":"CP-*","action":"GetConfiguration"}"#;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!(
                    "POST /v1/calls HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            stream.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        response
    }

    let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let mut stations = Vec::new();
    for id in ["CP-a", "CP-b"] {
        let mut config = StationConfig::new(csms.url()).with_charge_point_id(id);
        config.persist = false;
        let (station, _) = Station::spawn(config, Arc::new(SystemClock));
        station.connect().await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            station.watch_snapshot().wait_for(Snapshot::booted),
        )
        .await
        .unwrap()
        .unwrap();
        stations.push(station);
    }
    let commands = crate::commands::CommandLimits {
        slots: Arc::new(Semaphore::new(2)),
        payload: Arc::new(Semaphore::new(1024 * 1024)),
    };
    let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api = spawn(listener, csms.clone(), commands.clone(), None, None);
    let held = commands.try_reserve(1, 0).unwrap();
    assert!(post(addr).await.contains(" 429 "));
    drop(held);
    let held = commands.try_reserve(0, 1024 * 1024).unwrap();
    assert!(post(addr).await.contains(" 429 "));
    for id in ["CP-a", "CP-b"] {
        assert!(!csms.history(id).unwrap().iter().any(|entry| matches!(&entry.frame, kirby_csms_core::Frame::Call { action, .. } if action == "GetConfiguration")));
    }
    drop(held);
    assert!(post(addr).await.contains(" 200 "));
    assert_eq!(commands.slots.available_permits(), 2);
    assert_eq!(commands.payload.available_permits(), 1024 * 1024);
    for station in stations {
        station.shutdown().await.unwrap();
    }
    api.finish().await;
    csms.shutdown().await;
}

/// The bodies of calls in flight count against the budget; beyond it a request gets 429,
/// and a finished call gives its share back.
#[tokio::test]
async fn request_data_held_by_calls_in_flight_is_capped() {
    let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let station_addr = csms.local_addr();
    let mut silent = TcpStream::connect(station_addr).await.unwrap();
    silent
        .write_all(
            format!(
                "GET /ocpp/CP-1 HTTP/1.1\r\nHost: {station_addr}\r\nConnection: Upgrade\r\n\
                 Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Protocol: ocpp1.6\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut handshake = Vec::new();
    let mut byte = [0_u8; 1];
    while !handshake.ends_with(b"\r\n\r\n") {
        silent.read_exact(&mut byte).await.unwrap();
        handshake.push(byte[0]);
    }
    let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api = spawn(
        listener,
        csms.clone(),
        crate::commands::CommandLimits {
            slots: Arc::new(Semaphore::new(16)),
            payload: Arc::new(Semaphore::new(3000)),
        },
        None,
        None,
    );
    let post = move |timeout_ms: u32| async move {
        let body = json!({
            "action": "DataTransfer",
            "payload": {"vendorId": "x", "data": "a".repeat(1000)},
            "timeout_ms": timeout_ms,
        })
        .to_string();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "POST /v1/stations/CP-1/calls HTTP/1.1\r\nHost: {addr}\r\n\
             Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw).await;
        String::from_utf8_lossy(&raw).into_owned()
    };
    // Two calls fit (about 1.1 KB each); they wait for the silent station.
    // A held call that loses the race for the budget to a probe tries again.
    let waiting: Vec<_> = (0..2)
        .map(|_| {
            tokio::spawn(async move {
                while post(600_000).await.contains(" 429 ") {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
        })
        .collect();
    // Probes that slip in before both are held give their share back after 300 ms.
    let started = Instant::now();
    loop {
        let answer = post(300).await;
        if answer.contains(" 429 ") {
            assert!(answer.contains("request data"), "{answer}");
            break;
        }
        assert!(answer.contains(" 200 "), "{answer}");
        assert!(started.elapsed() < Duration::from_secs(30), "never saw 429");
        // Without a pause the next probe grabs the share the last one gave back before a
        // held call (retrying every 20 ms) can: the loop would then take many seconds.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for task in waiting {
        task.abort();
    }
    api.finish().await;
    csms.shutdown().await;
}

#[tokio::test]
async fn finish_closes_connections_that_are_still_open() {
    let csms = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api = spawn(
        listener,
        csms.clone(),
        crate::commands::CommandLimits {
            slots: Arc::new(Semaphore::new(4)),
            payload: Arc::new(Semaphore::new(PAYLOAD_BUDGET)),
        },
        None,
        None,
    );
    // One connection idle, one with a request body that never completes.
    let mut idle = TcpStream::connect(addr).await.unwrap();
    let mut stalled = TcpStream::connect(addr).await.unwrap();
    stalled
        .write_all(
            format!(
                "POST /v1/rules/Heartbeat HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 50\r\n\r\n{{"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let started = Instant::now();
    api.finish().await;
    assert!(started.elapsed() < Duration::from_secs(6));
    // The listener is gone with the server.
    assert!(TcpStream::connect(addr).await.is_err());
    for stream in [&mut idle, &mut stalled] {
        // Closed by the server: end of stream or a reset, not a hang.
        let mut rest = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut rest))
            .await
            .expect("connection still open after finish");
        drop(read);
    }
    csms.shutdown().await;
}
