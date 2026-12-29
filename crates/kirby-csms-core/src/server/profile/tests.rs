use super::Decision::{Accept, Refuse, Silent};
use super::Endpoint::{Alternate, Other, Primary};
use super::*;
use crate::server::{CallSlots, Peer, PeerIdentity, WebSocketConfig, accept_station};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

#[test]
fn fallback_ignores_two_alternate_attempts_and_accepts_only_the_original_profile() {
    let now = Instant::now();
    for mode in [ProfileRoute::Migrate, ProfileRoute::Fallback] {
        for wrong in [Primary, Other] {
            assert!(Stage::Start.attempt(mode, wrong, now).is_err());
        }
    }
    let mut stage = Stage::default();
    assert_eq!(
        stage.attempt(ProfileRoute::Migrate, Alternate, now),
        Ok(Accept)
    );
    assert!(
        stage
            .attempt(ProfileRoute::Migrate, Alternate, now)
            .is_err()
    );
    let mut stage = Stage::default();
    for _ in 0..2 {
        let mut early = stage;
        assert!(early.attempt(ProfileRoute::Fallback, Primary, now).is_err());
        assert_eq!(
            stage.attempt(ProfileRoute::Fallback, Alternate, now),
            Ok(Silent)
        );
    }
    let mut late = stage;
    assert!(
        late.attempt(ProfileRoute::Fallback, Alternate, now)
            .is_err()
    );
    assert_eq!(
        stage.attempt(ProfileRoute::Fallback, Primary, now),
        Ok(Accept)
    );
}

#[test]
fn endpoint_matches_the_entire_prefix() {
    for (path, expected) in [
        ("/ocpp/CP", Primary),
        ("/ocpp-alternate/CP", Alternate),
        ("/some/ocpp/CP", Other),
        ("/ocpp/extra/CP", Other),
        ("/ocpp/CP/", Other),
        ("/CP", Other),
    ] {
        assert_eq!(Endpoint::of(path), expected);
    }
}

#[tokio::test]
async fn only_a_silent_upgrade_closes_without_writing_a_response() {
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicBool, Ordering};

    timeout(Duration::from_secs(3), async {
        for refuse in [false, true] {
            let (socket, mut peer) = tokio::io::duplex(128);
            let flag = Arc::new(AtomicBool::new(false));
            let mut socket = UpgradeStream::new(socket, Some(flag.clone()));
            peer.write_all(b"request").await.unwrap();
            let mut buf = [0; 7];
            socket.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf, *b"request");
            flag.store(refuse, Ordering::Relaxed);
            let write = socket.write_all(b"reply").await;
            if refuse {
                assert_eq!(write.unwrap_err().kind(), ErrorKind::ConnectionAborted);
                assert!(socket.write_all(b"again").await.is_err());
            } else {
                write.unwrap();
                assert_eq!(Arc::strong_count(&flag), 1);
            }
            socket.shutdown().await.unwrap();
            let mut out = Vec::new();
            peer.read_to_end(&mut out).await.unwrap();
            assert_eq!(
                out.as_slice(),
                if refuse { b"".as_slice() } else { b"reply" }
            );
        }
    })
    .await
    .unwrap();
}

async fn listener() -> (CsmsHandle, ConnectedSession) {
    use crate::{CsmsConfig, CsmsServer, SubprotocolPolicy, server_config_from_pem};
    let (cert, key) = crate::signing::tests::ca_pem("Test server", false);
    let mut config = CsmsConfig::new("127.0.0.1:0".parse().unwrap());
    config.tls = Some(server_config_from_pem(cert.as_bytes(), key.as_bytes()).unwrap());
    config.subprotocol = SubprotocolPolicy::Require(Protocol::V201.token().to_owned());
    config.security.profile = SecurityProfile::BasicAuthTls;
    config.security.default_key = Some(uuid::Uuid::new_v4().simple().to_string());
    let csms = timeout(Duration::from_secs(5), CsmsServer::start(config))
        .await
        .unwrap()
        .unwrap();
    crate::server::tests::register(&csms.inner, Protocol::V201.token());
    let session = csms.connected_session("CP").unwrap();
    {
        let mut state = csms.inner.lock();
        let link = state
            .stations
            .get_mut("CP")
            .unwrap()
            .session
            .as_mut()
            .unwrap();
        link.endpoint = Primary;
        link.accepted_boot = true;
    }
    (csms, session)
}

const CAPACITY: usize = 1024;

async fn request(
    csms: &CsmsHandle,
    path: &str,
    protocol: &str,
    authenticated: bool,
) -> (DuplexStream, DuplexStream) {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    let password = csms.inner.config.security.key_for("CP").unwrap();
    let credentials = if authenticated {
        STANDARD.encode(format!("CP:{password}"))
    } else {
        String::new()
    };
    let request = format!(
        "GET /{path}/CP HTTP/1.1\r\nHost: localhost\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Protocol: {protocol}\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Authorization: Basic {credentials}\r\n\r\n"
    );
    let (mut peer, stream) = tokio::io::duplex(CAPACITY);
    peer.write_all(request.as_bytes()).await.unwrap();
    (peer, stream)
}

