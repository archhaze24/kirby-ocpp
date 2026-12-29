# Testing

How tests are laid out, how to run them and which rules keep them reliable.

Contents: [Quick commands](#quick-commands) · [Layout](#layout) · [Mock CSMS](#mock-csms-kirby-ocpp-testkit) · [Rules](#rules-for-async-and-socket-tests) · [CLI tests](#cli-tests) · [TUI tests](#tui-tests) · [Nextest vs cargo test](#nextest-vs-cargo-test) · [Windows trap](#windows-trap-and-emulation) · [CI](#ci) · [Related pages](#related-pages)

## Quick commands

| Goal | Command |
| --- | --- |
| Full gate (what CI runs) | `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` |
| Fast loop | `cargo nextest run --workspace && cargo test --workspace --doc` |
| One crate | `cargo test -p kirby-ocpp-core` |
| One test binary file | `cargo test -p kirby-ocpp-core --test it station_transactions` |
| Loop a new async test | repeat the run 10 times, for example `for i in $(seq 10); do cargo test -p kirby-ocpp-core --test it <name> || break; done` |
| Regenerate `docs/csms-coverage.md` after adding a CSMS check or editing `conformance/csms/coverage.toml` | `CSMS_COVERAGE_UPDATE=1 cargo test -p kirby-csms --test csms_checks coverage` |
| Regenerate `docs/station-coverage.md` after adding a station check or editing `conformance/station/coverage.toml` | `STATION_COVERAGE_UPDATE=1 cargo test -p kirby-csms --test station_checks coverage` |
| Run the station checks of one Part 6 block against the emulator | `cargo nextest run -p kirby-csms --test station_checks -E 'test(/_b_(operator_)?checks/)'` |

## Layout

* Unit tests sit next to the code in `#[cfg(test)]` modules. Time goes through `Clock` (`ManualClock` in tests); timers use `tokio::time`.
* Integration tests: one binary per crate. `crates/<crate>/tests/it/main.rs` (target `it`) holds one `mod <name>;` per file `tests/it/<name>.rs`, plus shared helper modules declared once there and used as `crate::station_support::...`. One binary instead of one per file keeps link time down (a test binary per file made builds dominated by linking).
* To add a test file: create `tests/it/<name>.rs` and add `mod <name>;` to `tests/it/main.rs`.
* `kirby-csms` is the exception: one test binary per file in `crates/kirby-csms/tests/`.
* Tests of one crate share one process under `cargo test`: no globals, no cwd changes, no environment changes.

| Crate | Integration tests | Helpers |
| --- | --- | --- |
| `kirby-ocpp-core` | `tests/it/`: `station_*.rs` (lifecycle, transactions, power, sampling, security, TLS, persistence, response rules, ...), `station2_*.rs` (the OCPP 2.0.1 station: lifecycle, device model, status, transactions, transaction queue, authorization, remote control, reservations, smart charging, persistence), `ws_*.rs` (connection, calls, TLS), `scenario_runner.rs`, `scenario_reply.rs`, `scenario2_runner.rs` (the scenario runner on a 2.0.1 station: step kinds, `wait_for` conditions, evidence redaction, report and JUnit shapes), `fleet.rs` | `station_support/`, `station2_support/`, `ws_support/` |
| `kirby-csms-core` | `tests/it/`: `engine.rs`, `security.rs`, `state.rs`, `redaction.rs`, `observe.rs`, `protocols.rs`, `probe_close.rs`, `automation_sessions.rs`, `v201_engine.rs` (2.0.1 sessions) | `v201_support.rs` |
| `kirby-ocpp-tui` | `tests/it/`: `model_flow.rs`, `fleet_flow.rs`, `model_flow2.rs` (2.0.1 station) | |
| `kirby-ocpp` | `tests/it/`: `cli.rs`, `config_file.rs`, `fleet.rs`, `headless.rs`, `hardening.rs`, `api.rs` (the HTTP API: shapes, steps, the step catalog, auth, TLS, SSE resume, fleet), `ctl.rs` (`kirby-ocpp ctl` against the real API: exit codes, step input, event resume, TLS), `mcp.rs` (`kirby-ocpp ctl mcp`: schemas, live steps, API errors, `wait_for_event` with `since`, reads beside a long step; a fake API for the step queue) | `support.rs` |
| `kirby-csms` | `tests/`: `cli.rs`, `api.rs`, `api_tls.rs`, `config_file.rs`, `conformance.rs`, `conformance_v201.rs`, `csms_checks.rs`, `station_checks.rs`, `ctl.rs`, `v201.rs`, `v21.rs` (one binary each) | `common/coverage.rs` (the Part 6 coverage pages, included by `csms_checks.rs` and `station_checks.rs`) |
| `kirby-ocpp-testkit` | `tests/it/` (tests of the mock itself) | |

## Mock CSMS (`kirby-ocpp-testkit`)

Dev-only crate (`publish = false`). `MockCsms::start(CsmsOptions)` runs a WebSocket server on `127.0.0.1` with an ephemeral port, `ws://` or `wss://` (including mTLS and subprotocol negotiation). It reuses canned replies and faults from `kirby-csms-core`.

* `respond(action, closure)` overrides the answer of one action.
* `inject(Fault::...)` scripts failures for the next N occurrences: CALLERROR, silence, socket close, invalid payload.
* `send_call(action, payload)` sends a CSMS-originated CALL to the station.
* `wait_for_call`, `wait_for_call_after(mark, action, predicate, timeout)` and `mark()` wait on recorded CALLs; `url()` is what the station connects to.
* All waits are event driven and take a timeout.

## Rules for async and socket tests

* Each test owns its station, its mock CSMS and its `tempfile` directory. Nothing is shared between tests.
* No fixed sleeps. Wait on a snapshot (`watch_snapshot`), on events (`subscribe`) or on `wait_for_call`.
* Never `tokio::time::pause` together with real sockets; socket tests use short real timeouts.
* A responder closure that blocks a runtime worker hangs the whole runtime; wrap a blocking wait in `tokio::task::block_in_place`.
* Loop every new or changed async test about 10 times before trusting it.
* Do not rely on `unwrap` on external data in production code; tests may `unwrap`/`expect`.

## Station check self-test

`crates/kirby-csms/tests/station_checks.rs` runs the station checks of `conformance/station/` with the real `kirby-csms` binary against an in-process station for OCPP 1.6J (`v16/`), 2.0.1 (`v201/`) or 2.1 (`v21/`).

* Each group runs its checks in file order and in reverse order against one station in one `kirby-csms` process. Every check must pass both times. This catches dependencies on earlier checks and changes left behind on the station. A new server would miss the original BootNotification when a station reconnects.
* A `manual_action` prompt (the JSON line of `--json`) is acted on by running its `example` on the station, so the checks in `manual/` run unattended too. Blocks C and E run their checks without an operator in one test and their `manual/` checks in a few more tests at the same time, every second or third file each, so that no test comes close to the time limit (see The `ci` nextest profile).
* The groups follow Part 6 blocks or [station prerequisites](scenarios.md#check-prerequisites). Each variant gets its own station. Offline checks use a 200 ms reconnect delay. The tests shorten the waits for expiry, power loss, time limits and EMS updates. They raise the test tariff for cost limits. The distributed checks keep their full intervals and prices.
* The station has a MessageTimeout of 5 s and the run sets `retry_window_ms` to 8000, so `TC_E_41_CS` and `TC_E_42_CS` wait seconds for the retries instead of a minute.
* Negative runs show that a check can fail: an attached cable fails `TC_E_24_CS`, a working lock fails `TC_G_20_CS`, a station that reports another value fails `TC_B_06_CS`, an answer or a CALL that breaks the schema fails under `check_schemas`, and a CALL that an `expect_no_call` forbids fails it.
* The lint checks names, tags and step structure without a network. The 1.6J checks use `station-<topic>` names. For OCPP 2.x, `name` and file name are a Part 6 id of `conformance/station/test-cases.toml` for that edition, `description` is its title, the tags hold `station-check` and `ocpp<version>` (and `manual` in `manual/`), `check_schemas = true`, the first step is `wait_station` with `booted = true`, a main step checks the station, every station-wide `Reset` the station is expected to accept is followed by a `wait_call` BootNotification with `after` naming it, and a 2.1 file is its 2.0.1 twin with the version swapped. A check of a block without a test fails the lint until the block gets one.
* The coverage page test regenerates `docs/station-coverage.md` from the test cases, `conformance/station/coverage.toml` and the checks, and fails when the page is out of date (see Quick commands).

## CLI tests

Environment variables cannot be set inside a test (edition 2024 makes `std::env::set_var` unsafe, and `unsafe` is forbidden). CLI tests therefore spawn the real binary via `env!("CARGO_BIN_EXE_kirby-ocpp")` or `env!("CARGO_BIN_EXE_kirby-csms")` and set the environment on the child `Command`. They check exit codes (0, 1, 2), stdout and report files, and use temp directories for `--state-dir` and `--log-file`.

## TUI tests

* The UI is `update(&mut App, Msg) -> Vec<Effect>`: test it as a pure function, no terminal needed.
* Rendering uses `ratatui::backend::TestBackend`: draw a frame and assert on the buffer text.
* Key handling (`keys.rs`) is tested by feeding key events to `update`.
* Terminal-guard, clipboard and pty behavior is only partly covered; manual checks on real terminals remain part of a release.

## Nextest vs cargo test

* `cargo nextest run` runs every test of every binary in parallel across processes: about 15 s against about 60 s for `cargo test` on a warm target directory. It does not run doctests, so add `cargo test --workspace --doc`.
* CI runs nextest everywhere and plain `cargo test --workspace --tests` once on Linux; the final gate before a push uses plain `cargo test --workspace`. A test that only passes under nextest (process per test) but fails under `cargo test` (shared process) breaks the "no globals" rule; fix the test.
* Use a separate `CARGO_TARGET_DIR` per parallel checkout and set `CARGO_INCREMENTAL=0` to keep build directories small.
* macOS limits a shell to 256 open files by default. The `kirby-csms` API tests (`too_many_commands_in_flight_get_429`, `rules_round_trip`, `station_calls_history_and_forget`) open more connections than that, and plain `cargo test` shares one process per test binary, so run `ulimit -n 4096` first. CI runners have higher limits.

## Windows trap and emulation

CI builds with `RUSTFLAGS=-D warnings` on Windows. Code behind `#[cfg(unix)]` leaves helpers, imports or constants unused there, and the warning becomes an error. Emulate it on Linux or macOS before pushing anything that touches `cfg(unix)`:

```bash
rsync -a --exclude .git --exclude target ./ /path/to/win-copy/
cd /path/to/win-copy
grep -rl 'cfg' crates --include='*.rs' | xargs sed -i \
  -e 's/#\[cfg(unix)\]/#[cfg(any())]/g' \
  -e 's/#\[cfg(not(unix))\]/#[cfg(not(any()))]/g' \
  -e 's/cfg!(unix)/cfg!(any())/g'
RUSTFLAGS='-D warnings' cargo clippy --workspace --all-targets -- -D warnings
```

`cfg(any())` is always false, so the Unix branch disappears exactly as on Windows. Use a separate `CARGO_TARGET_DIR` for the copy. Also remember that paths, line endings and file permissions differ on Windows.

## CI

`.github/workflows/rust.yml` runs on pushes to `main`, `ci-check/**` and `dev-*`, on pull requests and manually. A matrix job named by OS (`ubuntu-latest`, `macos-latest`, `windows-latest`, `fail-fast: false`, 40 min timeout), with `RUSTFLAGS=-D warnings`:

1. `git config --global core.autocrlf false` (keep line endings as committed).
2. Checkout, stable Rust with `clippy` and `rustfmt`, `Swatinem/rust-cache`.
3. `cargo fmt --all --check`
4. `cargo clippy --workspace --all-targets -- -D warnings`
5. Install nextest (`taiki-e/install-action`).
6. `cargo nextest run --workspace --profile ci`
7. `cargo test --workspace --doc`
8. On Linux only: `cargo test --workspace --tests`, one run in the shared-process mode of `cargo test` (see [Nextest vs cargo test](#nextest-vs-cargo-test)).
9. On Linux, run [four checks on loopback](ci.md#four-checks-on-loopback) with the built binaries.

A second job, `rust-version 1.88`, runs `cargo +1.88 check --workspace --locked` so the declared `rust-version` keeps building.

A third job, `wasm32 core check`, runs `cargo clippy -p kirby-ocpp-core --target wasm32-unknown-unknown -- -D warnings` so the core keeps compiling for the browser target. Networking, TLS, certificates and file storage are native-only there and return `not supported in the browser build`. The same job runs `crates/kirby-ocpp-core/tests/wasm.rs` (timers, task spawn and abort, `TimerWheel` on the wasm32 `platform` backend) in Node with `wasm-bindgen-test-runner`. Locally: `cargo install wasm-bindgen-cli --version <the locked wasm-bindgen version> --locked`, then `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner cargo test -p kirby-ocpp-core --target wasm32-unknown-unknown --test wasm`. The file is empty on native targets, and the core's other dev-dependencies are native-only.

`.github/workflows/audit.yml` runs `cargo deny check advisories` (configuration in `deny.toml`) on pushes to `main`, `ci-check/**` and `dev-*`, weekly and manually.

### The `ci` nextest profile

Defined in `.config/nextest.toml`:

* `fail-fast = false`: every failing test is reported, not only the first.
* `retries = 0`: a flaky test fails the build instead of passing on a retry.
* `slow-timeout = { period = "20s", terminate-after = 3 }`: a test that runs for 60 s is treated as hung and terminated, so a hang fails the job in a minute instead of at the job timeout.
* Two tests of `kirby-csms::api` wait for the 10 s HTTP head timeout on purpose (`slow_clients_and_connection_flood_are_cut`, `head_timer_only_stops_for_a_real_request`); they get `period = "45s", terminate-after = 2`.
* The station check block runs of `kirby-csms::station_checks` (`the_b_checks_pass_in_both_orders`, ...) run a group of checks twice on one station. They get `period = "60s", terminate-after = 3` and start first. A block that would come close to that limit runs its `manual/` checks in parts (`the_first_c_operator_checks_pass_in_both_orders`, ...).

Run it locally the way CI does:

```bash
cargo nextest run --workspace --profile ci && cargo test --workspace --doc
```

Tests that spawn a binary must not wait without a deadline. In `kirby-ocpp` use `tests/it/support.rs` (`ChildGuard` kills the child on drop, `finish` and `output` kill it after 60 s); in `kirby-csms` read child output on a thread with `recv_timeout`. Wait for an event that proves a step started (a counted CALL, a `listening` line), not for a fixed sleep, before sending a signal.

`.github/workflows/release.yml` builds and publishes release artifacts; see [RELEASING.md](../RELEASING.md).

## Related pages

[Development](development.md) · [Architecture](architecture.md#tests) · [Docs index](README.md)
