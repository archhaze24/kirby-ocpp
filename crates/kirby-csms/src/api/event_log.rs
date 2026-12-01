//! Publishes rendered CSMS events to the HTTP event log.

use std::sync::Arc;

use kirby_csms_core::{CsmsEvent, CsmsHandle};
use kirby_ocpp_http::event_log::EventLog;
use kirby_ocpp_http::server::wait_stopped;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use super::json::stringify_transaction_ids;
use super::metrics::Metrics;
use crate::headless::Renderer;

/// The station id of an event, if it names one.
pub(super) fn event_station(event: &CsmsEvent) -> Option<&str> {
    match event {
        CsmsEvent::Connected { station, .. }
        | CsmsEvent::Disconnected { station, .. }
        | CsmsEvent::Frame { station, .. }
        | CsmsEvent::Malformed { station, .. }
        | CsmsEvent::UpstreamFailed { station, .. }
        | CsmsEvent::Forgotten { station }
        | CsmsEvent::StateChanged { station }
        | CsmsEvent::SigningRefused { station, .. } => Some(station),
        CsmsEvent::AuthFailed { station, .. } => station.as_deref(),
        _ => None,
    }
}

/// Starts the task that feeds `log` from the engine events until `stopped` is set (after
/// the events that are queued) or the engine is gone.
pub(super) fn spawn_pump(
    handle: &CsmsHandle,
    mut rx: broadcast::Receiver<CsmsEvent>,
    log: Arc<EventLog>,
    metrics: Arc<Metrics>,
    mut stopped: watch::Receiver<bool>,
) {
    let mut renderer = Renderer::new(handle);
    tokio::spawn(async move {
        let publish = |renderer: &mut Renderer, event: &CsmsEvent| {
            metrics.count_event(event);
            let station = event_station(event).map(str::to_owned);
            for (mut value, _) in renderer.render(event) {
                if value["type"] == "state" {
                    stringify_transaction_ids(&mut value);
                }
                let kind = value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("message");
                log.push(station.clone(), kind, &value.to_string());
            }
        };
        let lost = |renderer: &mut Renderer, missed: u64| {
            renderer.reset();
            metrics.add_events_dropped(missed);
            log.push_global(
                "note",
                &json!({"type": "note", "text": format!("{missed} events were dropped")})
                    .to_string(),
            );
        };
        loop {
            tokio::select! {
                received = rx.recv() => match received {
                    Ok(event) => publish(&mut renderer, &event),
                    Err(broadcast::error::RecvError::Lagged(missed)) => lost(&mut renderer, missed),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                () = wait_stopped(&mut stopped) => {
                    loop {
                        match rx.try_recv() {
                            Ok(event) => publish(&mut renderer, &event),
                            Err(broadcast::error::TryRecvError::Lagged(missed)) => {
                                lost(&mut renderer, missed);
                            }
                            Err(_) => break,
                        }
                    }
                    break;
                }
            }
        }
        log.close();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pump_preserves_events_queued_before_it_starts() {
        use kirby_csms_core::{CsmsConfig, CsmsServer};
        use kirby_ocpp_core::ws::{ConnectOptions, Connection};

        let deadline = std::time::Duration::from_secs(5);
        let handle = CsmsServer::start(CsmsConfig::new("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        let events = handle.subscribe();
        let mut observed = handle.subscribe();
        let (_connection, _connection_events) = tokio::time::timeout(
            deadline,
            Connection::connect(
                &handle.url(),
                "CP-EARLY",
                &kirby_ocpp_core::config::TlsConfig::default(),
                "ocpp1.6",
                ConnectOptions::default(),
            ),
        )
        .await
        .expect("handshake completed")
        .unwrap();
        tokio::time::timeout(deadline, async {
            loop {
                if matches!(observed.recv().await.unwrap(), CsmsEvent::Connected { .. }) {
                    break;
                }
            }
        })
        .await
        .expect("station connected before pump startup");

        let log = EventLog::new(0);
        let mut changes = log.subscribe();
        let (stop, stopped) = watch::channel(false);
        spawn_pump(&handle, events, Arc::clone(&log), Metrics::new(), stopped);
        let published = tokio::time::timeout(deadline, async {
            loop {
                if log
                    .read(1, None, 10)
                    .entries
                    .iter()
                    .any(|entry| entry.event == "connected")
                {
                    break;
                }
                changes.changed().await.unwrap();
            }
        })
        .await;
        stop.send(true).unwrap();
        handle.shutdown().await;
        assert!(published.is_ok(), "the pump lost the early connected event");
    }
}