async fn handshake(csms: &CsmsHandle, stream: DuplexStream) {
    let addr = "127.0.0.1:1".parse().unwrap();
    if let Some((_socket, target)) = accept_station(
        stream,
        addr,
        PeerIdentity::NoCertificate,
        &csms.inner,
        WebSocketConfig::default(),
    )
    .await
    {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut peer = Peer::new(addr, None);
        peer.profile_stamp = target.profile_stamp;
        peer.endpoint = target.endpoint;
        csms.inner
            .register(
                &target.station,
                peer,
                target.subprotocol,
                target.admission,
                tx,
                Arc::new(CallSlots::default()),
            )
            .unwrap_or_else(|_| panic!("registration failed"));
    }
}

async fn check_status(mut peer: DuplexStream, expected: &str) {
    let mut reply = String::new();
    peer.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with(expected), "unexpected HTTP reply");
}

#[tokio::test]
async fn migration_fails_on_an_authenticated_wrong_version_even_if_the_station_retries() {
    let (csms, session) = listener().await;
    timeout(Duration::from_secs(3), async {
        let watch = csms
            .watch_profile_switch(&session, ProfileRoute::Migrate)
            .unwrap();
        for (protocol, status) in [("ocpp2.1", "HTTP/1.1 400"), ("ocpp2.0.1", "HTTP/1.1 101")] {
            let (peer, stream) = request(&csms, "ocpp-alternate", protocol, true).await;
            handshake(&csms, stream).await;
            check_status(peer, status).await;
        }
        assert!(
            watch
                .wait(0, Duration::from_secs(1))
                .await
                .unwrap_err()
                .contains("OCPP version")
        );
    })
    .await
    .unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn an_unauthenticated_wrong_version_does_not_count_as_a_profile_attempt() {
    let (csms, session) = listener().await;
    timeout(Duration::from_secs(3), async {
        let watch = csms
            .watch_profile_switch(&session, ProfileRoute::Migrate)
            .unwrap();
        let (peer, stream) = request(&csms, "ocpp-alternate", "ocpp2.1", false).await;
        handshake(&csms, stream).await;
        check_status(peer, "HTTP/1.1 401").await;
        let (peer, stream) = request(&csms, "ocpp-alternate", "ocpp2.0.1", true).await;
        handshake(&csms, stream).await;
        check_status(peer, "HTTP/1.1 101").await;
        watch.wait(0, Duration::from_secs(1)).await.unwrap();
    })
    .await
    .unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn cycle_excludes_the_time_spent_writing_the_second_refusal() {
    let (csms, session) = listener().await;
    timeout(Duration::from_secs(3), async {
        let minimum = Duration::from_millis(50);
        let route = ProfileRoute::Cycle { minimum };
        let watch = csms.watch_profile_switch(&session, route).unwrap();
        let (peer, stream) = request(&csms, "ocpp-alternate", "ocpp2.0.1", true).await;
        handshake(&csms, stream).await;
        check_status(peer, "HTTP/1.1 503").await;

        // Fill the in-memory stream so the second reply cannot start.
        let (mut peer, mut stream) = request(&csms, "ocpp", "ocpp2.0.1", true).await;
        stream.write_all(&[0; CAPACITY]).await.unwrap();
        let mut upgrade = std::pin::pin!(handshake(&csms, stream));
        assert!(timeout(minimum, &mut upgrade).await.is_err());
        let released = Instant::now();
        peer.read_exact(&mut [0; CAPACITY]).await.unwrap();
        upgrade.await;
        check_status(peer, "HTTP/1.1 503").await;

        // Use the instant the write was released so scheduling cannot delay the retry.
        assert_eq!(
            csms.inner
                .lock()
                .profile_attempt("CP", Some("ocpp2.0.1"), Alternate, released),
            Err(Refusal::Invalid)
        );
        assert!(
            watch
                .wait(0, Duration::from_secs(1))
                .await
                .unwrap_err()
                .contains("RetryBackOffWaitMinimum")
        );
    })
    .await
    .unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn cycle_fails_if_either_refusal_cannot_be_written() {
    let (csms, session) = listener().await;
    timeout(Duration::from_secs(3), async {
        let route = ProfileRoute::Cycle {
            minimum: Duration::from_secs(1),
        };
        for path in ["ocpp-alternate", "ocpp"] {
            let watch = csms.watch_profile_switch(&session, route).unwrap();
            if path == "ocpp" {
                let (peer, stream) = request(&csms, "ocpp-alternate", "ocpp2.0.1", true).await;
                handshake(&csms, stream).await;
                check_status(peer, "HTTP/1.1 503").await;
            }
            let (peer, stream) = request(&csms, path, "ocpp2.0.1", true).await;
            drop(peer);
            handshake(&csms, stream).await;
            assert!(
                watch
                    .wait(0, Duration::ZERO)
                    .await
                    .unwrap_err()
                    .contains("503")
            );
        }
    })
    .await
    .unwrap();
    csms.shutdown().await;
}

#[tokio::test]
async fn dropped_and_superseded_watches_release_only_their_own_slots() {
    let (csms, session) = listener().await;
    let start = || csms.watch_profile_switch(&session, ProfileRoute::Fallback);
    let attempt = |id, protocol| {
        csms.inner
            .lock()
            .profile_attempt(id, Some(protocol), Alternate, Instant::now())
    };
    let first = start().unwrap();
    assert!(start().is_err());
    assert_eq!(attempt("other", "ocpp2.0.1"), Ok(None));
    assert_eq!(attempt("CP", "ocpp2.0.1"), Err(Refusal::Silent));
    drop(first);
    assert_eq!(attempt("CP", "ocpp2.0.1"), Ok(None));
    let old = start().unwrap();
    assert_eq!(attempt("CP", "ocpp2.1"), Err(Refusal::Invalid));
    let new = start().unwrap();
    assert!(
        old.wait(0, Duration::from_secs(1))
            .await
            .unwrap_err()
            .contains("OCPP version")
    );
    assert!(start().is_err());
    assert_eq!(attempt("CP", "ocpp2.0.1"), Err(Refusal::Silent));
    assert!(new.wait(0, Duration::ZERO).await.is_err());
    assert_eq!(attempt("CP", "ocpp2.0.1"), Ok(None));
    csms.shutdown().await;
}

#[tokio::test]
async fn a_late_refusal_cannot_advance_or_cancel_a_new_watch() {
    let (csms, session) = listener().await;
    let route = ProfileRoute::Cycle {
        minimum: Duration::from_secs(1),
    };
    let start = || {
        let watch = csms.watch_profile_switch(&session, route).unwrap();
        assert_eq!(
            csms.inner
                .lock()
                .profile_attempt("CP", Some("ocpp2.0.1"), Alternate, Instant::now()),
            Err(Refusal::Cycle(watch.stamp))
        );
        watch
    };
    for sent_at in [Some(Instant::now()), None] {
        let old = start().stamp;
        let _current = start();
        let mut state = csms.inner.lock();
        state.finish_profile_refusal("CP", old, sent_at);
        assert_eq!(
            state.stations["CP"].migration.as_ref().unwrap().stage,
            Stage::RefusingFirst
        );
    }
    csms.shutdown().await;
}

#[tokio::test]
async fn profile_check_rejects_an_early_attempt_or_an_unrelated_admission() {
    let (csms, session) = listener().await;
    for unrelated in [false, true] {
        let watch = csms
            .watch_profile_switch(&session, ProfileRoute::Migrate)
            .unwrap();
        let seq = csms.frame_cursor();
        {
            let mut state = csms.inner.lock();
            let stamp = state
                .profile_attempt("CP", Some("ocpp2.0.1"), Alternate, Instant::now())
                .unwrap();
            let tracker = state
                .stations
                .get_mut("CP")
                .unwrap()
                .migration
                .take()
                .unwrap();
            tracker.registered(if unrelated { None } else { stamp }, session.generation + 1);
        }
        let failure = watch
            .wait(seq + 1, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(failure.contains(if unrelated {
            "unrelated"
        } else {
            "before it answered"
        }));
    }
    csms.shutdown().await;
}

#[test]
fn cycle_requires_a_full_wait_after_the_second_refusal() {
    let now = Instant::now();
    let mode = ProfileRoute::Cycle {
        minimum: Duration::from_secs(2),
    };
    let mut stage = Stage::default();
    assert_eq!(stage.attempt(mode, Alternate, now), Ok(Refuse));
    assert!(stage.attempt(mode, Primary, now).is_err());
    stage.refusal_sent(now + Duration::from_secs(1));
    // The upgrade reached the callback before the first refusal was sent.
    assert!(stage.attempt(mode, Primary, now).is_err());
    let mut repeated = stage;
    assert!(repeated.attempt(mode, Alternate, now).is_err());
    let last = now + Duration::from_secs(3);
    assert_eq!(stage.attempt(mode, Primary, last), Ok(Refuse));
    assert!(
        stage
            .attempt(mode, Alternate, last + Duration::from_secs(2))
            .is_err()
    );
    stage.refusal_sent(last);
    for (endpoint, delta) in [(Primary, 2000), (Alternate, 1999)] {
        let mut failed = stage;
        assert!(
            failed
                .attempt(mode, endpoint, last + Duration::from_millis(delta))
                .is_err()
        );
    }
    assert_eq!(
        stage.attempt(mode, Alternate, last + Duration::from_secs(2)),
        Ok(Accept)
    );
}
