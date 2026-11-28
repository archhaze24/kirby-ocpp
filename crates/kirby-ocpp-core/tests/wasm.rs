#![cfg(target_arch = "wasm32")]

use std::future::{pending, ready};
use std::rc::Rc;
use std::time::Duration;

use kirby_ocpp_core::platform::{task, time};
use kirby_ocpp_core::timers::TimerWheel;
use tokio::sync::oneshot;
use wasm_bindgen_test::wasm_bindgen_test;

const TEST_LIMIT: Duration = Duration::from_secs(2);

#[wasm_bindgen_test]
async fn sleep_waits_at_least_fifty_milliseconds() {
    let delay = Duration::from_millis(50);
    let start = time::now();
    time::sleep(delay).await;
    assert!(time::now().duration_since(start) >= delay);
}

#[wasm_bindgen_test]
async fn timeout_expires_for_pending_future_and_returns_ready_value() {
    let delay = Duration::from_millis(20);
    let start = time::now();
    let result: Result<(), time::Elapsed> = time::timeout(delay, pending()).await;
    assert!(result.is_err());
    assert!(time::now().duration_since(start) >= delay);
    assert_eq!(time::timeout(delay, ready(42)).await, Ok(42));
}

#[wasm_bindgen_test]
async fn interval_ticks_three_times() {
    let period = Duration::from_millis(10);
    let mut interval = time::interval(period);
    let (first, second, third) = time::timeout(TEST_LIMIT, async {
        (
            interval.tick().await,
            interval.tick().await,
            interval.tick().await,
        )
    })
    .await
    .unwrap();
    assert_eq!(second.duration_since(first), period);
    assert_eq!(third.duration_since(second), period);
}

#[wasm_bindgen_test]
async fn spawn_joins_a_local_task_with_its_value() {
    let value = Rc::new(42);
    let mut handle = task::spawn(async move { value });
    assert!(!handle.is_finished());
    assert_eq!(*(&mut handle).await.unwrap(), 42);
    assert!(handle.is_finished());
}

#[wasm_bindgen_test]
async fn abort_cancels_a_sleeping_task() {
    let (started, running) = oneshot::channel();
    let value = Rc::new(());
    let task_value = Rc::clone(&value);
    let mut handle = task::spawn(async move {
        started.send(()).unwrap();
        time::sleep(TEST_LIMIT).await;
        drop(task_value);
    });
    time::timeout(TEST_LIMIT, running).await.unwrap().unwrap();
    assert!(!handle.is_finished());
    handle.abort();
    assert!(!handle.is_finished());
    assert_eq!(Rc::strong_count(&value), 2);
    let error = time::timeout(TEST_LIMIT, &mut handle)
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.is_cancelled());
    assert!(handle.is_finished());
    assert_eq!(Rc::strong_count(&value), 1);
}

#[wasm_bindgen_test]
async fn dropping_a_join_handle_detaches_the_task() {
    let (sender, receiver) = oneshot::channel();
    drop(task::spawn(async move {
        time::sleep(Duration::from_millis(10)).await;
        sender.send(42).unwrap();
    }));
    assert_eq!(
        time::timeout(TEST_LIMIT, receiver).await.unwrap().unwrap(),
        42
    );
}

#[wasm_bindgen_test]
async fn timer_wheel_delivers_only_the_uncancelled_key() {
    let mut wheel = TimerWheel::new();
    wheel.set("cancelled", Duration::from_millis(10));
    wheel.set("armed", Duration::from_millis(25));
    assert!(wheel.cancel(&"cancelled"));

    assert_eq!(time::timeout(TEST_LIMIT, wheel.next()).await, Ok("armed"));
    assert!(
        time::timeout(Duration::from_millis(30), wheel.next())
            .await
            .is_err()
    );
}

#[wasm_bindgen_test]
async fn timer_wheel_rearming_replaces_the_deadline() {
    let mut wheel = TimerWheel::new();
    let delay = Duration::from_millis(50);
    wheel.set("rearmed", Duration::from_millis(10));
    let start = time::now();
    wheel.set("rearmed", delay);

    assert_eq!(time::timeout(TEST_LIMIT, wheel.next()).await, Ok("rearmed"));
    assert!(time::now().duration_since(start) >= delay);
    assert!(
        time::timeout(Duration::from_millis(30), wheel.next())
            .await
            .is_err()
    );
}
