//! Each security check starts with a fresh listener and an idle station.

use std::ffi::OsString;
use std::sync::Arc;

use kirby_ocpp_core::{Command2, Station2, SystemClock, ocpp::Protocol};
use serde_json::json;

use super::{
    CHECK_WAIT, Csms, Run, Setup, auth_fixture::test_password, checks_dir, config, run_on,
};

async fn check(set: &str, protocol: Protocol, case: &str, password: Option<&str>) -> Run {
    check_with_keys(set, protocol, case, password, None).await
}

async fn check_with_keys(
    set: &str,
    protocol: Protocol,
    case: &str,
    password: Option<&str>,
    next: Option<&str>,
) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("report.json");
    let script = checks_dir(set).join("security").join(case);
    let args: Vec<OsString> = vec![
        "--report".into(),
        report.clone().into_os_string(),
        "--script".into(),
        script.into_os_string(),
    ];
    let (csms, addr) = Csms::start_with_keys(&args, password, next).await;
    let id = "CP-1";
    let mut station = config(&addr, protocol, id);
    station.bootstrap_basic_auth = case == "TC_A_09_CS.toml";
    let device_model = case == "TC_A_10_CS.toml";
    if let Some(key) = password
        && !device_model
    {
        let mut url = url::Url::parse(&station.url).unwrap();
        url.set_username(id).unwrap();
        url.set_password(Some(key)).unwrap();
        station.url = url.into();
    }
    let (handle, task) = Station2::spawn(station, Arc::new(SystemClock));
    if let Some(key) = password
        && device_model
    {
        handle
            .send(Command2::SetVariable {
                component: serde_json::from_value(json!({"name":"SecurityCtrlr"})).unwrap(),
                variable: serde_json::from_value(json!({"name":"BasicAuthPassword"})).unwrap(),
                value: key.to_owned(),
            })
            .await
            .unwrap();
    }
    let run = run_on(
        csms,
        handle,
        task,
        &report,
        &[],
        CHECK_WAIT,
        Setup::Standard,
    )
    .await;
    for key in [password, next].into_iter().flatten() {
        assert!(!run.describe().contains(key));
        assert!(!run.report.to_string().contains(key));
    }
    run
}

#[tokio::test]
async fn basic_auth_station_requires_the_explicit_new_key_and_fresh_connection() {
    for (set, protocol) in [("v201", Protocol::V201), ("v21", Protocol::V21)] {
        let password = test_password();
        let replacement = test_password();
        let case = "TC_A_09_CS.toml";
        for next in [None, Some(password.as_str()), Some(replacement.as_str())] {
            let run = check_with_keys(set, protocol, case, Some(&password), next).await;
            assert_eq!(run.status.success(), next == Some(replacement.as_str()));
            assert_eq!(run.report["test_case"]["id"], "TC_A_09_CS");
            let last = run.report["steps"].as_array().unwrap().last().unwrap();
            assert_eq!(last["action"], "rotate_basic_password");
            if next.is_none() {
                assert!(
                    last["reason"]
                        .as_str()
                        .unwrap()
                        .contains("KIRBY_CSMS_NEXT_AUTH_KEY")
                );
            } else if next == Some(password.as_str()) {
                assert!(last["reason"].as_str().unwrap().contains("different"));
            }
        }
    }
}

#[tokio::test]
async fn basic_auth_station_reconnects_with_the_original_password_after_rejection() {
    for (set, protocol) in [("v201", Protocol::V201), ("v21", Protocol::V21)] {
        let password = test_password();
        let run = check(set, protocol, "TC_A_10_CS.toml", Some(&password)).await;
        assert!(run.status.success(), "{}", run.describe());
        assert_eq!(run.report["test_case"]["id"], "TC_A_10_CS");
    }
}

#[tokio::test]
async fn basic_auth_station_needs_a_matching_listener_and_password_policy() {
    for (set, protocol) in [("v201", Protocol::V201), ("v21", Protocol::V21)] {
        let case = "TC_A_01_CS.toml";
        let password = test_password();
        let run = check(set, protocol, case, Some(&password)).await;
        assert!(run.status.success(), "{}", run.describe());
        assert_eq!(run.report["test_case"]["id"], "TC_A_01_CS");
        // Both negative controls can open a socket. Neither qualifies for A_01.
        let longer = password.repeat(2);
        for (key, reason) in [
            (None, "profile 1 or 2"),
            (Some(longer.as_str()), "16 to 40"),
        ] {
            let run = check(set, protocol, case, key).await;
            assert!(!run.status.success());
            assert!(
                run.report["steps"][0]["reason"]
                    .as_str()
                    .is_some_and(|s| s.contains(reason)),
                "{}",
                run.describe()
            );
        }
    }
}
