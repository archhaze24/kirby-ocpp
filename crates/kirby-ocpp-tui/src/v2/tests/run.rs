//! Tests of the loop's intake: what a single station's UI receives from the station.

use std::sync::Arc;
use std::time::Duration;

use kirby_ocpp_core::config::ReconnectConfig;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::v2::messages::RegistrationStatus;
use kirby_ocpp_core::{Station2, StationConfig, SystemClock};
use kirby_ocpp_testkit::{CsmsOptions, MockCsms, SubprotocolPolicy};
use tokio::time::timeout;

use crate::Inbound;
use crate::logview::FrameKind;
use crate::v2::{App2, update2};

const STEP: Duration = Duration::from_secs(10);

#[tokio::test]
async fn the_forwarder_ends_once_the_ui_is_gone() {
    // `run2` subscribes before the terminal is set up; when that fails, the run goes on
    // headless and the forwarder must not outlive the dropped receiver.
    let mut config = StationConfig::new("ws://127.0.0.1:9/ocpp").without_persistence();
    config.protocol = Protocol::V201;
    let (handle, join) = Station2::spawn(config, Arc::new(SystemClock));
    let (tx, rx) = tokio::sync::mpsc::channel(crate::EVENT_QUEUE);
    let forwarder = crate::v2::run::forward_station(&handle, 0, &tx);
    drop((tx, rx));
    timeout(STEP, forwarder)
        .await
        .expect("the forwarder ends while the station runs on")
        .expect("the forwarder does not panic");
    handle.shutdown().await.expect("shutdown");
    let _ = join.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_single_station_ui_sees_the_boot_of_a_connection_started_after_it() {
    let csms = MockCsms::start(CsmsOptions {
        subprotocol: SubprotocolPolicy::Require("ocpp2.0.1".to_owned()),
        ..CsmsOptions::default()
    })
    .await
    .expect("mock CSMS starts");
    let mut config = StationConfig::new(csms.url())
        .with_call_timeout_ms(2_000)
        .with_reconnect(ReconnectConfig {
            enabled: false,
            initial_delay_ms: 30,
            max_delay_ms: 100,
            max_attempts: 0,
        })
        .without_persistence();
    config.ws_ping_interval_secs = 0;
    Protocol::V201
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V201;
    let (handle, join) = Station2::spawn(config, Arc::new(SystemClock));
    // What `run2` does when it is called, before its future is polled.
    let mut feed = crate::v2::run::subscribe(&handle);
    let mut app = App2::new(handle.snapshot(), "ws://mock", "Acme");
    handle.connect().await.expect("connect");
    timeout(STEP, async {
        while app.security_events_sent == 0
            || app.snapshot.registration != Some(RegistrationStatus::Accepted)
        {
            match feed.recv().await {
                Some(Inbound::Msg(_, msg)) => {
                    update2(&mut app, msg);
                }
                Some(Inbound::Gone) | None => panic!("the station ended"),
            }
        }
    })
    .await
    .expect("the boot and the startup security event reach the UI");
    let first_call = app
        .log
        .all()
        .filter(|e| e.kind == Some(FrameKind::Call))
        .find_map(|e| e.frame())
        .and_then(|f| f.action.clone());
    assert_eq!(first_call.as_deref(), Some("BootNotification"));
    assert_eq!(app.security_events_sent, 1);
    handle.shutdown().await.expect("shutdown");
    let _ = join.await;
    csms.shutdown().await;
}
