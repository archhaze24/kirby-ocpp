//! Negative tests for the OCPP 1.6 Security Whitepaper checks.

use std::sync::Arc;

use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::station::scripted_reply::{ScriptedAnswer, ScriptedReply};
use kirby_ocpp_core::station::{Direction, Event};
use kirby_ocpp_core::{Station, SystemClock};
use serde_json::json;
use tokio::time::timeout;

use super::{
    CHECK_WAIT, CheckStation, Csms, Prep, STEP_WAIT, Setup, checks_dir, config, first_failure,
    run_checks, run_on,
};

#[tokio::test]
async fn not_found_cannot_include_manufacturer_roots() {
    let script = checks_dir("v16").join("station-security-certificate-rejection.toml");
    let call = "GetInstalledCertificateIds";
    for (after_install, step) in [
        (false, "no manufacturer roots installed"),
        (true, "manufacturer root store still empty"),
    ] {
        let mut before = Vec::new();
        if after_install {
            before.push(Prep::Answer {
                call,
                payload: json!({"status":"NotFound"}),
            });
        }
        before.push(Prep::Answer {
            call,
            payload: json!({"status":"NotFound", "certificateHashData":[{
                "hashAlgorithm":"SHA256", "serialNumber":"01",
                "issuerNameHash":"ab".repeat(32), "issuerKeyHash":"cd".repeat(32)
            }]}),
        });
        let dir = tempfile::tempdir().unwrap();
        let run = run_checks(
            Protocol::V16,
            "CP-1",
            &dir.path().join("report.json"),
            &["--script".into(), script.as_os_str().to_owned()],
            &before,
            CHECK_WAIT,
            Setup::Standard,
        )
        .await;
        assert_eq!(run.status.code(), Some(1), "{}", run.describe());
        let (failed, reason) = first_failure(&run.report);
        assert_eq!(failed, step, "{}", run.describe());
        assert!(reason.contains("certificateHashData"), "{}", run.describe());
    }
}

#[tokio::test]
async fn invalid_firmware_rejects_update_activity_even_after_a_slow_reply() {
    let script = checks_dir("v16/simulator").join("station-security-invalid-firmware.toml");
    for (delay_ms, status) in [
        (0, json!({"status":"Downloading"})),
        (0, json!({"status":"Downloading", "requestId":7})),
        (0, json!({"status":"Downloaded", "requestId":160_124})),
        (1_200, json!({"status":"Downloading", "requestId":160_124})),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.json");
        let (csms, addr) = Csms::start(&[
            "--script".into(),
            script.as_os_str().to_owned(),
            "--report".into(),
            report.as_os_str().to_owned(),
        ])
        .await;
        let station = config(&addr, Protocol::V16, "CP-1");
        let (handle, task) = Station::spawn(station, Arc::new(SystemClock));
        handle
            .arm_reply(ScriptedReply {
                action: "SignedUpdateFirmware".to_owned(),
                tag: 0,
                remaining: 1,
                delay_ms,
                answer: ScriptedAnswer::Result {
                    payload: json!({"status":"InvalidCertificate"}),
                },
            })
            .await
            .unwrap();
        let mut events = handle.subscribe();
        let inject = async {
            loop {
                if let Event::Frame(record) = events.recv().await.unwrap()
                    && record.direction == Direction::Out
                    && record.action.as_deref() == Some("SignedUpdateFirmware")
                {
                    break;
                }
            }
            handle
                .send_raw("SignedFirmwareStatusNotification", status)
                .await
                .unwrap();
            // The script can finish and close the socket as soon as it sees this event.
            let _ = handle
                .send_raw(
                    "SecurityEventNotification",
                    json!({"type":"InvalidFirmwareSigningCertificate","timestamp":"2026-01-01T00:00:00Z"}),
                )
                .await;
        };
        let check = run_on(
            csms,
            handle.clone(),
            task,
            &report,
            &[],
            CHECK_WAIT,
            Setup::Standard,
        );
        let (run, sent) = tokio::join!(check, timeout(STEP_WAIT, inject));
        sent.unwrap();
        assert_eq!(run.status.code(), Some(1), "{}", run.describe());
        let (failed, reason) = first_failure(&run.report);
        assert_eq!(failed, "no download started", "{}", run.describe());
        assert!(
            reason.contains("SignedFirmwareStatusNotification"),
            "{}",
            run.describe()
        );
    }
}
