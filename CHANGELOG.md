# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/). The release workflow publishes the section of the
tag as the GitHub release notes.

## [Unreleased]

### Added

- `run` and `suite` take `--on-manual-action COMMAND`: the command runs for every `manual_action` step instead of waiting for an operator, gets the step's JSON line on stdin and `KIRBY_OCPP_ACTION_*` variables, and makes the central system send the call. A command that fails fails its step at once. The `manual/` CSMS checks now run unattended in CI; against `kirby-csms`, `ctl call` drives all three sets.
- [CSMS check coverage](docs/csms-coverage.md): every CSMS test case of OCPP Part 6 (251 for 2.0.1, 329 for 2.1) with its requirement ids and the CSMS check that follows it, or why there is none.
- CSMS checks for the transaction start and stop options in the 2.0.1 and 2.1 sets: `TC_E_01_CSMS`, `TC_E_02_CSMS`, `TC_E_09_CSMS` and `TC_E_10_CSMS` (`TxStartPoint` `PowerPathClosed`, `EnergyTransfer`, `EVConnected`, `Authorized`), `TC_E_08_CSMS`, `TC_E_14_CSMS`, `TC_E_17_CSMS`, `TC_E_20_CSMS` and `TC_E_22_CSMS` (stops on the end of the energy transfer, on unplugging, and while charging is suspended), `TC_C_08_CSMS` (a token authorized from the authorization cache), `TC_E_53_CSMS` (`seqNo` starts at 0 for every transaction) and `TC_G_20_CSMS` (cable lock failure); operator checks `TC_K_30_CSMS` to `TC_K_36_CSMS` for the GetChargingProfiles criteria (EVSE, profile id, stack level, limit source, purpose), and `TC_K_04_CSMS`, `TC_K_06_CSMS`, `TC_K_15_CSMS`, `TC_K_19_CSMS` and `TC_K_44_CSMS` (replace a profile by id, clear by stack level and purpose, a refused profile, a recurring profile, the composite schedule of the station); operator checks `TC_H_14_CSMS`, `TC_H_15_CSMS` and `TC_H_19_CSMS` for reservations of any EVSE, of a connector type (new variable `connector_type`) and with a group id.
- Operator CSMS checks for certificate management in the 2.0.1 and 2.1 sets: `TC_M_01_CSMS` to `TC_M_05_CSMS` (InstallCertificate of each root certificate type, and a failed install), `TC_M_12_CSMS` to `TC_M_19_CSMS` (GetInstalledCertificateIds by type, for several types and for every type, with SHA256, SHA384 and SHA512 hash data and a certificate chain, and no matching certificate), `TC_M_20_CSMS` and `TC_M_21_CSMS` (DeleteCertificate with the hash data the station reported, accepted and failed). New variables `csms_root_certificate`, `manufacturer_root_certificate`, `v2g_root_certificate` and `mo_root_certificate` set the certificates of the examples.
- CSMS checks `TC_P_03_CSMS` (messages with `customData`), and operator checks `TC_B_18_CSMS` (GetReport with component criteria and a component variable, an empty result first), `TC_K_70_CSMS` (a TxDefaultProfile and a ChargingStationMaxProfile with different ids), `TC_B_42_CSMS` and `TC_B_44_CSMS` (SetNetworkProfile, accepted and failed) in the 2.0.1 and 2.1 sets.
- CSMS check `TC_C_49_CSMS` (a master pass ends the running transaction; the CSMS names the master pass group) in the 2.0.1 and 2.1 sets, with the variables `master_pass_token` and `master_pass_group_id`.
- CSMS check `TC_C_20_CSMS` (a token from the authorization cache that the CSMS holds as invalid, sent raw) in the 2.0.1 and 2.1 sets.
- CSMS checks `TC_E_16_CSMS` (a token that is invalid in the `Started` event, sent raw), `TC_E_26_CSMS` (EV-side disconnect and reconnect of a suspended transaction), `TC_E_38_CSMS` (EV not ready) and `TC_E_39_CSMS` (EV connection timeout) in the 2.0.1 and 2.1 sets.
- CSMS check `TC_J_08_CSMS` (the `Transaction.Begin` sample of a transaction started before the EVSE is known) in the 2.0.1 and 2.1 sets.
- CSMS checks for external charging limits in the 2.0.1 and 2.1 sets: `TC_K_48_CSMS` (a limit set without a transaction), `TC_K_50_CSMS` and `TC_K_51_CSMS` (a limit released without and with a transaction), and the operator check `TC_K_52_CSMS` (the external limit in the reported charging profiles).
- CSMS checks `TC_E_12_CSMS` and `TC_E_19_CSMS` (a transaction started and ended by the parking bay sensor) in the 2.0.1 and 2.1 sets.
- `kirby-csms`: the idTag and token `PARENTAUTH2` is answered like `PARENTAUTH` (`Accepted` with the parent idTag or group `PARENTTAG`), so two tokens share a group.
- CSMS checks for authorization by group in the 2.0.1 and 2.1 sets: `TC_C_39_CSMS` (a second token of the same group stops the transaction), `TC_C_40_CSMS` and `TC_C_43_CSMS` (tokens from the local authorization list, sent raw), with the variables `group_token`, `group_token2` and `group_id`.
- CSMS scripts (`kirby-csms --script`): `payload_contains` and `expect_payload` take the match operators of emulator scenarios (`$in`, `$or`, `$contains`, ...); `call` of `wait_call` accepts several action names; `after = "<step name>"` counts only CALLs that arrived after that step started; the new step `expect_no_call` passes when no matching CALL arrives within `within_ms` (milliseconds, or one variable such as `"${retry_window_ms}"` read when the step runs); `[[cleanup]]` steps run after the main steps whether they passed or failed, at least 10 s even after `--timeout`.
- CSMS scripts: `check_schemas = true` validates the station's answers and every CALL it sends against the OCPP schemas of the script's version, and a violation fails the running step; the new step `manual_action` asks a person to do something at the station (plug in, present a card) and waits for the CALL that follows, without using up `--timeout` while it waits; a timed-out `wait_call` names the newest CALL of that action that did not match; the report carries the `station` when every station step used the same one.
- `kirby-csms --script` takes a directory and repeats: a suite runs the scripts one after another in one process against the connected stations, each with its own view of the CALLs and its own `--timeout`, and removes the rules and faults a script set when it ends. New flags with the names and meaning of `kirby-ocpp suite`: `--filter`, `--skip`, `--tag`, `--skip-tag`, `--fail-fast`, `--github-annotations`, `--summary-md`; `--report` writes the `kirby-ocpp suite` summary shape and `--junit` one test suite per script.
- CSMS scripts: `after` naming a `wait_call` or `manual_action` step counts from when the CALL it took arrived, not from when that step started, so a check of what follows a BootNotification works even when the station reboots in a few milliseconds.
- CSMS scripts: the new step `set_time` sets a variable to a date-time, the central system's clock or a given time (such as one captured from the station) plus `offset_s` seconds, for fields like `expiryDateTime`, `startSchedule` and `validTo`.
- `kirby-csms --on-manual-action COMMAND` carries out `manual_action` steps without a person: the command gets the prompt as a JSON line on stdin and in `KIRBY_CSMS_ACTION_*` variables, and a non-zero exit fails the step. Against `kirby-ocpp`, `kirby-ocpp ctl step` runs the step's `example`.
- [Station checks](docs/scenarios.md#station-checks) run `kirby-csms` scripts against a charging station. The [coverage table](docs/station-coverage.md) maps the OCPP 2.0.1 and 2.1 Part 6 cases to scripts. The 1.6J scripts use `station-<topic>` names. The checks include offline transactions, reservations, signed readings and 24 OCPP 2.1 payment cases.
- CSMS scripts can hold one station offline with `disconnect`. Use `reconnect` to release it or `call` with `on_reconnect = true` to send a command before queued events arrive. A `manual_action` with `confirm = true` waits for Enter or a successful hook when the station sends no immediate message.
- The OCPP 2.x emulator can simulate a Type 2 socket and a lock failure (`--detachable-cable`), reset an individual EVSE (`--evse-reset`), refuse power at the EV (`ev_ready`) and sign meter readings. Use `--station-profile basic` to check stations with fewer reporting, reservation and charging options.
- OCPP 2.x can stop a selected transaction or all running transactions with a master pass. The terminal and web UIs show which EVSE is waiting for an EV after authorization.
- OCPP 2.1 adds `power_off`, `power_on` and `set_transaction_limit` to scenarios and the control API. The emulator supports `SmartChargingCtrlr.MaxExternalConstraintsId`. Station checks cover interruptions, driver limits and external charging limits.
- Scenario and script comparisons accept RFC 3339 timestamps. The CSMS checks cover running costs, final costs and driver tariffs when the server has [pricing configured](docs/scenarios.md#csms-checks).
- The OCPP 2.x emulator shows the final cost on the idle EVSE. Use `wait_for` with `tx_cost` to check a running or final amount by transaction ID. OCPP 2.1 checks also cover payments through a stand-alone kiosk simulator.
- The [certificate checks](docs/security.md) verify root replacement, V2G chain listings and protection of a new station certificate. OCPP 2.1 can also test installation of an OEM root.
- [Cold start checks](docs/scenarios.md#run-a-cold-start-check) test `Pending` and `Rejected` boot responses. The station checks also cover reservations, occupied connectors and status changes during short and long outages.
- A scenario can use `expect_reply` with `for_last_call = true` to check the reply to a particular CALL in either direction. CSMS scripts can use `mark_reply = true` to require subsequent messages on the same connection after that response.
- [Security checks](docs/security.md#security-checks) for both sides of OCPP 1.6J, 2.0.1 and 2.1. Scripts can require an authenticated boot on the current connection, verify a certificate request and check which certificate the station presents after renewal. OCPP 2.1 CSMS checks also cover prepaid balances and transaction limits.
- The new `--bootstrap-basic-auth` option lets an OCPP 2.x station accept a password change on loopback without storing credentials on disk. The CSMS script step `rotate_basic_password` checks that the station reconnects with its new password.
- A [CI smoke test](docs/ci.md#four-checks-on-loopback) runs both binaries. JSON, JUnit and GitHub annotations include case and requirement IDs for recognized checks. Failures show the expected and actual values when available.
- On OCPP 2.x, the station exposes the three `RetryBackOff` settings. `TC_B_57_CS` checks reconnect timing after both a successful connection and a temporary refusal. The [network profile checks](docs/scenarios.md#checking-a-network-profile-change) verify the connection path and active slot after a reset.
- Check WebSocket version negotiation with `TC_B_58_CSMS` on OCPP 2.x. The new `check_inventory` script step follows every report part, compares custom reports with the full inventory, checks required Core and Security variables and verifies saved network profiles on 2.1. The `$integer` matcher compares integer values sent as text.
- The `basic` profile limits `GetVariables` to four items. Use `batch` on a scenario `manual_action` to check how the CSMS splits a larger request.
- `set_time` works in scenarios and scripts. The new CSMS checks cover reservation expiry on OCPP 2.x and transaction resumption and profile restoration after a simulated power loss or `ImmediateAndResume` on 2.1.
- The emulator terminal UI keeps the focused pane visible in short windows. Search the device model by `Component.Variable` and check for a cable lock failure after authorization or payment.
- Browse the latest OCPP 2.x device report in the CSMS terminal UI with `v`, in the web UI or through [the API](docs/api.md#device-report). Both UIs identify inferred stops and let you send a replacement result for a CALL. Focus Details and press `o` to scroll through every connector, even after the station disconnects.
- `kirby-ocpp-core`: `scenario::match_json` and `scenario::validate_match` expose the match engine of scenarios, and `suite_report` holds the suite report, selection and CI summary helpers of `kirby-ocpp suite`.
- CSMS checks for clock-aligned meter values in the 2.0.1 and 2.1 sets: `TC_J_01_CSMS` (without a transaction), `TC_J_02_CSMS` (during a transaction) and `TC_J_03_CSMS` (clock-aligned samples in the `Ended` event).
- Operator CSMS checks `TC_E_29_CSMS`, `TC_E_31_CSMS` and `TC_E_33_CSMS` (GetTransactionStatus after the station was offline, with messages in the queue) in the 2.0.1 and 2.1 sets.
- OCPP 2.x: `TxCtrlr.MaxEnergyOnInvalidId` (Wh, default 0). With `StopTxOnInvalidId` `false`, a transaction whose token the CSMS no longer accepts keeps charging until the transaction has delivered that much energy since it started; then the energy stops with an `Updated` event, `SuspendedEVSE` (C15.FR.07).
- OCPP 2.x: the device model variable `AuthCacheCtrlr.DisablePostAuthorize` (default `false`). When it and `LocalPreAuthorize` are `true`, the station refuses on its own a token that its authorization cache holds as `Blocked`, `Invalid` or another status than `Accepted`: no `Authorize` reaches the CSMS. With `false` the station asks the CSMS again (C12.FR.05).
- OCPP 2.x: the device model variable `AuthCtrlr.DisableRemoteAuthorization` (default `false`). When it is `true`, the station sends no `Authorize`: a token is accepted only when the local list or the authorization cache holds it as `Accepted`, and a token in neither is refused with status `Unknown`. A refused token sends nothing to the CSMS.
- OCPP 2.x: a parking bay detector per EVSE and the start and stop point `ParkingBayOccupancy`. The scenario and API steps `park` and `unpark` (and `b` on the EVSE tab of the terminal UI) drive an EV into or out of the bay; with `TxStartPoint` `ParkingBayOccupancy` parking starts a transaction (`EVDetected`), with `TxStopPoint` `ParkingBayOccupancy` leaving ends it (`EVDeparted`, reason `Local`). The station snapshot reports `bay_occupied` for each EVSE. Recipe: [Start and end transactions on the parking bay](docs/cookbook.md#start-and-end-transactions-on-the-parking-bay).
- OCPP 2.x: the device model variable `AlignedDataCtrlr.SendDuringIdle` (default `false`). When it is `true`, the station sends no clock-aligned meter values while any transaction runs: no `MeterValues` and no `TransactionEvent` with `MeterValueClock` (J01.FR.20).
- The first CSMS checks of test cases that exist only in OCPP 2.1, operator checks in `conformance/csms/v21/manual/`: `TC_F_100_CSMS` (TriggerMessage `CustomTrigger`), `TC_K_100_CSMS` (`maxOfflineDuration`), `TC_K_102_CSMS` (`limitAtSoC`), `TC_K_104_CSMS` (a `PriorityCharging` profile), `TC_K_106_CSMS` (`randomizedDelay`), `TC_K_118_CSMS` (UsePriorityCharging), `TC_I_101_CSMS`, `TC_I_102_CSMS` and `TC_I_105_CSMS` (default tariffs with time-of-day prices), `TC_B_100_CSMS` (a network profile with an identity and a password), `TC_I_106_CSMS` (every tariff element with tax rates, GetTariffs), `TC_I_110_CSMS` (ClearTariffs) and `TC_M_101_CSMS` (an OEM root certificate).

### Changed

- The emulator rejects new OCPP 2.x Basic passwords outside the allowed character set or length. It keeps existing saved passwords. A TLS upgrade now requires a valid CSMS root when the profile enters the priority list.
- The 2.x station checks for invalid, expired or blocked tokens now send the rejection for the card ID you specify. For example, use `--var blocked_id_token=04AB09CD` to test a physical card.
- The emulator can open a WebSocket connection to a literal IPv6 address. Script and scenario matchers accept equivalent JSON numbers, including `10` and `10.0` in charging profiles.
- CSMS scripts: an object in `payload_contains` or `expect_payload` whose keys all start with `$` is now a set of match operators, and an unknown `$` operator is a load error. A script that compared payload keys starting with `$` literally needs the keys changed.
- `kirby-csms --var` keeps a variable text when its `[vars]` default is a string (`--var interval=1` gives `"1"`), so a number can set an OCPP string field such as `attributeValue`. Before, the number replaced the string and broke the schema. A `manual_action` prompt follows `--json` and reaches the log file.
- The `unknown_station` error of the `kirby-csms` HTTP API names the station (`unknown station CP-9`).
- The CSMS action catalog includes the minimum value for integer fields. Both forms accept negative `AFRRSignal` values.
- `kirby-csms --listen` and `--api-listen` answer a port alone (`--listen 9000`) or a host name (`localhost:9000`) with an example address instead of "invalid socket address syntax".
- `kirby-ocpp-core`: `config_file::render_blocks_with_protocol` and `render_json_with_protocol` take `Option<&str>`; `None` leaves the top-level `protocol` out (`null` in JSON).

### Fixed

- Both web logs and the CSMS history filter now match replies to the correct CALL when a station and the CSMS use the same message ID or a station reuses an ID after reconnecting. On OCPP 2.1, the logs link CALLRESULTERROR to the rejected result and no longer expect a reply to SEND. `kirby-csms ctl history` and `ctl export history` accept `--kind send` and `--kind result_error`.
- A CSMS script redacts sensitive fields in the failure message and report when a CALLRESULT lacks the expected status.
- OCPP 2.x preserves intermediate meter readings in the final transaction event after a power loss. Changing the list of measurands during a transaction starts or stops sampling even if the interval stays the same.
- OCPP 2.1 confirms the transaction limit from a web payment even when the CSMS returns the same limit.

- OCPP 2.x: online, an idToken cached as `Accepted` starts a transaction without `Authorize` only when `AuthCtrlr.LocalPreAuthorize` is `true` (use case C12); with `false` (the default) the station sends `Authorize`. It used the cache either way, and with `true` it sent an `Authorize` after the start all the same (I08.FR.05 rules that out). Set `LocalPreAuthorize` to `true` for the start without `Authorize`; offline use of the cache is unchanged.
- OCPP 2.x: after a `RequestStartTransaction` before the EV is connected, the `TransactionEvent` sent at the plug-in carries the trigger `RemoteStart` (F02.FR.21); it said `CablePluggedIn` or `ChargingStateChanged`.
- `kirby-csms` scripts: a step without a `name` is reported with its variables substituted (`wait_station CP-1`); it showed `wait_station ${station}`.
- OCPP 2.x: a `TransactionEvent` sent for a `TriggerMessage` names its `evse`, so the events of a trigger without `evse` can be told apart (F06.FR.11).
- OCPP 2.x: with `StopTxOnEVSideDisconnect` `false`, a cable that is not plugged in again within `EVConnectionTimeOut` after the EV side disconnects deauthorizes the transaction (`EVConnectTimeout`, reason `Timeout`; E10.FR.02); the transaction stayed open.
- OCPP 2.x: with `AuthorizeRemoteStart` `true`, a `RequestStartTransaction` authorizes its token as a token presented at the station would be (F01.FR.01): a token that is `Accepted` on the Local Authorization List starts without `Authorize` when `LocalPreAuthorize` is `true`, and with `LocalAuthListCtrlr.DisablePostAuthorize` a token the list holds with another status is refused without one. It always sent `Authorize`.
- OCPP 2.x: after the CSMS reports the token of a transaction as not accepted with `StopTxOnInvalidId` `false`, the energy stays off until the transaction ends (C15.FR.06); a raised `transactionLimit` started charging again.
- OCPP 2.x: reports (GetBaseReport, GetReport) carry `valuesList` for every OptionList variable, such as `AvailabilityState`, as `VariableCharacteristicsType` requires; it was sent only for list types and tariff variables. A `SummaryInventory` report now carries the variable characteristics too.
- OCPP 2.1: GetReport with `componentCriteria` `Enabled` treated `TariffCostCtrlr`, whose `Enabled` variables all have an instance, as enabled and reported it with every instance `false` (B08.FR.09). A component with only instanced `Enabled` variables now meets the criterion when one of them is true.
- OCPP 2.1: a `PriorityCharging` profile whose schedule has a `duration` is rejected with `InvalidSchedule` (K01.FR.70); it was accepted and ended after the duration.
- OCPP 2.x: with `AlignedDataCtrlr.Interval` above 0 the station sends clock-aligned `MeterValues` for evseId 0 (the main meter) and every EVSE without a transaction (J01.FR.14); it sent clock-aligned values only in the events of running transactions. The clock-aligned samples are stamped with the clock boundary.
- OCPP 2.x: unplugging the cable of a transaction that survives it (`StopTxOnEVSideDisconnect` `false` and no stop point lost) reports charging state `Idle` in the `EVCommunicationLost` event (E10); it reported `SuspendedEV`, and sent no event at all when the EV had already suspended charging.
- The step runner of the emulator web UI offers the OCPP 2.1 token types (`DirectPayment`, `EVCCID`, `NEVI`, `VIN` and the rest) on a 2.1 station; it offered the 2.0.1 list.
- `kirby-csms --print-config` prints the top-level `protocol` the configuration file declares and leaves it out without one (`null` in JSON); it always printed `ocpp1.6`, although `kirby-csms` serves every protocol its `subprotocol` policy allows.
- A `reply` step with `must_fire = true` could fail as unused when the scenario ended right after the CSMS command it answers (for example on a `manual_action` that is the last step): the station saw the command before it took the scripted reply. The emulator now handles an incoming CALL before anything that reacts to its frame.
- The emulator (OCPP 1.6 and 2.x) could handle a CSMS CALL before the answer to its own CALL that arrived just before it: a TriggerMessage sent right after the CSMS accepted the BootNotification was answered `Accepted`, but the station was not registered yet and dropped the Heartbeat (or other message) it asked for. Answers are now handled in the order they arrived.

## [0.9.0] - 2026-12-02

**The automation release: the emulator gains an HTTP API, a web UI, a `ctl` client and an MCP server, and `kirby-csms` gains a web UI, an MCP server, relay mode and a signing CA. OCPP 2.x adds certificate management, network profiles and ISO 15118 charging needs; OCPP 2.1 adds payment, DER control, event streams, V2X and battery swap stations. CSMS checks test a central system with ready-made scenario sets, the EV battery model drives realistic sessions, and the user documentation and `--help` texts were reworked.**

### 0.9.0 in numbers

| Metric | Since 0.8.0 |
| --- | --- |
| 🧾 Commits | **182** (22 November to 2 December 2026) |
| ✏️ Lines of code | **+118.9k / −10.1k** across 645 files; Rust grew from 194.4k to **284.6k** lines |
| 🧪 Tests | **+818** tests in the `nextest` gate: 2,910 → **3,728** |
| ✨ New features | **56** |
| 🔧 Changes | **35** |
| 🐛 Fixes and hardening | **30** |

### ✨ Added

- `kirby-ocpp --web` (env `OCPP_WEB`, `[api] web = true`): a web UI on the emulator's API listener (`http://127.0.0.1:9200/` unless `--api-listen` says otherwise) for one station or a fleet, OCPP 1.6, 2.0.1 and 2.1. Connector and EVSE cards show status, transaction, token, energy and meter, with quick actions that run scenario steps: plug in, unplug, present a token, stop, meter sample, status and faults. Every step of the protocol can be run from a generated form or as raw JSON, with the step report inline. The live log pairs each CALL with its answer and resumes after a dropped stream; the state shows as a folding tree. Light and dark theme, works down to phone width; auth is the same as for the `kirby-csms` UI. Release binaries include it; a build from source includes it after `trunk build --release` in `crates/kirby-ocpp-web`, otherwise `/` shows how to build it. See [Emulator HTTP API](docs/emulator-api.md#web-ui).
- Emulator HTTP API: `kirby-ocpp --api-listen ADDR` serves a local control API beside the terminal UI, headless and fleet runs. List stations with their live state, run any scenario step on a running station (`POST /v1/stations/{id}/steps` with `{"action":"plug","connector":1}`, answered with the step report and the step's `answer`, such as the URL of `web_payment_url`), read recent events and follow them as Server-Sent Events. It uses the same auth model, TLS options, limits and event stream rules as the `kirby-csms` API; `kirby-ocpp-openapi.json` ships with the release. See [Emulator HTTP API](docs/emulator-api.md).
- `kirby-ocpp ctl`: a command-line client of the emulator HTTP API: `health`, `index`, `stations`, `station`, `step` (the step as an argument or `--step-file`; exit 4 when the step does not pass), `log`, `steps` and `events`. Env `KIRBY_OCPP_API_URL` (default `http://127.0.0.1:9200`), `KIRBY_OCPP_API_TOKEN` / `KIRBY_OCPP_API_TOKEN_FILE`, `KIRBY_OCPP_API_CA_FILE`, `KIRBY_OCPP_API_CLIENT_CERT` / `KIRBY_OCPP_API_CLIENT_KEY`, `KIRBY_OCPP_API_TIMEOUT`.
- `kirby-ocpp ctl mcp`: a Model Context Protocol server over stdio with the tools `list_stations`, `get_station`, `list_steps`, `run_step`, `get_log` and `wait_for_event`. Steps run one at a time in the order sent; reads answer while a long step runs; `wait_for_event` takes `since`, so nothing between two calls is missed.
- Emulator API: `GET /v1/steps?protocol=` lists the steps a station of that protocol accepts, with their keys and a minimal valid example; the `/v1/stations/{id}/log` answer carries `latest`, the id to pass as `since` or `Last-Event-ID` to read only newer events.
- Emulator API: a step that times out or whose client disconnects withdraws a station command that has not been sent yet, so the station state stays unchanged; the answer carries `command`: `"started"`, `"withdrawn"` or `null`.
- Fleet load statistics: a fleet `run` prints a `load:` line after the aggregate (stations booted and how fast, CALLs sent, round-trip p50/p95/max, CALLERRORs, timeouts, disconnects, reconnects), and the JSON `fleet_report` and each of its stations carry a `load` object with the same figures per action. In the fleet terminal UI `Alt-l` (or the palette entry `Fleet load statistics`) shows them live: totals, one row per station, one per action. Both OCPP 1.6 and 2.x fleets. See [Load statistics](docs/scenarios.md#load-statistics).
- `kirby-ocpp replay` and `scenarios from-recording` take recordings of OCPP 2.0.1 and 2.1 stations. A replay runs on a station of the recording's version (otherwise exit 2 with the `--protocol` to use) and gives every recorded transaction a new UUID, also where other messages refer to it (such as `NotifyEvent`); the conversion writes a scenario with the recording's `ocpp_version` and the 2.x steps. See [Recording and replay](docs/emulator.md#recording-and-replay).
- `kirby-csms --replay` replays OCPP 2.0.1 and 2.1 sessions, also mixed with 1.6 stations in one recording. Transaction ids in `RequestStopTransaction`, `GetTransactionStatus`, `CostUpdated`, `ChangeTransactionTariff`, `UsePriorityCharging` and the `transactionId` of a `SetChargingProfile` profile are replaced by the ids of the matching live `TransactionEvent` `Started`. See [Replay](docs/csms.md#replay).
- OCPP 2.1 emulator: a used reservation whose EV does not connect within `EVConnectionTimeOut` ends with `ReservationStatusUpdate` `NoTransaction` (H03.FR.11) instead of returning to the EVSE.
- `kirby-csms`: transactions of OCPP 2.1 stations carry `tariff_id`, `transaction_limit`, `cost` (currency and totals from `costDetails`) and `priority_charging` in `GET /v1/transactions` and the station state (`null`/`false` for 1.6 and 2.0.1).
- OCPP 2.x emulator: the EVSE snapshot carries `cost_currency` next to `total_cost`. The 2.x state and secrets files are format version 5; files of versions 1 to 4 still load and are written back as version 5, which earlier releases refuse.
- Terminal UIs: `Home` and `End` jump to the first and last row in every pane of the emulator (connectors/EVSEs, actions, log; `End` follows the newest log row), as they already did in `kirby-csms`.
- Emulator terminal UI: the OCPP 1.6 header shows the protocol (`OCPP 1.6`), like the 2.x header (`OCPP 2.0.1`, `OCPP 2.1`).
- `kirby-ocpp state show` for OCPP 2.x state files lists the local authorization list, reservations, default tariffs and charging profiles; `--json` adds `local_authorization_list`, `reservations`, `default_tariffs` and `charging_profiles` to `state`.
- `kirby-csms --web` (env `KIRBY_CSMS_WEB`, `[api] web = true`): a web UI on the API listener (`http://127.0.0.1:9100/` unless `--api-listen` says otherwise): fleet overview, station list, station overview with quick Start/Stop/Unlock actions, live frame log with call/answer pairing, command forms generated from the action list, response rules and faults, and a live transactions view with CSV download. Every screen has its own URL, so reload, bookmarks and the back button work. Light and dark theme, works down to phone width. Without a token, only same-origin requests from loopback are accepted; with `--api-token` the page asks for the token. Release binaries and packages include it; a build from source includes it after `trunk build --release` in `crates/kirby-csms-web`, otherwise `/` shows how to build it.
- `kirby-csms ctl mcp`: a Model Context Protocol server over stdio that lets LLM agents drive a running `kirby-csms` through its HTTP API: stations, history, transactions, commands, response rules, faults and waiting for events (16 tools). See [MCP server](docs/api.md#mcp-server).
- Scenarios: the `expect_reply` step checks the central system's answer to a CALL the station sent, also one it sent by itself (payload, CALLERROR code, response time, response schema), and `match` / `expect.payload` take operators (`$exists`, `$type`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$ne`, `$datetime`) for values that are not known in advance. See [expect_reply](docs/scenarios.md#expect_reply).
- CSMS checks: scenario sets in `conformance/csms/` that test a central system with `kirby-ocpp suite` and check its answers: boot, heartbeat, local start and stop, meter values, authorization of invalid, blocked and expired tokens, DataTransfer of an unknown vendor. The OCPP 2.0.1 set is named after the CSMS test cases of OCPP Part 6 (`TC_B_01_CSMS`, `TC_E_03_CSMS`, ...); tokens and vendor ids come from `--var`. See [CSMS checks](docs/scenarios.md#csms-checks).
- CSMS checks that need an operator (`conformance/csms/v201/manual`, `v16/manual`: reset, availability, configuration and variables, reports, remote start and stop, trigger, unlock, local list, cache, reservations, charging profiles) and registration checks (`registration/`: TC_B_02, TC_B_30, TC_B_31, a Pending boot); `conformance/csms/v21/` holds the same checks for OCPP 2.1 stations.
- Scenario step `manual_action`: it tells the operator what to make the central system send, waits for that command and checks it; `run` and `suite` print an `ACTION` line, also with `-q` (`--json`: a `manual_action` line), the terminal UI highlights it, and the `--timeout` of `run` and `suite` pauses while the operator acts. `suite --jobs N` warns when the selection waits for an operator.
- Scenario header key `wait_boot = "answered"`: step 1 starts on any BootNotification answer (Pending, Rejected), not only on Accepted.
- Match operators `$contains`, `$size`, `$every` and `$or` in `expect_call`, `expect_reply` and `expect.payload` patterns.
- `kirby-csms --signing-ca-cert FILE --signing-ca-key FILE` (config `[security] signing_ca_cert`, `signing_ca_key`): every `SignCertificate` answered `Accepted` gets a `CertificateSigned` with the station certificate signed by that CA and the CA certificate, for OCPP 1.6 and 2.x (2.x echoes `certificateType`, 2.1 `requestId`); a charging station CSR whose Common Name is not the station id is refused with a `signing_refused` event. `sign_certificate` signs a station's last CSR again (optional `valid_days`, `expired`) from stdin, scripts and `POST /v1/stations/{id}/certificates/sign`.
- `kirby-csms`: OCPP 2.x `SignCertificate` requests show in `state.certificate_request` (new keys `certificate_type`, `request_id`), 2.x `GetInstalledCertificateIds` answers in `state.installed_certificates`, and `InstallCertificate`, `GetInstalledCertificateIds`, `DeleteCertificate` and `CertificateSigned` have forms in the terminal and web UIs.
- OCPP 2.x emulator: certificate management (A02, A03). `TriggerMessage` `SignChargingStationCertificate`, `SignV2GCertificate` or `SignCombinedCertificate`, and a client certificate that expires within 30 days, send `SignCertificate` (resent after `CertSigningWaitMinimum`, `CertSigningRepeatTimes` doublings; `requestId` on 2.1). `CertificateSigned` is checked against the pending key and an installed CSMS or V2G root; on wss a signed certificate becomes the client certificate (security profile 3, ahead of `--tls-cert`) with old/new rotation and `DiscardedRenewedClientCertificate`. After a request gives up or is rejected, the expiry check waits for a new trigger.
- OCPP 2.x emulator: `InstallCertificate`, `GetInstalledCertificateIds` and `DeleteCertificate` for all root kinds (at most 8 roots, `OEMRootCertificate` on 2.1), `GetCertificateStatus` for the V2G chain with cached OCSP answers (M06), and `Get15118EVCertificate` through the `ev_certificate` step (M01, M02). New `SecurityCtrlr` variables `MaxCertificateChainSize`, `CertSigningWaitMinimum`, `CertSigningRepeatTimes` and `AdditionalRootCertificateCheck`, a live `CertificateEntries`, and a new `ISO15118Ctrlr` component.
- OCPP 2.x emulator: the security event outbox is kept in the state file (at most 100 events) until the CSMS answers; new events `InvalidChargingStationCertificate`, `InvalidCsmsCertificate`, `FailedToAuthenticateAtCsms`, `InvalidTLSVersion` and `InvalidTLSCipherSuite` carry `techInfo`. Certificates are in the state file, their keys in the secrets file; the station state gains `certificates`, `pending_certificate_requests` and `pending_security_events`.
- Scenarios (2.x): steps `request_certificate` (optional `certificate_type`), `certificate_status` and `ev_certificate`, and the `wait_for` condition `certificate_installed`. `--additional-root-certificate-check` also works with `--protocol ocpp2.0.1` and `ocpp2.1`. New conformance scenario `conformance-v201-certificates`.
- OCPP 2.1 emulator: DER control (R04, R05). `SetDERControl`, `GetDERControl` (answered with `ReportDERControl`) and `ClearDERControl` with the supersede rules, `NotifyDERStartStop` when scheduled controls start and end, and `ACDERCtrlr.ModesSupported` per EVSE; controls are kept in the state file and do not change the station's power. The `der_alarm` step sends `NotifyDERAlarm` for the active control of a type, also its takeover and end.
- OCPP 2.1 emulator: periodic event streams for hardwired monitors (N11-N15). The `open_event_stream` and `close_event_stream` steps open and close a stream; values go out as the SEND `NotifyPeriodicEventStream` (falling back to `NotifyEvent` when the CSMS refuses the stream), `GetPeriodicEventStream` and `AdjustPeriodicEventStream` are answered, and a stream buffers up to 1000 values while the station cannot send.
- OCPP 2.1 emulator: payment (C17-C25), off by default (`PaymentCtrlr.Enabled`, `WebPaymentsCtrlr.Enabled`). The `pay_by_card` step pays at a simulated terminal: a `DirectPayment` token with card details, `maxCost` from `AuthorizationAmount`, incremental authorization, and `NotifySettlement` (settled, rejected, failed or canceled) after the transaction, kept while offline and across restarts. `validate_vat_number` sends `VatNumberValidation`; `web_payment_url` builds the dynamic QR code URL with a TOTP (version 1), and `NotifyWebPaymentStarted` holds the EVSE for the web payment. A 2.1 station generates `WebPaymentsCtrlr.SharedSecret` on first start and keeps it in the secrets file; the station state gains `payment`. A `DirectPayment` token of `RequestStartTransaction` keeps its `additionalInfo` in `Authorize` and `TransactionEvent`.
- OCPP 2.1 emulator: the external system can update Dynamic limits (K29) with the `update_external_limit` step; a CSMS Dynamic `TxProfile` or `TxDefaultProfile` with `operationMode` `ExternalLimits` takes its value, and the new variable `SmartChargingCtrlr.ExternalConstraintsProfileDisallowed` refuses external constraints. `LocalGeneration` profiles (K27), from the external system (`local_generation` on the `external_limit` step) or from the CSMS, are added on top of the charging limit, notified with `isLocalGeneration` and reported by `GetChargingProfiles`; `SupportedAdditionalPurposes` defaults to `PriorityCharging,LocalGeneration`, a purpose it does not list is refused with `UnsupportedPurpose`, and `ChargingProfilePersistence` is reported.
- OCPP 2.0.1 and 2.1 emulator: network connection profiles (B09) and migration to another CSMS (B10). `SetNetworkProfile` fills three slots (slot 0 is the command line), `NetworkConfigurationPriority` picks the order, the station tries each entry `NetworkProfileConnectionAttempts` times before moving to the next and boots again after connecting over another slot; `OCPPCommCtrlr.ActiveNetworkProfile` is new. A profile with security profile 1 or 2 and no password of its own sends `SecurityCtrlr.BasicAuthPassword`, else the `--url` password, and is refused with `InvalidNetworkConf` when there is neither. On 2.1 a profile carries an identity (Basic Auth user and URL path) and a password, and the `NetworkConfiguration` component exposes the slots in reports and through `GetVariables`/`SetVariables`. Profiles and the security profile of the last connection are kept in the state file, their passwords only in the secrets file; the station state gains `network`. `kirby-csms` has a `SetNetworkProfile` form for 2.0.1 and 2.1.
- OCPP 2.0.1 and 2.1 emulator: ISO 15118 charging needs (K15, K18-K20). With `--ev-iso15118 2|20` (and `--ev-control-mode`, `--ev-departure-s`, `--ev-max-discharge-w`, `--ev-min-soc`, the matching `[ev]` keys) the battery model is an ISO 15118 EV: while `ISO15118Ctrlr.Enabled` it sends `NotifyEVChargingNeeds` after the token event (AC parameters, or V2X parameters with ISO 15118-20 on 2.1; timestamped when sent after an offline period or a restart), accepts up to three charging schedules in a `TxProfile` and answers an accepted one with `NotifyEVChargingSchedule`. On 2.1 a `Rejected` answer ends an ISO 15118-20 transaction with `ReqEnergyTransferRejected`. The step and library command `ev_charging_needs` sends new needs (departure time, target SoC) once the transaction has sent its token. New device-model variables: `ISO15118Ctrlr.Enabled`, the per-EVSE `ConnectedEV` component and, on 2.1, `ServiceRenegotiationSupport` and `ProtocolSupported`. `kirby-csms` answers 2.1 `NotifyEVChargingNeeds` with `NoChargingProfile`.
- OCPP 2.1 emulator: V2X core (Q01-Q07, Q10). The operation modes `CentralSetpoint`, `CentralFrequency`, `ExternalSetpoint` and `Idle` join `ChargingOnly` and `ExternalLimits`; the bidirectional modes need `AC_BPT` agreed in the charging needs, or `V2XChargingCtrlr.Enabled` of the EVSE without a transaction. A bidirectional ISO 15118-20 EV discharges on a negative setpoint down to `--ev-min-soc`, capped by `dischargeLimit` and the profile limits; a transaction without bidirectional power transfer charges as `ChargingOnly`. Each EVSE gains an export register (`Energy.Active.Export.Register`, `Power.Active.Export`, `Current.Export`), and the SoC follows import minus export. A mode change sends `TransactionEvent` `Updated` with `OperationModeChanged`. `NotifyAllowedEnergyTransfer` is handled (the EV sends its needs again), `AFRRSignal` is answered `Rejected`; `GetCompositeSchedule`, `UpdateDynamicSchedule` and `PullDynamicScheduleUpdate` carry `setpoint` and `dischargeLimit`, and `update_external_limit` takes `setpoint`. `LocalLoadBalancing` is refused with `UnsupportedParam`, `LocalFrequency` with `InvalidOperationMode`. `V2XChargingCtrlr` is per EVSE (`Enabled`, supported transfer and operation modes, per-mode measurands); the station state gains `export_wh`, `operation_mode` and `power_w` per EVSE.
- OCPP 2.1 emulator: battery swap stations (S01-S04), off by default (`BatterySwapCtrlr.Enabled`; with the mode off `RequestBatterySwap` is `Rejected` with `NotEnabled`). Each EVSE is a battery slot, `TxStartPoint` and `TxStopPoint` are fixed to `EVConnected`, and each battery charges in a transaction of its own (token `BatterySwapCtrlr.IdToken` or `NoAuthorization`, SoC meter values, suspended with `EnergyLimitReached` at `MaxSoc`). The steps `battery_in`, `battery_out` and `battery_swap` (scenarios, API, web UI) stock the slots and swap batteries after `Authorize` or a `RequestBatterySwap` (`Accepted`, or `Rejected` with `NoBatteryAvailable`); the station sends `BatterySwap` `BatteryIn`, `BatteryOut` and `BatteryOutTimeout` (also for offered batteries left at a reboot, a restart or when the mode is turned off) and `NotifyEvent` `AvailabilityState`, queued while offline. New components `BatterySwapCtrlr` and `BatteryCartridge` (`Available`, `SoC`, `SoH`, `WorkingMode`). Batteries are kept in the state file and start a new transaction after a restart; turning the mode off takes them out. The station state gains `battery_swap`.
- Scenarios (2.x): steps `external_limit` and `clear_external_limit` set and release the limits of the external system, in the step catalog and the web UI.
- OCPP 2.1 emulator: the station state gains `der_controls`, `der_alarm` and `event_streams`; `state show` lists the DER controls (`der_controls` in `--json`), and `scenarios from-recording` converts the three new steps.
- `kirby-csms`: the idTags and tokens `INVALIDAUTH` and `INVALIDSTART` are answered `Invalid`.
- Emulator EV battery model: `--ev-battery-wh` (with `--ev-soc`, `--ev-target-soc`, `--ev-max-power-w`, config table `[ev]`) puts a simulated battery behind every connector or EVSE. The SoC follows the delivered energy, the power tapers above 80%, and at the target SoC the EV suspends (`SuspendedEV` on 1.6 and 2.x); `SoC`, `Power.Active.Import` and `Current.Import` meter values follow the model, and the terminal UI shows the battery level. Without the flag nothing changes. See [EV battery model](docs/emulator.md#ev-battery-model).
- `kirby-csms --upstream URL` (env `KIRBY_CSMS_UPSTREAM`, `[relay] upstream`): relay mode. Every station that connects is relayed to another CSMS at `URL/<station id>` (`ws://` or `wss://`, with `--upstream-ca`, `--upstream-cert` and `--upstream-key` for TLS); the station's subprotocol and `Authorization` header are passed on. Traffic shows up in the log, history, recording, terminal UI and web UI as usual; response rules and faults answer chosen CALLs locally, and own commands still reach the station. A failed or closed upstream connection closes the station's connection and prints an `upstream_failed` event (disconnect reason `upstream_closed`). See [Relay to an upstream CSMS](docs/csms.md#relay-to-an-upstream-csms).
- HTTP API: `GET /v1/actions?protocol=` lists the actions a CSMS can send to a station of that protocol, grouped by functional block, with their form fields (type, choices, a default in the field's JSON type, required, hint, and `when` for a field that applies only to some choices of another) and, for raw-payload actions, a minimal valid payload template.
- `kirby-csms`: fault kind `result` (HTTP, stdin, scripts, `[[rule]]`, `ctl faults add --kind result`, MCP) answers the next N CALLs with a given payload, such as a boot answered `Pending` once.
- `kirby-csms-core`: `CsmsHandle::outstanding_call` reports the CALL a station owes an answer to (also one whose caller gave up) and `CsmsHandle::try_inject_scoped_as` installs a fault under a given kind name.
- CSMS terminal UI: forms for the CSMS actions new in OCPP 2.1 instead of raw JSON: tariffs (`SetDefaultTariff` and `ChangeTransactionTariff` start with an example tariff), `UsePriorityCharging`, `UpdateDynamicSchedule`, `NotifyAllowedEnergyTransfer`, `NotifyWebPaymentStarted`, `RequestBatterySwap`, `AFRRSignal`, `AdjustPeriodicEventStream` and the DER queries. True/false fields are selectors, transaction fields pick a running transaction, and `GetPeriodicEventStream` is sent at once. `SetDERControl` asks for the control type, the default flag and the id, with one JSON field per control object.
- Emulator terminal UI (OCPP 2.x): request a certificate (`C`), check certificate status (`O`) and request an EV contract certificate (`E`). On 2.1 also: DER alarm (`A`), update external limit (`u`, EVSE tab), local generation in the external limit form, pay by card (`y`), validate VAT number (`V`), web payment URL in a copyable popup (`u`, Transaction tab), and open / close event stream (`o` / `O`). `W` lists these commands while their CALL waits (pay by card through its `Authorize`, the external limits through `NotifyChargingLimit` or `ClearedChargingLimit`), and `x` cancels it.
- Emulator terminal UI: the Station details show certificates, unanswered security events, DER controls and the alarm in force, event streams and card payments; the EVSE details show its card payment and QR code URL.
- `kirby-csms`: `state.v2.v21` holds what a 2.1 station reported: the last settlements and VAT numbers, the DER alarm in force (`der_alarm`: a takeover by another control replaces it, `alarmEnded` clears it), the running DER controls (a control superseded through `supersededIds` is removed) and the open event streams, whose `interval` and `values` follow an accepted `AdjustPeriodicEventStream`. The terminal UI Station pane shows them on one line.
- CSMS terminal UI: the transaction popup starts with a readable summary (state, times, delivered energy, power) and, for OCPP 2.1, the tariff, transaction limits, cost (running or final, with currency) and priority charging; the full record follows.
- Emulator terminal UI (OCPP 2.1): battery swap actions on the EVSE tab (`i` battery in, `o` battery out, `s` battery swap). They are dimmed while `BatterySwapCtrlr.Enabled` is off, and plug/unplug is dimmed while it is on. Battery in lists only the slots the station accepts and opens on a serial number no slot holds; `x` cancels a battery swap through the `Authorize` of its idToken.
- Emulator terminal UI (OCPP 2.x): `n` on the Transaction tab sends the ISO 15118 EV's charging needs again with a new departure time or target SoC; it is dimmed until the EV is plugged in. On 2.1, update external limit (`u`) takes a signed `setpoint` for `ExternalSetpoint` profiles.
- Emulator terminal UI details: network profiles and battery swap state on the Station pane; power (marked when discharging), operation mode, export register, EV needs status and slot battery on the EVSE pane.
- `kirby-csms`: `state.v2.ev_charging_needs` holds the last `NotifyEVChargingNeeds` per EVSE (2.0.1 and 2.1), and `state.v2.v21.battery_swaps` holds the last 16 `BatterySwap` events. The terminal UI Station pane shows both when present.
- Emulator web UI: EVSE cards of OCPP 2.x stations show the power of the transaction (negative while discharging to the grid), and when present the operation mode, exported energy, ISO 15118 charging needs status, battery swap slot battery, card payment, web payment hold and QR code URL. A "Station details" section shows network profiles, certificates and pending requests, security events waiting, DER controls and the DER alarm, event streams, payments and battery swap state, only when the station reports them.
- CSMS web UI: the station overview shows what an OCPP 2.x station reported (the last EV charging needs per EVSE; on 2.1 also the DER alarm and running controls, event streams, settlements, VAT number checks and battery swaps), and the SetDERControl form lists its optional control objects as closed lines with their hints and opens the one the chosen control type needs.

### 🔧 Changed

- `kirby-csms` applies the OCPP 2.0.1/2.1 registration gate (B02.FR.09, B03.FR.07): after a Pending or Rejected boot answer, other CALLs of the station get CALLERROR `SecurityError`; Pending still lets `NotifyReport` and the messages asked for with `TriggerMessage` through.
- CSMS terminal UI: at 80x24 the details pane gets most of the height and starts with a one-line summary (`1 EVSE · 1 tx · 7.2 kW · 2 security events`); every protocol shows the same connection, protocol, boot and heartbeat line first; cut panes show `▲`/`▼ N more`, and `Enter` acts only on a transaction row that is on screen. `z` zooms the focused pane (stations, details, log); `Esc` or `z` restores it.
- CSMS terminal UI: the station list shows the protocol as `1.6`, `2.0.1` or `2.1`; log rows carry the key fields of the payload (`RequestStartTransaction remoteStartId=1 idToken=TAG1`), and the frame detail shows the request before the answer.
- CSMS command forms: titles name the station and protocol (`Reset → CP-16 (1.6)`), single-value selectors are hidden, raw JSON fields start with the smallest valid payload from the schema, and `required` reads as a hint until the field is edited or a send is attempted. The palette lists common actions first and OCPP 2.1-only actions last; the empty prompt shows `type to filter`.
- CSMS terminal UI: `q` asks `y/q quit, n/Esc stay` while stations are connected or commands are pending; `Ctrl-C` still quits at once.
- HTTP API: `GET /v1/actions?protocol=ocpp2.1` reports `SetDERControl` as `input: "form"` with 11 fields and `template: null` instead of a raw payload. CSMS form labels spell EVSE in upper case.
- `kirby-csms-core`: `CsmsEvent::Connected` carries the `remote_addr` and `subprotocol` of the connection it reports. Code that matches `Connected { station }` needs `Connected { station, .. }`.
- `kirby-csms-core`: `CsmsEvent::Frame` carries the `ts` of the history entry it reports, and the JSON and SSE lines use it, so a frame has one timestamp everywhere. Code that matches `Frame { station, direction, frame }` needs `..`.
- Command palette of both UIs: without a query the entries are ordered by task (connect, plug, authorize and transactions, messages, faults, scenarios, configuration), the emulator palette shows each accelerator, and labels are short verb phrases (`Send BootNotification`, `Edit config keys...`, `Show pending calls...`, `Set response rule...`).
- JSON popups (log row details, command answers) are as tall as their content instead of filling the screen; longer content scrolls.
- Emulator terminal UI: the Scenarios tab shows the selected scenario's description wrapped in the details pane instead of cutting it off at 80 columns.
- Emulator terminal UI (OCPP 2.x): the token type of the Authorize and Present token forms defaults to `ISO14443`, matching the `kirby-csms` forms.
- OCPP 2.x emulator: a token that matches a reservation by value but has another type is refused with a message that names the reserved token and both types.
- Terminal UIs: `?` opens a help popup in sections that scrolls and fits 80x24 (and 24x8). The first section follows the current tab (emulator) or the focused pane (CSMS), then come the keys that work everywhere; `Left`/`Right` switch sections.
- Emulator terminal UI: `z` zooms the focused pane; `z` or `Esc` restores it. Cut panes show `▲ N more` / `▼ N more`, the Actions and Connectors (EVSEs) titles show `n/N`, and at 80x24 the actions and details panes get more rows.
- Emulator terminal UI (OCPP 1.6): the Maintenance tab moves to the end (`7`), so the tabs have the same numbers in every protocol (Logs `5`, Scenarios `6`).
- Emulator command palette: without a query the current tab's actions come first, and an accelerator letter is shown only where it works. Both palettes match word starts, initials and contiguous text only (`tariff` no longer lists `Get variables`).
- Forms: the first key typed into a prefilled field replaces the value, the focus starts on the first empty required field, and emulator selectors accept typing. The emulator Authorize, Start and Present token forms open with the token used last on that station. Long prefilled values, such as JSON templates in `kirby-csms`, open at their start.
- CSMS terminal UI: the `Wh` column shows the energy delivered (meter register minus the start reading; `*` marks a register shown because the start reading is unknown), and `W` shows `-` for an ended transaction.
- Costs show their currency in the CSMS terminal UI and in the emulator's OCPP 2.x EVSE details.
- CSMS command forms: typing into a prefilled text field replaces the value (raw JSON templates are kept), and selectors accept typed digits and letters, as in the emulator forms.
- Fleet terminal UI: the station strip shows ids and connection markers without digits, with a legend of the markers; `<` `>` are listed in the footer and the help.
- Emulator terminal UI: the status line reports results in plain words (`Plugged in connector 1`, `Sent meter values (+120 Wh)`), and a fault that ends a transaction says so. The log no longer adds an `<Action> accepted` row that repeats the `RES` row.
- `kirby-csms` answers a `DataTransfer` with `UnknownVendorId` unless the vendor id is `kirby-ocpp` or starts with `kirby-ocpp.` (those still get `Accepted` with `data` `pong`), as OCPP requires for a vendor the central system does not implement. A response rule for `DataTransfer` brings back any other answer.
- `kirby-csms` no longer keeps transactions running whose end the station never reported. OCPP 1.6: a new `StartTransaction` on the connector, or the connector reporting `Available`, marks them stopped (a boot alone does not: stations boot again on every reconnect). OCPP 2.x: a newer transaction on the same EVSE does. Transactions gain `inferred_stop` (`new_transaction`, `available`, otherwise `null`) in the state, `/v1/transactions` and `TransactionRow`; a stop report that arrives later completes the record. An offline station shows no power. Code that builds `TransactionRecord` or `Tx2Record` literals needs the new field.
- `kirby-csms`: a connection refused for its subprotocol is reported with its station id; `--check-config` and startup warn about `--subprotocol` names that are not OCPP versions the server knows; the `--check-config` OK line reads `OK: configuration is valid (<file>)`. A script `call` name close to, but not equal to, a CSMS action of its version is a load error with a "did you mean" hint.
- CSMS terminal UI: on OCPP 2.x stations the 1.6 keys open the form for the same task (`P`, `K`, `H`, `V`, `B`, `I`, `d`, `L`, `X`, `U`, `l`), and a key with nothing to run says why. The cursor starts on the first empty required field; an answer that is only a status stays in the status line; popups wrap long lines. A CSR that was accepted but not signed says how to sign it, one the signing CA refused shows the reason, and a command sent behind a cancelled call says that it waits for it.
- Emulator terminal UI: from 110 columns the log takes the right half of the screen, with the list, details and actions stacked on the left; forms grow up to 120 columns and put long hints under the field; JSON popups wrap long values, a long status line wraps onto the hint row, and pane text breaks between words. The command palette and the device-model browser show `▲/▼ N more`; status lines start with a capital letter and counts of one read in the singular.
- Emulator terminal UI (OCPP 1.6): at 80 columns the tab bar shows short tab names; the custom meter values form picks several measurands from a checklist and says when the Wh delta stays on the local meter because `Energy.Active.Import.Register` is not sent; `C` answers in the status line.
- Emulator terminal UI (OCPP 2.x): an accepted remote start that waits for the EV shows in the EVSE list, the details (with the `EVConnectionTimeOut` countdown) and the header. The device-model editor opens on the value.
- `--protocol` also accepts `1.6`, `2.0.1` and `2.1`, the spelling of `ocpp_version` in scenario files. Without a chosen protocol, `run` with a scenario file that declares `ocpp_version` speaks that version; a mismatch error says which `--protocol` to use or which 1.6-only flag to drop.
- Suite `FAIL` and `RETRY` lines and `attempt_results[].message` read `step N name: reason` (before: `name - reason`); GitHub annotations carry the line of the failed step.
- `ctl log` without `--since` shows the newest entries; `ctl events --type` picks event types, and `resync` and `note` events (signs of missed events) are always printed. `state_changed` events carry `ts`. `ctl` command help lists the shared options under "Connection options".
- `--reconnect` and `--security-profile-fallback` errors list the accepted words, `--api-listen` errors show a `HOST:PORT` example, and an EV flag without `--ev-battery-wh` gets a plain error.
- Scenarios: `expect_call` also matches OCPP 2.1 SEND messages such as `NotifyPeriodicEventStream`.

### 🐛 Fixed

- CSMS: the OCPP 2.x SetChargingProfile template is a Relative profile that stations accept (the Absolute one without `startSchedule` was rejected); TriggerMessage prefills EVSE 1, connector 1 only for `StatusNotification`.
- Emulator terminal UI: a single OCPP 2.0.1/2.1 station's log starts with everything the station sent (BootNotification, the first StatusNotification, the security event), and its security event count is right.
- CSMS terminal UI: live log rows carry the time the engine stamped (the same as after a reload), so times and round-trip times no longer jump by the redraw interval.
- `kirby-csms --replay`: a station that disconnects right after answering the last CALL no longer fails the replay.
- Recordings and logs mask `connectionData.basicAuthPassword` of an OCPP 2.1 `SetNetworkProfile`, like the other network profile secrets.
- `kirby-csms`: a station CALL is published (log, events, a script's `wait_call`) after it changed the station state, so a script step right after `wait_call SignCertificate` finds the request (`sign_certificate` could fail with "has sent no SignCertificate request"). The state change and the history entry are made at once, so a `history` step right after `wait_station booted` finds the `BootNotification`. Relay mode does the same for CALLs answered locally by a rule or fault.
- Scenarios: a cancelled run (`--timeout`, a signal, the terminal UI) withdraws a step's station command that had not been sent yet, and the reason says whether the command was withdrawn or already sent; scripted replies are always disarmed when a scenario ends (before, the clear could be dropped after 2 s).
- OCPP 1.6 emulator: `CertSigningRepeatTimes` counts doublings of the `CertSigningWaitMinimum` wait, so the station resends `SignCertificate` `CertSigningRepeatTimes + 1` times (with 1: after the wait and after twice the wait), as test case TC_A_23 expects; before, it sent one resend fewer.
- OCPP 2.x emulator: with `TxStopPoint` `EnergyTransfer`, a stop token or `RequestStopTransaction` ends a transaction that is `SuspendedEVSE` (or `SuspendedEV`) instead of leaving it open without authorization.
- CSMS web UI: a frame no longer shows twice in the log when its live event and its history entry were stamped a millisecond apart.
- OCPP 2.x emulator: a `GetReport`, `GetBaseReport` or `GetChargingProfiles` that arrives right after the CSMS answered the last part of the previous report is served instead of being refused as busy.
- OCPP 2.1 emulator: a `Reset` `ImmediateAndResume` survives a crash or exit during the reset: after the restart the suspended transactions resume after the accepted boot with their id, `seqNo` and previous charging state (B13), instead of resuming as `SuspendedEVSE` or ending once `TxResumptionTimeout` passed.
- OCPP 2.x emulator: an external limit that changes the power of a running transaction by more than `LimitChangeSignificance` sends `TransactionEvent` `Updated` with `ChargingRateChanged`, when it is set and when it is cleared (K11.FR.04, K13.FR.03).
- OCPP 2.x emulator: `GetCompositeSchedule` compares profiles and external limits in watts, as the meter does, and then answers in the requested unit (or the unit of the profiles): profiles in the other unit are converted instead of left out, an external limit in watts also caps an answer in amperes, and each period carries the limit and phase count of the lowest-power source.
- OCPP 2.1 emulator: a `PullDynamicScheduleUpdate` still waiting to be sent when its profile is cleared, replaced or expires is withdrawn.
- Emulator: a CALL whose answer had already arrived when the station was disconnected by hand or reset completes with that answer instead of `connection closed`, also when the station is busy; an answered OCPP 2.x `TransactionEvent` no longer stays queued for sending again. A CALL still waiting in the send queue at that moment is no longer written to the closing connection.
- OCPP 2.x emulator: a `RequestStartTransaction` with an `evseId` may claim the EVSE's reservation through its `groupIdToken` (H03.FR.04); before, only the token counted.
- OCPP 2.x emulator: a master pass token presented at an EVSE whose transaction a token of the same group started now ends all transactions with `MasterPass` (C16.FR.02); before, it stopped only that one with `Local`.
- OCPP 2.x emulator: a queued transaction event that is not valid for the connection's protocol (an event queued under 2.1, sent after a restart as 2.0.1) is dropped at once instead of holding the queue through all its retries.
- OCPP 2.x emulator: a `ReservationStatusUpdate` (`Expired`, `Removed`, `NoTransaction`) whose connection closed before it was answered is sent again after the next registration instead of being lost.
- `kirby-csms`: `power_w` of a transaction is cleared when it stops instead of keeping the last sample.
- Refusals shown in the emulator status line no longer start with `invalid argument:`; the message stands alone (`EVSE 1 does not exist`).
- Fleet terminal UI: the first station's boot events could be missing from the log when the stations connected before the UI subscribed to them.
- Emulator terminal UI: the detail and JSON popups no longer scroll past their last page.
- Emulator: a CALL from the CSMS that arrived before the answer to a station CALL could be handled after that answer and after the commands that followed it, so a scenario could clear a scripted reply before the CALL it was meant for used it. CALLs from the CSMS are now handled in the order they arrive.
- `kirby-csms`: a `connected` event (`--json`, the event stream, the event log) could show the address and protocol of a newer connection of the same station that replaced it before the event was printed. Each event now shows its own connection.
- `-v` and `--json` output of the emulator is printed in timestamp order; frame lines could come after log lines stamped later.
- `run` without `--persist` no longer prints the `--state-dir` note when the directory comes from `KIRBY_OCPP_STATE_DIR` or a configuration file.
- Scenario errors for numbers outside a field's type name the documented range (`` `evse` must be 1 or more ``) instead of Rust type names.
- `scenarios from-recording` no longer warns about the meter samples that the generated `meter` steps send; a lone sample becomes `meter` with `wh_delta = 0`.

## [0.8.0] - 2026-11-22

**The OCPP 2.1 release: both tools speak OCPP 2.1 next to 2.0.1 and 1.6J. The 2.x emulator gains the Local Authorization List, reservations, master pass, smart charging with priority and dynamic profiles, transaction limits, resumable transactions, local cost calculation with tariffs and fleets, plus fixes.**

### 0.8.0 in numbers

| Metric | Since 0.7.0 |
| --- | --- |
| 🔌 OCPP versions | 1.6J, 2.0.1 and **2.1** in both tools |
| ✨ New features | **20** |
| 🔧 Changes | **8** |
| 🐛 Fixes and hardening | **13** |

### ✨ Added

- OCPP 2.1 in the emulator: `--protocol ocpp2.1` runs the 2.x station on the `ocpp2.1` subprotocol with the official 2.1 schemas. State files, flags, `run`, `suite`, `scenarios`, `check` and `state` work as for 2.0.1, and the terminal UI shows `OCPP 2.1`. Requests only 2.1 defines and the station does not handle get refusals: `TriggerMessage` `CustomTrigger` and `SignV2G20Certificate` are `NotImplemented`, the new CSMS actions without a handler get `NotSupported`. Coverage: [docs/OCPP_2.1_CONFORMANCE.md](docs/OCPP_2.1_CONFORMANCE.md).
- OCPP 2.1 message types 5 (CALLRESULTERROR) and 6 (SEND) on the station's connection: a received SEND is validated and never answered, a received CALLRESULTERROR is logged, and a schema-invalid CALLRESULT to a station CALL is answered with a CALLRESULTERROR. On 1.6 and 2.0.1 connections both stay unknown message types.
- OCPP 2.1 in `kirby-csms`: sessions that negotiate `ocpp2.1` are validated against the 2.1 schemas and tracked like 2.0.1 sessions (`protocol` `ocpp2.1` in station objects, events and state). The 11 new station actions get canned replies; the action registry, palette and forms list the 15 new CSMS actions as raw payloads.
- Scenarios and CSMS scripts accept `ocpp_version = "2.1"` (2.x grammar; id tokens up to 255 characters with any token type). The eight 2.0.1 built-in scenarios also run as 2.1; reports carry `2.1` and JUnit class names `ocpp2.1.<name>`.
- `kirby-csms` on OCPP 2.1 sessions: station SEND messages (such as `NotifyPeriodicEventStream`) and CALLRESULTERROR frames are recorded and never answered (in the history, the CSV export and the event stream as kinds `send` and `result_error`); an invalid SEND is reported as a malformed frame. With inbound validation on, a station CALLRESULT that violates its 2.1 response schema is answered with a CALLRESULTERROR and fails the CSMS call.
- OCPP 2.0.1 and 2.1 emulator: Local Authorization List (`SendLocalList`, `GetLocalListVersion`, `LocalAuthListCtrlr`). Listed tokens authorize offline (`LocalAuthorizeOffline`) and online without `Authorize` (`LocalPreAuthorize`), take precedence over the authorization cache, and the list survives a restart. The `groupIdToken` of an entry counts for stopping a transaction with another token of the group and for the master pass. `kirby-csms` has forms for both commands on 2.x stations.
- OCPP 2.0.1 and 2.1 emulator: reservations. `ReserveNow` holds an EVSE, or any EVSE, for an `idToken` or its group, the connectors report `Reserved`, `CancelReservation` frees it, `ReservationStatusUpdate` reports `Expired` and `Removed`, and reservations survive a restart.
- OCPP 2.0.1 and 2.1 emulator: `GetReport` limits a report by component criteria and by component and variable (an omitted instance, EVSE or connector matches all), and sends it in `NotifyReport` chunks. `kirby-csms` has forms for `GetReport`, `ReserveNow` and `CancelReservation` on 2.x stations.
- OCPP 2.0.1 and 2.1 emulator: master pass (C16). A token in the group set by `AuthCtrlr.MasterPassGroupId` starts no transaction and ends all running ones with stop reason `MasterPass`.
- OCPP 2.0.1 and 2.1 emulator: smart charging (K01, K05, K08 to K13). `SetChargingProfile`, `ClearChargingProfile`, `GetChargingProfiles` with `ReportChargingProfiles`, `GetCompositeSchedule` and the profile of `RequestStartTransaction`; `SmartChargingCtrlr` in the device model; the meter follows the limit in force; profiles except `TxProfile`s survive a restart. The library API can set and clear an external limit, which sends `NotifyChargingLimit` and `ClearedChargingLimit`. `kirby-csms` has forms for the four commands on 2.x stations.
- OCPP 2.1 emulator: transaction limits (E16, F07). `maxEnergy`, `maxTime` and `maxCost` from the CSMS or from the library command `set_transaction_limit` are confirmed with `LimitSet`; a reached limit suspends charging or ends the transaction by `TxStopPoint`, a higher limit resumes it. `TxCtrlr.SupportedLimits` lists them.
- OCPP 2.1 emulator: resuming transactions. `Reset` `ImmediateAndResume` reboots the station without ending its transactions (B13), and a restart within `TxCtrlr.TxResumptionTimeout` resumes the transactions that were running (E17), both reported with `TxResumed`. `TxAllowEnergyTransferResumption` controls whether energy flows again. Off by default (`TxResumptionTimeout` 0). The `kirby-csms` Reset form offers `ImmediateAndResume` on 2.1 stations.
- OCPP 2.1 emulator: local cost calculation (I07 to I12), off by default (`TariffCostCtrlr.Enabled[Tariff]` and `Enabled[Cost]`). `SetDefaultTariff`, `GetTariffs`, `ClearTariffs`, `ChangeTransactionTariff` and driver tariffs from `AuthorizeResponse`; energy, charging time, idle time, fixed and reservation prices with stacked taxes, min and max cost; `transactionInfo.tariffId`, `costDetails` at the end and optional `RunningCost` updates; `maxCost` limits use the local cost. Tariffs with conditions are refused (`ConditionsSupported` `false`). The 2.x snapshot gains `tariff_id` and `default_tariff_id` per EVSE.
- OCPP 2.1 emulator: priority charging (K21, K22) and dynamic charging profiles from the CSMS (K28). `PriorityCharging` profiles take the place of the transaction profiles while `UsePriorityCharging` or the library command `set_priority_charging` has it on, reported with `NotifyPriorityCharging`; `Dynamic` profiles follow `UpdateDynamicSchedule` and pull `PullDynamicScheduleUpdate` every `dynUpdateInterval`. `SmartChargingCtrlr.SupportedAdditionalPurposes` and `SupportsFeature[DynamicProfiles]` report them.
- OCPP 2.0.1 and 2.1 emulator: fleet mode (`--count` above 1) headless and with `run --scenario`, with the same tagged output, per-station reports, aggregate line and JUnit file as 1.6. `kirby-ocpp-core` has `Fleet2`. On a terminal the fleet UI shows 2.x stations with the same layout and keys as 1.6.
- OCPP 2.0.1 and 2.1 emulator: `CostUpdated` is answered and the running cost is kept with the transaction; `kirby-csms` has a form for it.
- OCPP 2.0.1 conformance family: `local-list` covers `TC_D_01_CS` to `TC_D_06_CS`, `TC_D_08_CS`, `TC_D_10_CS` and `TC_C_31_CS`; `reservation` covers `TC_H_01_CS` to `TC_H_04_CS`, `TC_H_06_CS`, `TC_H_08_CS` to `TC_H_10_CS`, `TC_H_12_CS`, `TC_H_14_CS` to `TC_H_19_CS` and `TC_H_21_CS` to `TC_H_24_CS`; `get-report` covers `TC_B_16_CS` to `TC_B_18_CS` and `TC_B_54_CS` to `TC_B_56_CS`; `master-pass` covers `TC_C_14_CS`, `TC_C_45_CS` and `TC_C_49_CS`; `local-list-auth` covers `TC_D_07_CS`, `TC_C_29_CS`, `TC_C_30_CS`, `TC_C_40_CS` and `TC_C_43_CS`.
- OCPP 2.x terminal UI: the EVSE details show the reservation and the limit in force, the Station tab shows the local list and the installed charging profiles, and the actions `set external limit` (`l`) and `clear external limit` (`L`) on the EVSE tab drive the external limits. The 2.x snapshot gains `reservation`, `offered_w` and `external_limit` per EVSE and `local_list_version`, `local_list_entries` and `charging_profiles`.
- OCPP 2.1 terminal UI: the EVSE details show transaction limits, the reached limit, cost and tariff, priority charging and the default tariff; the Transaction tab has `Transaction limit...` (`i`) and `Priority charging` (`P`). The 2.x snapshot gains `priority_charging` per EVSE.
- Release archives carry a build provenance attestation; check one with `gh attestation verify <archive> --repo archhaze24/kirby-ocpp`.

### Changed

- Both terminal UIs draw labels, hints and inactive items in ANSI gray instead of bright black, so they stay readable on dark themes. With `--color never` this text is no longer dimmed.
- `kirby-csms` forms show the hint of the focused field under it.
- The lag note of a `GET /v1/events?station=ID` stream says that its count covers events of all stations lost from the shared stream.
- The state file of OCPP 2.0.1 stations is format version 2; files of version 1 still load.
- The default `kirby-csms --subprotocol` policy is `require:ocpp1.6,ocpp2.0.1,ocpp2.1`.
- `kirby-ocpp-core`: `Snapshot2` and `EvseSnapshot` no longer implement `Eq` (the snapshot carries an `f64` limit).
- OCPP 1.6 emulator: `GetCompositeSchedule` without a `chargingRateUnit` takes the unit of the profile that applies anywhere in the requested window, not only at the time of the request.
- `kirby-ocpp-core`: the 2.x typed enums carry the OCPP 2.1 values; `IdTokenType` decodes any string (`Other` keeps the text), is no longer `Copy` and lists the 2.0.1 kinds in `KNOWN` instead of `ALL`; `SignedMeterValue.public_key` and `signing_method` are optional.

### Fixed

- OCPP 1.6: `StopTransactionOnInvalidId=false` stops only the energy delivery of a transaction whose idTag the Central System refused (`SuspendedEVSE`, the transaction stays open); `MaxEnergyOnInvalidId` is the energy that may still be delivered (`0` = none). Before, the transaction was stopped after the allowance, or ran on without a limit at `0`.
- OCPP 1.6: `ReserveNow` on connector 0 no longer locks the first free connector; it keeps one connector available for the reserved idTag, which may start on any connector.
- OCPP 2.0.1: a waiting EVSE-level or connector-level `Inoperative` (answered `Scheduled`) survives a restart and applies when the transaction ends, like a station-level one; cancelling it with `Operative` is kept too.
- A timed-out `expect_call` names the action and direction of the CALL it saw in the failure evidence `actual` instead of `null`.
- `kirby-csms --subprotocol` (and the `listener.subprotocol` key) refuses names that are not RFC 6455 tokens with exit 2.
- `kirby-ocpp run` and `suite` on a 2.x station wait until the queued `TransactionEvent` messages are delivered before they disconnect, so the CSMS sees the `Ended` event; before, the run could end with the transaction still open on the CSMS.
- `kirby-ocpp suite` prints `ERROR name: reason` (not `FAIL`) for a scenario that never booted or was cut short, matching its `error` status in the report.
- `kirby-ocpp state show` prints the energy of a 2.x transaction in whole Wh.
- A schema violation of a payload that holds an `AuthorizationKey` value no longer quotes the value in the CALLERROR or CALLRESULTERROR description, the error of the call or the log.
- OCPP 2.0.1: CALLERROR descriptions are cut at 255 characters, as the specification requires.
- `kirby-ocpp` fleet runs refuse a `--report` whose per-station file names an input file, the `--junit` file or the report of another station, before connecting; before, such a file was overwritten.
- `kirby-csms` reports a connection refused by the subprotocol policy as an `auth_failed` event naming the offered names and the policy.
- `kirby-csms` terminal UI: `EVConnected` no longer clips in a narrow transaction table (`EVConn`); an untouched raw-call payload shows its hint instead of a schema error.

## [0.7.0] - 2026-11-19

**The OCPP 2.0.1 release: both tools speak OCPP 2.0.1 next to 1.6J, with a 2.0.1 station in the emulator, 2.0.1 sessions in `kirby-csms`, terminal UIs, scenarios and a conformance family for the new version, plus a round of fixes from two release reviews.**

### 0.7.0 in numbers

| Metric | Since 0.6.0 |
| --- | --- |
| 🧾 Commits | **56** in six days (14 to 19 November 2026) |
| ✏️ Lines of code | **+65.5k / −1.8k** across 388 files; Rust grew from 118.7k to **165.8k** lines |
| 🧪 Tests | **+731** tests in the `nextest` gate: 1,732 → **2,463** |
| ✨ New features | **10** |
| 🔧 Changes | **7** |
| 🐛 Fixes and hardening | **25** |

### ✨ Added

- `kirby-csms` serves OCPP 2.0.1 stations next to 1.6 stations on the same listener. A 2.0.1 session gets default replies for the 25 actions a station sends (magic id tokens as in 1.6), validates payloads against the official 2.0.1 schemas, and tracks boot data, EVSE and connector status, and transactions keyed by station and transaction id (`TransactionEvent` sequence numbers, duplicates, late events and meter readings; `state.v2` in the API). CSMS-originated 2.0.1 calls use the existing stdin, script and HTTP paths with any action name. Station ids on 2.0.1 sessions are limited to 48 characters from `identifierString` without a colon.
- `kirby-ocpp --protocol ocpp2.0.1` (`OCPP_PROTOCOL`, top-level `protocol` in the configuration file) runs a 2.0.1 station: boot with registration states, heartbeat, reconnect without a new boot, EVSE and connector status, `ChangeAvailability`, a device model with `GetVariables`, `SetVariables` and `GetBaseReport`, transactions driven by `TxStartPoint`/`TxStopPoint` (`TransactionEvent` with per-transaction sequence numbers, sampled and clock-aligned meter values, an ordered offline queue with retries per `MessageAttempts`, `GetTransactionStatus`), authorization with a cache and the offline options, `RequestStartTransaction`, `RequestStopTransaction`, `TriggerMessage`, `Reset` (boot reason `RemoteReset` or `ScheduledReset`), `UnlockConnector`, `ClearCache` and `DataTransfer`, the security events `StartupOfTheDevice` and `ResetOrReboot`, and its own state and secrets files (`state --protocol ocpp2.0.1`). Without `--ws-subprotocol` the emulator offers the token of `--protocol`. `check --protocol ocpp2.0.1` probes a 2.0.1 CSMS. Fleets and replay stay 1.6-only for now, and `--rule` and the other 1.6-only flags are refused with 2.0.1.
- Terminal UI for OCPP 2.0.1 in both tools. The emulator shows EVSEs, transactions with their charging state, a device model browser, the 2.0.1 actions and the 2.0.1 built-in scenarios. `kirby-csms` picks the action list, the forms (built from the action table, for every 2.0.1 CSMS action), the raw form, rule and fault forms by the protocol of the selected station, and shows EVSE connectors, 2.0.1 transactions, event counters and `NotifyReport` progress for a 2.0.1 station.
- Scenarios for OCPP 2.0.1: `ocpp_version = "2.0.1"` selects the 2.0.1 steps (`plug`, `start_tx` with `evse` and `id_token`, `set_variable`, `charging_state`, `wait_for tx_active`, ...; see [Scenarios](docs/scenarios.md#ocpp-201-scenarios)). `run` and `suite` run them on a 2.0.1 station, with reports and JUnit files that say `2.0.1` (classname `ocpp2.0.1.<scenario>`). Eight built-in scenarios exist for 2.0.1 under the names of their 1.6 counterparts and are chosen by `--protocol`; `scenarios list|show|validate` follow `--protocol`. A scenario for the other protocol version exits 2.
- A 2.0.1 conformance family in `conformance/v201/`: twelve scenarios (boot states, reset, remote start and stop, unlock, `TriggerMessage`, device model, availability, transaction status and retries, meter values, scripted replies) with their own `kirby-csms` script, mapped to OCPP 2.0.1 Part 6 test cases. `kirby-csms` scripts accept `ocpp_version = "2.0.1"` and report it.
- `kirby-ocpp-core` embeds the 128 official OCPP 2.0.1 JSON schemas (`SchemaRegistry::for_protocol(Protocol::V201)`, draft-06) and provides the 2.0.1 payload layer in `ocpp::v2`: 20 typed actions, a catalog of all 64 actions with their direction, and `RawAction`. Device-model secrets (`BasicAuthPassword`, `VpnPassword`, `VpnKey`, `ApnPassword`, `WebPaymentsCtrlr.SharedSecret`) are redacted in recordings, logs, reports and schema diagnostics.
- The 2.0.1 station fills the `Ended` event per `TxEndedInterval` and `TxEndedMeasurands` (periodic and clock-aligned samples, bounded), keeps the energy register of each EVSE across restarts, and takes a periodic sample on request. [OCPP 2.0.1 conformance](docs/OCPP_2.0.1_CONFORMANCE.md) lists what the 2.0.1 station and CSMS implement and where they deviate.
- `--authorization-key-encoding literal|hex` (`OCPP_AUTHORIZATION_KEY_ENCODING`, `[tls].authorization_key_encoding`) selects how the emulator turns the 1.6 `AuthorizationKey` into the Basic Auth password. `literal` (default) sends the key text; `hex` sends the decoded bytes and accepts only hexadecimal keys.
- `kirby-csms --subprotocol require:NAME,NAME` accepts a list: the first subprotocol the client offers (in the client's order) that is on the list is selected, and a client that offers none of them is refused with HTTP 400. `kirby-csms-core` has the matching `SubprotocolPolicy::RequireAny`.
- `kirby-csms` reports a binary WebSocket message from a station as a malformed-frame event (`binary WebSocket message of N bytes ignored`) instead of dropping it silently.

### Changed

- The default `--subprotocol` of `kirby-csms` is `require:ocpp1.6,ocpp2.0.1`. A station that offers `ocpp2.0.1, ocpp1.6` now gets 2.0.1; use `--subprotocol require:ocpp1.6` to keep serving 1.6 only.
- Transaction rows carry an `evse` key (`null` for 1.6) and `connector` may be `null` for a 2.0.1 transaction that has not reported one. Block-level `protocol` keys in configuration files accept `ocpp2.0.1`.
- OCPP 1.6 transaction message retries wait `TransactionMessageRetryInterval` times the number of transmissions so far (60 s, then 120 s, ...), as section 3.7.1 of the specification asks, instead of the same interval each time. The retry rounds of the offline queue follow the same rule.
- Global `kirby-csms` rules limited to a protocol are kept per protocol: `PUT /v1/rules/Authorize?protocol=ocpp1.6` and `?protocol=ocpp2.0.1` (or two `[[rule]]` blocks) now coexist instead of the second replacing the first. A global rule without a protocol and station rules stay one per action. The `GET /v1/rules` shape is unchanged. The terminal UI labels such rules `Action [protocol]` and removes only the selected one.
- `state.v2` is always present in station objects and `state` events of the HTTP API: `null` for a 1.6 station and for a 2.0.1 station that has not sent anything the state reads yet.
- SIGHUP (Unix) and closing the console window (Windows) shut both tools and their terminal UIs down like SIGTERM: WebSocket close, final state write, complete `--record` file and reports, the SIGTERM exit code. Before, they ended the process at once. The terminal UIs also shut down cleanly when the terminal itself is already gone.
- Library API: `CsmsHandle::transactions` returns `TransactionRow` values, `SchemaViolation` has a `protocol` field, `SchemaRegistry::for_protocol(Protocol::V201)` is available, `HistoryPage.frames` is `Vec<(u64, Arc<FrameEntry>)>`, `scenario::check_contract_keys` returns `Result<Option<Protocol>, String>`, the `run_scenario*` functions are generic over the sealed `ScenarioTarget`, `CsmsServer::start_initialized` and `InitError` are new, and `StationState.v2` and `TransactionId` exist.

### Fixed

- Scenario and script reports redact secrets in the evidence of every step, not only of `ChangeConfiguration`: an `AuthorizationKey` or a device-model password in `send_raw` payloads, `expect_call` matches and captured answers no longer appear in reports, JUnit files or logs.
- CSMS startup installs configured rules and event subscriptions before accepting stations. Replaced sessions keep their own protocol when matching rules and faults.
- Scenario `expect_call` keeps collecting events during other steps, so long waits do not cause false event-loss failures.
- Both tools redact `AuthorizationKey` in malformed inbound frame logs, including escaped property names. Invalid JSON is omitted unless `--show-secrets` is enabled.
- The emulator percent-encodes the station id and the `AuthorizationKey` taken from the configuration registry before they reach the connection URL, so `%` sequences in either reach the wire literally. A password given in the URL is still percent-decoded once.
- `kirby-csms` accepts, for OCPP 1.6 sessions, a Basic Auth password that holds the decoded bytes of a hexadecimal `AuthorizationKey` as OCPP-J 1.6 section 6.2.2 specifies, besides the literal key. Sessions on other subprotocols accept only the literal key.
- The emulator no longer reconnects or queues a `ReconfigurationOfSecurityParameters` event for writes that cannot change the connection: `SecurityProfile` set to the value it already has (0 or 1), and `AuthorizationKey` written while profile 0 or 3 is in force.
- Disconnects, hard resets and security reconnects publish the frames the connection had already received instead of discarding them.
- The `kirby-csms` terminal UI shows every connector row in stacked layouts (for example 110x30) when the transaction table has room to spare.
- `kirby-csms --record` writes the negotiated subprotocol of each session into its frames (`protocol`, absent when none was negotiated). `--replay` refuses a recording that names a protocol other than `ocpp1.6`; recordings without the key still replay as 1.6.
- Scenario failure reasons no longer show an unredacted `AuthorizationKey` (failed `capture`) or quote the text of an unterminated `${`. The `params` of failure evidence is bounded (long strings clipped, an oversized object replaced by `{"truncated": true, "bytes": N}`).
- JUnit output keeps the rerun elements of earlier attempts when the final attempt fails during setup.
- The control API bounds the request bodies it buffers at once (32 MiB; an excess request gets `429 too_many_requests`), and a history request copies only the frames it returns instead of the whole station history under the engine lock. Compact `ctl` output re-serializes an answer that holds a control byte between JSON tokens.
- The `kirby-csms` engine does the per-frame work (schema validation, redaction, history serialization, typed decoding for the state) outside its global lock, so one station sending large frames no longer slows every other station, the terminal UI and the HTTP API.
- OCPP 2.0.1 station: a station-level `ChangeAvailability(Inoperative)` during a transaction makes every EVSE without a transaction `Unavailable` at once (with a `StatusNotification`) and lets no new transaction start; busy EVSEs follow when their own transaction ends. Before, idle EVSEs stayed available and an EVSE that started charging afterwards could turn `Unavailable` mid-transaction. An unavailable EVSE starts no transaction at any `TxStartPoint`, and a waiting station-level request survives a restart.
- OCPP 2.0.1 station: a `BasicAuthPassword` set by the CSMS is put to use at once (A01) when the URL carries no password: after the `SetVariablesResponse` the station reconnects with the new password and keeps its registration (no new boot, queued messages kept). A password set locally applies at the next connect, as before.
- OCPP 2.0.1 station: a token of the same group stops a transaction also when the authorization cache is disabled or no longer holds the starting token, and when the transaction was started remotely with a `Central` token (C09.FR.03); the `Ended` event names the token that stopped it.
- OCPP 2.0.1 station: the `TransactionEvent` queue has a hard limit. When it is full and nothing can be thinned, `RequestStartTransaction` answers `Rejected` and a local start does not start a transaction.
- OCPP 2.0.1 station: no empty `MeterValuePeriodic` events when `TxUpdatedMeasurands` is empty, and the scenario `meter` step outside a transaction sends one `MeterValues` instead of two.
- `SetNetworkProfile` passwords, keys and the SIM PIN (`apnPassword`, `simPin`, `vpn.password`, `vpn.key`) and the `actualValue` of a secret variable in `NotifyEvent` are redacted in frame events, logs, history, recordings and reports of both tools.
- OCPP 2.0.1 sessions answer a CALL with the wrong number of elements or a non-string action, whose message id is readable, with `RpcFrameworkError` (OCPP-J 2.0.1 section 4.2.3) instead of `FormatViolation`; other broken CALLs and 1.6 are unchanged.
- Both stations skip a timer heartbeat while their previous one is unanswered, so a CSMS that stops answering no longer receives a burst of stale heartbeats when it recovers.
- A state file that exists but cannot be read (permissions, I/O error) is no longer overwritten: persistence is off for that run with a warning, in both stations. The same holds when the file belongs to a station id that differs only by case (one file on case-insensitive file systems); `state reset` then deletes nothing. On Windows, ids such as `CON`, `NUL` or `COM1` get a distinct file name.
- The secrets file of a station sits next to its state file also when the state directory path is not valid UTF-8.
- The emulator loads the system root certificates once per process instead of on every `wss://` connection attempt, and no longer reports a false pong timeout after its connection task was held up for more than one ping period.

## [0.6.0] - 2026-11-14

**The automation release: configuration files and profiles for both tools, a connection doctor, session recording and replay, scripted replies and a conformance family, a much larger HTTP control API with TLS, OpenAPI and a `ctl` client, and per-station rules and faults in `kirby-csms`.**

### 0.6.0 in numbers

| Metric | Since 0.5.0 |
| --- | --- |
| 🧾 Commits | **55** in eight days (7 to 14 November 2026) |
| ✏️ Lines of code | **+37.6k / −2.6k** across 195 files; Rust grew from 86.9k to **118.7k** lines |
| 🧪 Tests | **+402** new test functions: 1,330 → **1,732** (all run in the `nextest` gate) |
| ✨ New features | **35** |
| 🔧 Changes | **9** |
| 🐛 Fixes and hardening | **10** |

### ✨ Added

- `kirby-csms --record` writes frames from all stations to one redacted JSONL recording.
- `kirby-csms --replay FILE` sends the CALLs a CSMS recording holds to the connecting stations, in recorded order with fresh message ids and the recorded pauses, and exits with a verdict (0 passed, 1 failed, 2 invalid recording, 130 SIGINT). A `RemoteStopTransaction` is tied to the live `StartTransaction` of the same station, connector and `idTag`; a recorded transaction id is never sent, and the run fails when the live start differs, is ambiguous or missing. The file is validated before the server binds: a redacted CALL, several sessions of a station or a transaction id outside `RemoteStopTransaction` are refused. `--timeout` now also applies to a replay. See [CSMS replay](docs/csms.md#replay).
- `kirby-csms-core`: `CsmsServer::start_with` and `StartOptions` attach a recorder and an opt-in bounded `Observer` of session and transaction facts before connections are accepted; `recording::holds_redacted` is public. A recording reader now refuses a second `end` line and entries after it.
- OpenAPI document `kirby-csms-openapi.json` for the control API, included in each release archive and as a standalone release asset. A test checks route and method coverage, required path parameters and local schema references.
- `POST /v1/calls` sends a CALL to up to 64 stations selected by a station-id glob and optional protocol. Admission reserves the shared command and payload budgets before sending; the response reports each station's outcome in a bounded, stable shape.
- CSMS configuration `[[command]]` blocks run calls after a delay, at fixed-delay intervals or once per observed live connection. Connection hooks are tied to the original session; reconnects cannot receive a stale hook. Commands share the API and stdin limits, reject inline `AuthorizationKey` values and stop before station shutdown.
- Manual pages for `kirby-ocpp`, its subcommands (`kirby-ocpp-run(1)`, `kirby-ocpp-suite(1)`, `kirby-ocpp-state-show(1)`, ...) and `kirby-csms`, generated from the `--help` definitions. They ship in `man/man1/` of every release archive and are installed by the Homebrew formula. A test fails when a flag is missing from a page. See [Release archives](docs/distribution.md#release-archives).
- `kirby-ocpp --config FILE` (`KIRBY_OCPP_CONFIG`) reads settings from a TOML file and `--profile NAME` (`KIRBY_OCPP_PROFILE`) applies a `[profile.NAME]` variant. Every flag except the per-invocation ones has a key (the long flag name with `_`), grouped in tables that match the `--help` headings. Precedence: flag, environment variable, profile, file, default. Unknown keys and wrong types are errors that name the file and the key path (exit 2); relative paths resolve against the directory of the file; a password never goes into the file. See [Configuration file](docs/configuration.md#configuration-file).
- `--print-config=toml` prints the effective configuration as a file that `--config` accepts (the same text comes back when it is printed again); secrets are never printed. `--print-config` alone still prints JSON.
- `kirby-csms --config FILE` (`KIRBY_CSMS_CONFIG`), `--profile NAME` (`KIRBY_CSMS_PROFILE`), `--print-config[=json|toml]` and `--check-config`: the same file format, precedence and error style as the emulator, with tables named after the `--help` groups (`[listener]`, `[api]`, `[tls]`, `[security]`, `[behavior]`, `[output]`). `[[station]]` blocks (`id`, `auth_key_file`) and `[[rule]]` blocks (response rules and faults for all stations, `action`, `behavior`, `payload`, `times`) take effect at start; every block accepts `protocol = "ocpp1.6"`. The file never holds a secret: `api_token`, `auth_key` and `default_auth_key` are refused with the `*_file` alternative named. New `--default-auth-key-file` (`KIRBY_CSMS_DEFAULT_AUTH_KEY_FILE`) reads the default Basic Auth key from a file. `--check-config` validates the file, the profile, the flags, the key files and certificates, prints one `OK:` line and never binds a port. `kirby-csms --help` now groups the flags under headings. See [kirby-csms configuration file](docs/configuration.md#kirby-csms-configuration-file).
- `kirby-ocpp suite` selection: `--filter GLOB` and `--skip GLOB` (globs over the scenario name, repeatable), `--tag TAG` and `--skip-tag TAG` (the top-level `tags` of a scenario file are now effective; repeated `--tag` needs every tag). Applied in that order; a selection that leaves no scenario exits 2.
- `suite --retries N` (0 to 10) runs a failed scenario again on a fresh station. `status` stays the status of the last attempt; a pass after a failure is flaky: it exits 0 and shows as `FLAKY:` in the summary line, `flaky_names`, `attempts`, `flaky` and `attempt_results` in the JSON report, the properties `attempts` and `flaky` plus `<flakyFailure>` / `<flakyError>` (`<rerunFailure>` / `<rerunError>` for a final failure) in the JUnit file, with test case names unchanged.
- `suite --jobs N` (1 to 16) runs scenarios in parallel; slot 2 and up append `-2`, `-3`, ... to the station id. Reports keep the order of the selection.
- `kirby-ocpp check`: a connection doctor that tests the way to a Central System one step at a time (`url`, `dns`, `tcp`, `tls`, `websocket`, `boot`, `close`) with the connection flags of a station, prints `PASS`, `WARN`, `FAIL` or `SKIP` per step with a hint for the failures, and exits 1 when a step fails. It reports the server certificate (subject, issuer, expiry, how it was verified; a certificate that expires within 14 days warns), the selected subprotocol, the HTTP status of a refused upgrade, and the BootNotification status, interval and clock difference. `--timeout SECONDS` limits the whole check; `--json` prints one object (`schema`, `ocpp_version`, `tool_version`, `url`, `status`, `steps`). It sends one BootNotification and never touches the station state. See [Connection check](docs/emulator.md#connection-check).
- `kirby-ocpp state path|show|reset`: print the state directory or the file of a station (`path`), summarize a state file without printing secrets (`show`, also `--json`) and delete the state of one station (`reset`, with a prompt on a terminal or `--yes`). A file of a newer version is refused untouched.
- `kirby-csms` rules and faults per station and protocol. A response rule or fault can be limited to one station id and/or one protocol; a station's own fault or rule wins over a global one (faults, then schema validation, then station rule, global rule with a protocol, global rule, default answer). HTTP API (additive under `/v1`): `GET /v1/stations/{id}/rules`, `GET`, `PUT` (optional `?protocol=`) and `DELETE /v1/stations/{id}/rules/{action}`, `station` and `protocol` fields on `POST /v1/faults`, fault ids in `GET /v1/faults` (new `faults` list next to `remaining`) and `DELETE /v1/faults/{id}`; the new error code `unknown_rule`. The terminal UI forms for rules and faults have an optional station field and list station rules as `Action@station`. Caps: 1000 faults (100 per station), 1000 station rules (64 per station), 8 MiB of text each. See [Rules and faults](docs/api.md#rules-and-faults).
- `[[rule]]` blocks of the `kirby-csms` configuration file take `station` (one station id) and `protocol`; the `station` key was refused before.
- `kirby-csms` stdin commands `history`, `forget`, `rules` (`list`, `set`, `clear`) and `faults` (`list`, `inject`, `remove`, `clear`), and script steps `remove_fault`, `forget`, `history`, `rules` and `faults`; `respond`, `clear_respond` and `inject_fault` steps take optional `station` and `protocol` (`inject_fault` also `capture_id`). See [Commands on stdin](docs/csms.md#commands-on-stdin).
- Action registry in `kirby-csms-core` (`kirby_csms_core::registry`): the actions of a protocol with form fields, palette texts and the station actions that rules can target, looked up by subprotocol name. The CSMS terminal UI, the API and the commands read it instead of their own lists; no behavior change for existing actions.
- TLS for the `kirby-csms` HTTP control API: `--api-tls-cert` and `--api-tls-key` (`KIRBY_CSMS_API_TLS_CERT`, `KIRBY_CSMS_API_TLS_KEY`, keys in `[api]`) serve it over HTTPS (TLS 1.2 and 1.3, HTTP/1.1), `--api-tls-client-ca` (`KIRBY_CSMS_API_TLS_CLIENT_CA`) requires a client certificate (mutual TLS). `--check-config` loads the certificate and key. Handshakes have a 5 s deadline and are limited to 64 at a time. The `api listening` line and the `api_listening` event show `https://`. See [TLS](docs/api.md#tls).
- `suite --github-annotations` prints `::error` and `::warning` workflow commands, and `--summary-md PATH` writes a Markdown summary table, appended to `$GITHUB_STEP_SUMMARY` when that variable is set. See [Run kirby-ocpp and kirby-csms in CI](docs/ci.md).
- Scenario step `reply`: answers the next CSMS CALL(s) of a command with a scripted CALLRESULT (`result`) or CALLERROR (`error` with `code`, `description`, `details`) instead of the station's handler, with `times`, `delay_ms` and `must_fire` (fail the step when the reply was not used up). The payload is checked against the response schema when the file loads; a scripted reply wins over a response rule; unused replies are removed when the scenario ends. See [reply](docs/scenarios.md#reply).
- Conformance scenario family: 15 scenarios tagged `conformance` in `conformance/scenarios` (refused tags, `Pending` and `Rejected` boot, remote start and stop, soft and hard reset, unlock, trigger messages, configuration, reservation, charging profiles, firmware and diagnostics status sequences, meter value formats, scripted replies) and the `kirby-csms` script `conformance/csms-script.toml` that drives them: `kirby-ocpp suite conformance/scenarios --tag conformance` against `kirby-csms --script conformance/csms-script.toml`. A test runs the whole family on every build. See [Conformance family](docs/scenarios.md#conformance-family) and [Run kirby-ocpp and kirby-csms in CI](docs/ci.md#conformance-job).
- Terminal UIs (emulator and `kirby-csms`): `W` lists the commands that wait for an answer with the time since they were sent, and `x` cancels the selected one (the UI stops waiting and reports `cancelled`). In the CSMS the call is abandoned, which frees the station queue after at most the call timeout; the emulator gets the new station command `cancel_call` (`Command::CancelCall`, error `CallError::Cancelled`), which forgets the oldest unanswered call of one action and ignores its late answer. `StartTransaction`, `StopTransaction` and `MeterValues` cannot be cancelled. The footer shows `W pending` and the elapsed time of the oldest command. See [Pending commands](docs/emulator.md#pending-commands).
- Monochrome terminal UIs: `--color never` or a non-empty `NO_COLOR` draws both UIs without color, using reverse video and bold plus text markers (`i`, `+`, `!`, `x` in front of log lines and notices, `◐` for a replaced station). `kirby-csms` gets `--color auto|always|never` (`KIRBY_CSMS_COLOR`); the emulator's `--color` now applies to its UI too. See [Monochrome](docs/emulator.md#monochrome).
- `--time utc|local|none` (`KIRBY_OCPP_TIME`, `KIRBY_CSMS_TIME`, `[output] time`) sets the clock in front of event and frame lines in the terminal UI logs and in human output. The default is `utc`, the same as before; `--json` timestamps and log copy and export are unchanged.
- HTTP API history cursors and filters (additive under `/v1`): every frame of `GET /v1/stations/{id}/history` has a `cursor`, the answer has `next_cursor` and `gap`, and the new parameters `since` (a cursor), `action` (a CALL and its replies), `kind` (`call`, `result`, `error`), `direction` (`in`, `out`) and `format` select frames, page forward and poll without repeats. `limit` keeps its meaning without `since`. See [History](docs/api.md#history).
- HTTP API export: `GET /v1/stations/{id}/history?format=ndjson|csv` and the new `GET /v1/transactions` (filters `station`, `state` `active|stopped`, `since`, `limit`; `format=json|csv`). CSV follows RFC 4180, prefixes cells that start with `=`, `+`, `-` or `@` with `'` and replaces control characters. See [Transactions](docs/api.md#transactions) and [CSV](docs/api.md#csv).
- HTTP API event stream resume: `GET /v1/events` honors the `Last-Event-ID` header (and `last_event_id=`), replays the events after that id from a ring of the newest 1024 events (8 MiB), then continues live; an id that is no longer held gets an `event: resync`. See [Resume](docs/api.md#resume).
- `GET /v1/metrics`: Prometheus text exposition of stations, calls received and sent by action (a fixed label set), faults, rules, dropped history frames and events, event streams, API responses by status class, uptime and build info. See [Metrics](docs/api.md#metrics).
- `kirby-csms ctl`: a command-line client of the HTTP control API for scripts and CI (`health`, `stations`, `station`, `forget`, `call`, `bulk`, `history`, `transactions`, `rules`, `faults`, `metrics`, `events`, `export`). It prints the API's JSON, takes the token from `KIRBY_CSMS_API_TOKEN` or `--token-file` (there is no token flag), speaks HTTPS with `--ca-file` and mutual TLS with `--client-cert`/`--client-key`, follows the event stream with automatic `Last-Event-ID` resume, and exits `0` on success, `1` on an API error status, `2` on a usage error, `3` when the API is unreachable or its answer is unusable and `4` when a call was delivered but a station did not answer it. See [Command-line client](docs/api.md#command-line-client).
- Session recording for the emulator: `--record FILE` writes every frame and every command of a session to a JSON-lines file (header, `frame`, `command` and `end` lines; `schema` 1, readers ignore unknown keys and line types and refuse a newer schema), in the terminal UI, headless mode, `run` and `replay`. `AuthorizationKey` values and URL passwords are redacted before they are written, also with `--show-secrets`. The file is created `0600`, an existing one is refused unless `--record-overwrite` is given, and a recording that lost data (queue full, write error, 64 MiB limit) says why and makes the command exit 1. See [Recording and replay](docs/emulator.md#recording-and-replay).
- `kirby-ocpp scenarios from-recording FILE [-o PATH]` converts a recording into a scenario file; commands without a step and dropped details are listed as warnings and comments.
- `kirby-ocpp replay FILE` sends the CALLs the emulator originated in a recording to a CSMS again, with new message ids, the recorded pauses (`--speed`, `--no-delay`) and the transaction ids of the new StartTransaction answers; it never sends a redacted credential, and reports like `run` (`--report`, `--junit`, exit codes 0, 1, 2, 130).
- Scenario steps `start_session` and `stop_session`: version-neutral aliases of `start_tx` and `stop_tx` (the old names stay).

### Changed

- Library API: `Frame`, `CsmsEvent`, `DisconnectReason`, `SubprotocolPolicy`, `ActionGroup` and `FieldType` are `#[non_exhaustive]`, so later protocol versions can add variants without a breaking release. A `match` on them from another crate needs a wildcard arm.
- `error:CODE` in response rules and faults, and `error.code` in scenario `reply` steps, also accept `FormatViolation`, `OccurrenceConstraintViolation`, `MessageTypeNotSupported` and `RpcFrameworkError`; they are sent as spelled (`ErrorCode::from_name`, `ErrorCode::ACCEPTED_EXTRA`).
- Default names use the project name: the BootNotification model is `kirby-ocpp` (was `KIRBY`), the certificate request organization without `CpoName` is `kirby-ocpp` (was `Kirby`), the `data-transfer` scenario vendor is `kirby-ocpp`, the conformance handshake vendor is `kirby-ocpp.conformance` (was `kirby.conformance`), the built-in scenario id tag is `KIRBY-OCPP-TAG` (was `KIRBY-TAG`), the Docker image user is `kirby-ocpp` and the `build.mjs` marker file is `.kirby-ocpp-npm-dist`. Scripts that match the old vendor or model need the new values.
- A non-loopback `--api-listen` now needs `--api-tls-cert` and `--api-tls-key` besides a token: a token over plain HTTP on a non-loopback address is refused at startup (exit 2). Loopback is unchanged.
- `GET /v1/rules` gains `protocol_rules` (`[{"action","protocol"}]`, `[]` when none) so global rules limited to one protocol are visible; `PUT` and `DELETE /v1/rules/{action}` accept `?protocol=` like the per-station routes. Without it both behave as before. The rule caps are documented as covering per-station rules and global rules with a protocol.
- `active_transactions[]` items of a station object carry `evse` (`null` in OCPP 1.6), and `kirby-ocpp version --json` carries `protocol_tokens` (`["ocpp1.6"]`) next to `protocols`. The API reference now states that connector keys are opaque strings and that `state` depends on the station's protocol; the configuration reference defines the top-level `protocol` of a `kirby-csms` file and limits `transaction_ids` to OCPP 1.6.
- The `id:` of the HTTP event stream is now the number of the event in one shared log (the same on every stream, one more per event) and starts from the start time of the server in microseconds instead of 1, so that an id from an earlier run is never mistaken for a current one. `state` events are sent when the view of a station changed, for all streams together.
- `kirby-ocpp state reset` refuses, and deletes nothing, when a `.bak` copy of the state or secrets file was written by a newer version, as it already did for the files themselves.
- Terminal UI key hints match what the keys do: the emulator's footer lists the log letters (`y`, `f`, `s`, `p`) only on the Logs tab and no longer hints `Enter run` on the connector list, the `kirby-csms` footer hints `/` only on the station list (the log pane lists `s`), and both help popups document `W`, the `/` rule and the markers. Tests feed every footer hint to the key handler.

### Fixed

- Secrets: recordings mask a URL password that holds `#`, `(`, `?` or other delimiters and an `AuthorizationKey` that sits in JSON text inside a string; `--print-config` and configuration files no longer let a password through in forms such as `ws:///CP:pw@host`; CALLRESULT and CALLERROR answers of `kirby-csms` calls (HTTP API, `ctl`, stdin) mask `AuthorizationKey` values unless `--show-secrets` is set. `scenarios from-recording` skips steps that hold a masked value.
- `kirby-csms` answers a WebSocket Close frame with a Close frame; `kirby-ocpp check` reports a connection ended without a close reply as a warning and bounds the close wait by `--timeout`.
- `GET /v1/stations/{id}/history` builds JSON only for the returned page; a station id over 128 bytes is a `400` on every station route; `DELETE /v1/rules/{action}?protocol=` compares and clears the rule under one lock; the OpenAPI document lists `401`, `403` and `413`.
- `kirby-csms --replay` refuses a nested transaction id in `RemoteStopTransaction` and more than 1024 recorded starts per station; a station whose CALLs are all sent may disconnect.
- An incomplete recording keeps an existing failure exit code (130, 2) instead of replacing it with 1; the emulator's `--record` refuses the configuration, TLS and report files and their aliases like `kirby-csms` does.
- `suite` row names no longer change with `--filter` or `--tag`; the Markdown summary escapes text from the CSMS; `kirby-csms --api-token-file` reads at most 64 KiB; a missing recording is reported as unreadable, not unwritable.
- Session recordings mask URL passwords in free text and long strings, preserve queued entries on overflow, and keep existing files when a replacement run fails to start. Replay handles failed StartTransaction calls, literal `${` in action names and recordings above 10000 generated steps.
- `kirby-csms ctl` bounds event-stream reconnect failures, reports reconnects without an event id, returns exit code 4 when a bulk pattern matches no station, escapes carriage returns in errors and protects export files and temporary files from unintended replacement.
- The emulator preserves a received CALLRESULT or CALLERROR when the CSMS closes the connection immediately after replying. Conformance scripts no longer need a final pause before closing.
- Recorded CALLRESULT payloads and CALLERROR details mask nested `AuthorizationKey` values, including `GetConfiguration` replies that echo the key. The wire response is unchanged, and `--show-secrets` still opts out of frame redaction.

## [0.5.0] - 2026-11-07

**The polish release: documentation as a first-class deliverable, a stronger scenario engine, a local HTTP control API for `kirby-csms`, prepared distribution channels and a long list of hardening and usability fixes.**

### 0.5.0 in numbers

| Metric | Since 0.4.0 |
| --- | --- |
| 🧾 Commits | **91** in three days (5 to 7 November 2026) |
| ✏️ Lines of code | **+21.6k / −1.6k** across 144 files; Rust grew from 70.6k to **86.9k** lines |
| 🧪 Tests | **+283** new test functions: 1,047 → **1,330** (all run in the `nextest` gate) |
| ✨ New features | **39** |
| 🔧 Changes | **25** |
| 🐛 Fixes and hardening | **35** |

### ✨ Added

#### Scenarios and scripts

- Report vocabulary is consistent across the run, suite and fleet reports. Fleet reports and their station entries carry `scenario`, `source`, `started_at` and `duration_ms`; suite entries add `scenario` (next to `name`) and `started_at`.
- `ocpp_version` comes from each run's own report, and fleet `counts.skipped` is computed. `failed_names` and `error_names` list the two kinds of failure while `failed` keeps both.
- Emulator scenarios have variables: an optional `[vars]` table (strings, numbers, booleans) and `${name}` substitution in the string fields and JSON payloads of a step. An exact `"${name}"` keeps the JSON type, `$${` is a literal `${`, and `${station_id}` and `${index}` are built in.
- `capture = { name = "/json/pointer" }` on `send_raw`, `data_transfer` and `expect_call` steps stores a value of the answer for later steps; a missing pointer fails the step.
- `kirby-ocpp run --var NAME=VALUE` (repeatable) overrides scenario variables, also in fleet runs. A name the scenario never uses is a usage error in `run` (exit 2) and a warning in `suite`.
- Emulator scenarios have loops: `action = "repeat"` with `count` (1..=1000) and nested `[[steps.steps]]`, up to 3 levels, counters `${i}` / `${i0}` (or a custom `var`) and at most 10000 expanded steps (checked at load time). Reports and JUnit list every executed step as `name [n]` (`name [2.3]` when nested).
- Five new built-in scenarios: `heartbeat-and-status`, `metering-burst`, `data-transfer`, `security-event` and `reconnect` (see `kirby-ocpp scenarios list`).
- `kirby-ocpp suite [SOURCE...]` runs many scenarios (files, directories of `*.toml`, built-in names, `--all-builtins`) one after another, each on a fresh station. It prints a PASS/FAIL line per scenario and a summary, and supports `--report` (suite JSON), one `--junit` file with a test suite per scenario, `--fail-fast`, `--var` and a per-scenario `--timeout`.
- `kirby-csms` scripts have variables too: a top-level `[vars]` table, `${name}` substitution in `station`, `expect_status` and the JSON payloads of steps, `capture` on `call` (CALLRESULT payload) and `wait_call` (matched CALL payload), and `kirby-csms --script FILE --var NAME=VALUE`.
- `call` steps in `kirby-csms` scripts take `expect_payload = { ... }`, a JSON subset the CALLRESULT payload must contain (used with `expect_status`, not with `expect_error`).
- `kirby_ocpp_core::scenario::vars` is a public helper (`Vars`, `substitute`, `substitute_str`, `capture`) for other tools.
- Scenario and script files accept the optional top-level keys `ocpp_version` (only `"1.6"`), `schema` (only `1`) and `tags` (a list of strings, kept but not used for filtering). Other values are load errors. `evse` and `id_token` are reserved step keys.
- Every JSON report carries `schema`, `ocpp_version`, `tool_version`, `station` (not for CSMS scripts), `source`, `started_at` and a `status` string (`passed`, `failed`, `error`, `skipped`); suite and fleet reports add `counts`. Failed steps carry `action`, `params` (secrets redacted) and, for failed assertions, `expected` and `actual`. Existing fields are unchanged.
- Load errors name the file and, where the parser knows it, `path:line:column`, and suggest the closest name for an unknown action or field.

#### Control API

- `kirby-csms --api-listen ADDR` starts a local HTTP control API (JSON, plain HTTP, off by default) with `GET /v1/health`, `GET /v1/stations`, `GET /v1/stations/{id}`, `GET /v1/stations/{id}/history?limit=N`, `POST /v1/stations/{id}/calls` (same result object as the stdin commands, shared 256-command limit, 429 when full) and `DELETE /v1/stations/{id}` (forget a disconnected station).
- `GET /v1/events?station=ID` streams Server-Sent Events: one `--json` event object per message, redacted like `--json`, keep-alive every 15 s, a `note` event when the client lags, at most 16 streams (503 beyond).
- `GET /v1/rules`, `PUT`/`DELETE /v1/rules/{action}` (fixed CALLRESULT, like the `respond` script step) and `POST`/`GET`/`DELETE /v1/faults` (like `inject_fault`). Fault action names (1 to 128 bytes, no control characters), `times` and the stored-fault caps are checked identically for the API and `inject_fault` script steps.
- `--api-token` / `--api-token-file` (env `KIRBY_CSMS_API_TOKEN`, `KIRBY_CSMS_API_TOKEN_FILE`) require a bearer token. A non-loopback address needs one. Without a token, requests with an `Origin` header, `Sec-Fetch-Site: cross-site` or a non-loopback `Host` (DNS rebinding) are refused. See `docs/api.md`.
- The API caps connections (512) and the request data held by calls in flight (32 MiB). It times out slow request heads and bodies (10 s) and limits the writing of a response (60 s total, 30 s without progress; event streams end after 1 hour with a note).
- The API enables TCP keepalive, closes every connection after one response, bounds injected faults (1000 faults, `times` up to 1000000, 8 MiB) and ends event streams after the shutdown events.
- New direct dependencies: `axum` (HTTP/1 only), `hyper` and `hyper-util`.
- The API shapes are a versioned contract (`api_version` 1, in `GET /v1` and `GET /v1/health`; breaking changes will ship as `/v2`). `GET /v1` lists every route, `OPTIONS` on a known path answers `204` with `Allow` (no CORS headers by design), and every SSE message has an `id:` line (`Last-Event-ID` is ignored). Station objects and `connected` events carry `protocol` (the negotiated subprotocol, `null` if none) and `connected` events carry `remote_addr`; the same fields appear in `kirby-csms --json` and `{"cmd":"stations"}` output, and the text line reads `CP-1 connected from 10.0.0.5:4242 (ocpp1.6, profile 2)`.
- API errors have the body `{"error":{"code":"...","message":"..."}}` with stable snake_case codes (table in `docs/api.md`). A call to a station that was never seen is `404` `unknown_station`; to a known one that is disconnected, `409` `station_not_connected`.
- `POST /v1/stations/{id}/calls` answers `{"outcome":"result"|"call_error"|"timeout","ok":...,...}` without `type`, `station` and `action`; CALLERROR and timeout stay HTTP `200`. The stdin answers are unchanged.
- Transaction ids (`active_transactions[].id`, `state.transactions[].id`) are strings in the API (OCPP 2.x ids are strings); the stdin answers and `--json` lines keep numbers.

#### Whitepaper and offline behavior

- Transaction-related `MeterValues` samples taken while the station is offline (or while the transaction still has a local id) are queued instead of dropped: bounded (1000, oldest first), persisted, and sent with the real `transactionId` after the start was synchronized and before the stop. State file format 8 (`offline_samples`; older files load).
- Security profile fallback (`A05.FR.08`): after a change of `SecurityProfile` the station goes back to the previous profile (and `AuthorizationKey`) after 3 connection failures the profile can explain, queues a `ReconfigurationOfSecurityParameters` event and reconnects. Only HTTP 401/403 and client-certificate TLS alerts count, never server-certificate errors, closes, timeouts, refused TCP or DNS, so a man in the middle cannot force a downgrade. New flag `--security-profile-fallback <BOOL>` (`OCPP_SECURITY_PROFILE_FALLBACK`, default `true`). State file format 9 (`pending_profile_switch`, previous key in the secrets file; older files load).
- Client certificate alternation (`A02.FR.28`) no longer depends on a TLS alert: an HTTP 401/403 upgrade answer or a close/reset right after the TLS handshake switches between the new and the previous certificate at once, and any other failure does so after 3 in a row. A bad renewed certificate cannot strand the station.

#### Distribution

- New release target `aarch64-unknown-linux-musl` (static, built on `ubuntu-24.04-arm`) and the npm platform package `@archhaze24/kirby-ocpp-linux-arm64-musl`. The npm launcher prefers it on musl arm64 systems and falls back to it when the glibc package is missing. A release has 14 files (7 archives + 7 `.sha256`).
- Multi-arch container image `ghcr.io/archhaze24/kirby-ocpp` (`linux/amd64`, `linux/arm64`) built by the release workflow from the static musl binaries: non-root user, state volume `/data`, port 9000, both binaries (`kirby-csms` as the first argument starts the CSMS). `Dockerfile.dev` builds it from a source checkout.
- Homebrew formula and Scoop manifest templates under `packaging/` plus `.github/scripts/render-packaging.sh`; the release workflow renders them with the real checksums into the workflow artifact `packaging`.

#### Emulator CLI

- `kirby-ocpp version` prints the tool version, git commit, build date, target triple and supported protocols (`--json` gives one JSON object); `--version` stays one line. A `build.rs` embeds the commit and the date (`SOURCE_DATE_EPOCH` is honored).
- `kirby-ocpp completions <bash|zsh|fish|powershell|elvish>` prints a shell completion script (new dependency `clap_complete`).
- `version --help`, `completions --help` and `scenarios --help` no longer repeat the station flags (they still parse there); `run --help` and `suite --help` point to `kirby-ocpp --help` for them.
- `kirby-ocpp scenarios validate FILE|DIR|NAME...` parses scenarios without connecting: `ok PATH (N steps)` or the load error with the path, exit 0 or 2.
- `-v/--verbose`, `-q/--quiet` and `--color auto|always|never` (`NO_COLOR` is honored) for `run` and `suite` output, and `run --persist`.
- Connection errors carry a one-line hint: connection refused, TLS against a plain server, unknown CA, HTTP 400/401/403/404 and subprotocol refusals (with the offered subprotocol).
- `--help` groups the flags under Connection, Identity, Station, TLS, Reconnect, Fleet, Faults, Output and Scenarios.

#### Documentation

- `README.md` is a landing page; detailed pages live under `docs/` (index in `docs/README.md`): architecture, emulator, CSMS, scenarios and scripts, security, configuration reference, testing, development, distribution and the HTTP control API (`docs/api.md`).

### 🔧 Changed

- Station objects of the control API (and of `kirby-csms --json` and `{"cmd":"stations"}`) always carry every field: `remote_addr`, `vendor` and `model` are `null` while unknown, `connectors` is `{}`, `active_transactions` is `[]` and `security_events` is `0` before the engine has state; `GET /v1/stations/{id}` always has `state` (`null` without state). A key in a shape is always present; a key that is missing is unknown to this version (`docs/api.md`).
- `kirby-csms` scripts reject unknown top-level keys (they were ignored before), like emulator scenarios. The allowed keys are `name`, `description`, `vars`, `steps`, `ocpp_version`, `schema` and `tags`.
- JUnit test case names are the step's stable label (`expect_call Heartbeat out`, `start_tx c1 TAG`) instead of `<number>. <name>`, `classname` is `ocpp1.6.<scenario>`, the position moves to a test case property and each suite has properties (`ocpp_version`, `station`, `tool_version`, `source`). Duplicate labels in a suite get ` #2`.
- `StepReport` and `ScenarioReport` in `kirby-ocpp-core` have new fields; build them with `StepReport::new` and `ScenarioReport::new`.
- Headless mode, `run` and `suite` exit with code 1 when the station gives up reconnecting (`--no-reconnect`, or `--reconnect-max-attempts` used up), printing `reconnect stopped (...)` with the last connect error; before, the process idled until interrupted or timed out. A fleet exits 1 when every station gave up. The station snapshot has a new field `reconnect_stopped` (reason text or `null`) that records the give-up explicitly.
- `run` and `suite` print only the report by default; the frame and log lines need `-v` (`--json` still prints events). `-q` prints only errors and the verdict line.
- `run` is ephemeral like `suite`: it neither reads nor writes the state file unless `--persist` is given.
- A missing `--url` shows an example and names `kirby-csms --listen 127.0.0.1:9000`; an unknown `--scenario` name says so and suggests the closest built-in.
- Emulator TUI: `q` and `Ctrl-C` ask for confirmation (default No) while a scenario is running, a connector has an active transaction or the fleet has more than one station; a second `Ctrl-C` quits at once. Otherwise they quit immediately.
- Both TUIs: the footer always keeps the `? help` and `: palette` (`: actions` in the CSMS) hints, and the help popups start with a "First steps" paragraph.
- `kirby-csms` TUI: the empty state shows the listen address, a station URL to copy and, at security profile 0, a note that any peer can connect.
- `kirby-csms` prints `stations connect to ws://<host>:<port>/<prefix>/<station id>` and, for security profile 0 on a non-loopback address, a warning, after the `listening on ...` line (the hint is omitted with `--json`). Headless runs (`--no-tui`, `--script`, a pipe) print these startup lines on stdout through the ordered event queue, so `kirby-csms ... > csms.log 2>&1` always holds whole lines with `listening on ...` first; with `--json` the warning is `{"type":"warning","text":...}`. Under the TUI they stay on stderr.
- The emulator fails at startup with exit 2 when `--tls-ca`, `--tls-cert` or `--tls-key` cannot be read, when `--vendor`, `--model`, `--serial` or `--firmware-version` is longer than OCPP 1.6 allows, or when `--id` contains control or invisible characters. The message names the flag. Before, such a station retried or reconnected forever.
- A TLS trust failure reads `TLS error: ...` instead of "TLS configuration error", and a `ws://` URL against a TLS server gets the hint to try `wss://`.
- `kirby-csms` names the address when it cannot bind the listener. `CsmsEvent::Frame` copies above 64 KiB carry `{"truncated":true,"originalBytes":N}` (the history already did), which bounds the memory a stalled event consumer can pin. `malformed` events that mention `AuthorizationKey` are redacted.
- `run` and `suite` PASS lines show milliseconds below one second. `version --help` has its own `--json` text, and `--licenses` and the help use US spelling.
- Emulator TUI: the footer shows `waiting... <action>` while a command is waiting for the CSMS.
- `kirby-csms-core`: the per-station call queue limit (1024) is reserved when `call()` is made, so `QueueFull` is returned at once even when the session is blocked writing to a station that does not read. `try_inject` keeps a running byte total instead of re-serializing all faults. New `forget_if_disconnected` and `history_tail`.
- Control API connections are served by hyper itself. The request-head timeout is hyper's `header_read_timeout`, so blank lines or odd line endings no longer confuse it. `Host` also accepts `localhost.`, `[0:0:0:0:0:0:0:1]` and the bound address, and `limit=+5` is `400`.
- `kirby-csms-core`: the timeout of `CsmsHandle::call` counts from the call and so covers the time spent queued. A call that waited longer fails with `Timeout` without being written.
- `kirby-csms-core`: a call whose caller is gone (its future was dropped) no longer holds the station's queue until its own timeout. The session waits at most the default call timeout for the abandoned CALL, then writes the next one; a late answer to the abandoned one is ignored. `CsmsHandle::clear_responder` returns whether a responder was removed.
- Scenario files must be regular files of at most 1 MiB, and an existing path beats a built-in of the same name. A substitution is capped at about 1 MiB and CSMS values in failure reasons are cut to about 200 characters.
- `suite` runs a file named twice once, writes its reports on SIGINT and SIGTERM too, and keeps a signal that arrives between scenarios.
- Back-to-back CALLs of the station (queued offline samples, then their `StopTransaction`) are queued on the connection in call order; before, the order depended on the scheduler of a multi-thread runtime.
- Faster builds and tests: line-table debuginfo in the dev profile and one integration-test binary per crate (cold test build 3:07 to 1:23, warm test run 64 s to 33 s; `cargo nextest` runs the suite in about 15 s).

### 🐛 Fixed

- The control API sets `Allow` in one place, derived from the route table: only on a `405` and on the `204` answer to `OPTIONS`, as `GET, HEAD, OPTIONS` (sorted, comma and space). `401`, `403` and other answers no longer carry axum's own `Allow`.
- A repeated query parameter of the control API (`limit=1&limit=2`, `station=a&station=b`) is `400` `bad_request` instead of silently taking the last value.
- `--id .` and `--id ..` are refused (exit 2): the URL layer drops such path segments, so the station connected to the bare base path under the wrong id. `--ws-subprotocol` must be an RFC 6455 token. Non-UTF-8 percent-encoded bytes in URL credentials reach the Basic `Authorization` header unchanged, an unparsable URL in an error text loses everything before its last `@`, and the status line of a refused upgrade is sanitized and cut to 200 characters in the error.
- A secrets file that is unreadable or written by a newer build is never overwritten; the station keeps running without persisting secrets.
- The emulator keeps the queue entry of a still running offline transaction when the queue overflows, closes an unkept start with a matching stop reason, and ends delayed-reply tasks with the connection.
- A restored sample queue drops samples of a transaction that no longer exists.
- A retried `MeterValues` sample no longer arrives after the `StopTransaction` of its transaction, and a request that fails schema validation or serialization is not retried. The connection task prunes abandoned queued CALLs in amortized constant time.
- Security events stay in the persisted queue until the CSMS answered, so a restart with events in flight no longer loses them.
- A scenario is reported as `cancelled` only when a step was cut short. Scenario files load off the UI loop, and footer notices are sanitized in both TUIs.
- In `kirby-csms` scripts, `wait_call` fails at once after lost events only for waits that started before the loss.
- Stdin commands and the control API share one command executor in `kirby-csms`.
- Release tooling: the npm builder verifies archives against their `.sha256` assets, the launcher does not forward SIGINT twice on a terminal, the container image is pushed only after the GitHub release succeeded, and `latest` only moves for the highest final version.
- Windows CI test made independent of the OS send buffer size.
- Connection error text from the central system is sanitized in every stderr line and in the fleet report. `run` and `suite` end with `connection lost: ...` (exit 1) when the link is gone for good while a scenario runs, and the headless give-up check no longer mistakes a short deliberate disconnect for it.
- Ctrl-C inside a form or browser asks before quitting when work would be lost, and declining brings the view back; it no longer replaces another open question. `q` also confirms the quit question, a notice takes the footer line before the `waiting...` marker, and the marker clears when the connection drops.
- `kirby-ocpp version` reports a commit only for a checkout of this workspace (not an enclosing repository), and rebuilds on worktrees and packed refs.
- Connection hints: 401 and 403 point to the credentials and the security profile, a missing client certificate to `--tls-cert`/`--tls-key`, a name mismatch to `--tls-server-name`.
- `run` notes an ignored `--state-dir`, and `scenarios validate` checks a repeated file once, warns about a scenario name used twice and notes skipped non-regular `*.toml` entries. The `kirby-csms` TUI builds the example station URL correctly for addresses without a port and for IPv6.
- Scenario and script reports and JUnit output redact an `AuthorizationKey` value in the expected and actual payloads and in the failure reason, not only in `params`. Script reports show resolved `params`.
- A scenario or script written for a later `schema` or another `ocpp_version` fails with the version message even when it uses newer keys; `schema`, `ocpp_version` and `tags` of the wrong type and the reserved `evse` and `id_token` step keys get dedicated messages. `kirby-csms --script` reads files with the same size limit and regular-file check as scenarios.
- Stderr and stdout lines of the emulator are no longer interleaved mid-line when both go to one pipe, the last connection error survives a lagging event stream when the emulator gives up, and the generic `BootNotification accepted` line is gone (the boot handler's own line stays). The invisible and bidirectional marks U+200B to U+200F, U+061C and U+FEFF count as unsafe in station ids, fault actions and printed text.
- `expect_call` with `direction = "in"` sees CALLs that arrive between the connection and the start of the scenario (`run`, `suite` and fleet runs subscribe before they connect), and a raw `BootNotification` logs its result again.
- Shell completion matches `--help` (no station flags under `version`, `completions` or `scenarios`), `--print-config` works with unreadable TLS files, and the final `error:` line no longer overtakes queued output.
- `--var` numbers keep their written form inside text (`1.50` stays `1.50`); an exact `"${n}"` stays typed. An empty step `name` uses the derived label, and `expect = {error = true, ...}` combined with `status` or `payload` is a load error.
- `--report` and `--junit` paths are checked before the run (exit 2 for identical paths, a scenario file, a missing or unwritable directory) and written atomically. JUnit suites of setup errors carry `source` and `time`, and invisible characters are removed from JUnit names.
- `kirby-csms` scripts match and capture the payload of station CALLs above 64 KiB (read from the frame history; the step fails with `payload truncated (N bytes)` if the history no longer holds the frame). A `respond` step needs a table payload (checked at load). A connection refused for an invalid station id (over 128 bytes, control characters, empty) is reported as `auth_failed` with `station: null`; `kirby-csms-core` exports `event_frame`. `note:` prefixes the `stations connect to ...` line.
- Both TUIs: help popups wrap to the terminal width and the first-steps text says the station connects at startup. `AuthorizationKey` fields are masked while typing, long form errors wrap and the input-cap notice is no longer hidden by another error. Long station ids are shortened in the middle, the too-small notice reads `need WxH, have WxH`, the `errors` log filter no longer includes warnings, and a disconnected CSMS station's transaction counter is dimmed.
- JUnit test case names stay unique when an explicit label looks like a generated ` #N` one, and the `classname` has no control characters. Did-you-mean suggestions are bounded in time and length, and error positions inside a multi-byte character no longer drop the line and column.

### 🔒 Security

- TUI forms (both programs): DataTransfer `vendorId`, `messageId` and `data` are length-checked inline (255 characters, 50 characters, 64 KiB). Every field takes at most 256 KiB, with a visible notice when input was dropped.
- ChangeConfiguration values and DataTransfer `data` keep leading and trailing spaces. `kirby-csms` asks before a ClearChargingProfile with no filter, which clears every profile.
- The emulator's log export tightens an existing file to mode 0600 before writing and refuses a symlink.
- `kirby-csms --auth-keys-file` warns when the file is shared, ignores a UTF-8 BOM, keeps trailing spaces of a key and refuses a file over 1 MiB.
- `--log-file` is created with mode 0600 on unix.
- `kirby-csms-core` caps sockets in the TLS/WebSocket handshake (`max_pending_handshakes`, 1024) and bounds the per-station CALL queue (`CsmsError::QueueFull`).
- Station-supplied text in the CSMS state is cut to 255 characters, and station ids with bidi or line-separator characters are refused with HTTP 400.

## [0.4.0] - 2026-11-05

**kirby-csms joins kirby-ocpp: a full central system for your terminal, the OCPP 1.6 Security
Whitepaper on both sides, and a much harder, faster, better tested code base.**

### 0.4.0 in numbers

| Metric | Since 0.3.0 |
| --- | --- |
| 🧾 Commits | **39** in four days (2 to 5 November 2026) |
| ✏️ Lines of code | **+29,821 / −851** across 197 files; Rust grew from 43.0k to **70.6k** lines |
| 🧪 Tests | **+324** new test functions: 723 → **1,047** (1,049 tests in the full gate) |
| ✨ New features | **24** |
| 🔧 Changes | **9** |
| 🐛 Fixes and hardening | **30** |

### ✨ Added

#### kirby-csms: a standalone OCPP 1.6J central system

New binary `kirby-csms` (default listen `0.0.0.0:9000`) and the new crates `kirby-csms-core`
(the engine, usable as a library) and `kirby-csms-tui`.

- Multi-station engine: stations connect to `ws(s)://host:port/<any prefix>/<station id>`, with a
  bounded per-station frame history (entry and byte caps) and an event stream.
- Per-station state read model: boot information, connectors, transactions with meter readings,
  security events, log and firmware status, installed certificates.
- Typed, schema-checked commands for every central-system action, the Security Whitepaper ones
  included, plus a raw `call` for anything else.
- Scripted replies: response rules, fault injection and custom responders, to test how firmware
  copes with a misbehaving central system.
- Validation of inbound CALLs against the bundled OCPP schemas, answered with the right
  CALLERROR code (`--validate-inbound`, on by default).
- Server-side WebSocket ping/pong watchdog (`--ping-interval`, `--pong-timeout`).
- Connection security profiles 1 to 3: Basic Auth (`--auth-key`, `--auth-keys-file`), TLS and
  mutual TLS with the certificate CN equal to the station id.
- Headless mode: `--json`, `--log-file`, JSON-lines commands on stdin, TOML `--script` with
  `--report` and `--junit`, documented exit codes.
- Terminal UI: station list and details, merged or per-station log, command forms for every
  action, response rules and security forms.
- Shipped next to `kirby-ocpp` in every release archive and as the npm package
  `kirby-csms`.

#### OCPP 1.6 Security Whitepaper (edition 4) on the emulator

- 11 new messages with the 22 official schemas: `CertificateSigned`, `DeleteCertificate`,
  `ExtendedTriggerMessage`, `GetInstalledCertificateIds`, `GetLog`, `InstallCertificate`,
  `LogStatusNotification`, `SecurityEventNotification`, `SignCertificate`,
  `SignedFirmwareStatusNotification`, `SignedUpdateFirmware`.
- Certificate store with OCSP-style certificate hashes and `CertificateStoreMaxLength`.
- Security profiles 0 to 3 on the station: Basic Auth with `AuthorizationKey`, TLS, mTLS, upgrade
  rules, optional downgrade (`AllowSecurityProfileDowngrade`) and a reconnect after every change
  of security parameters.
- Client certificates: `SignCertificate` / `CertificateSigned` with chain checks, repeat with
  back-off (`CertSigningWaitMinimum`, `CertSigningRepeatTimes`) and alternation between the new
  and the previous certificate.
- Security events: queued, persisted and reported, including TLS version, cipher suite and
  certificate failures, reported once per series of failed attempts.
- `AdditionalRootCertificateCheck`: central system root rotation signed by the old root, with a
  fallback until the first successful connection (`--additional-root-certificate-check`).
- `AllowCentralSystemTLSWildcards`: wildcard server certificates are rejected unless allowed.
- `GetLog` and `SignedUpdateFirmware` simulated with their status notifications.
- Emulator TUI actions and the scenario steps `request_certificate` and `security_event`.

#### Reports and secrets

- JUnit XML for scenario runs: `kirby-ocpp run --junit`, single station and fleet.
- The `AuthorizationKey` is redacted in recorded frames (logs, TUI, `--json`, history);
  `--show-secrets` turns it off.

#### Release engineering

- Release notes are taken from this file by the release workflow; a release without notes fails
  early, also in dry runs.
- Tag and Cargo version must match; prerelease tags (`v1.2.3-rc.1`) publish as GitHub prereleases.
- Every crate ships a `LICENSE`; the library crates have their own README and crates.io metadata.

### 🔧 Changed

- State file format 3 → 7 (older files still load).
- `StopTransactionOnInvalidId` and `MaxEnergyOnInvalidId` now follow the spec: they apply to the
  `StartTransaction` answer, not to `Authorize`. `StopTransactionOnInvalidId` defaults to `true`.
- The central system answers an unknown action with `NotImplemented` instead of `NotSupported`.
- `kirby-ocpp --json` implies headless mode, and `--log-file` also works with the TUI.
- Bounded memory everywhere it was unbounded: TUI logs (byte budget, large frames truncated),
  CSMS history, script backlog, scenario frames, stdout and log-file queues.
- `GetCompositeSchedule` is bounded to 7 days and 1,000 periods.
- OCPP schema attribution now points to the official Open Charge Alliance downloads
  (CC BY-ND 4.0); the bundled files are byte-identical to them.
- Faster builds and tests: line-table debuginfo in the dev profile and one integration-test
  binary per crate (cold test build 3:07 → 1:23, warm test run 64 s → 33 s on a
  development machine; `cargo nextest` runs the suite in about 15 s).
- Windows CI test made independent of the OS send buffer size.

### 🐛 Fixed

#### Station

- Energy was credited with a stale "charging" flag after status changes.
- A `Stopping` transaction restored from disk was reported with the date 1970 or lost when two
  connectors shared one transaction id.
- Failed queued `StartTransaction` / `StopTransaction` messages were never retried; the offline
  queue is now retried and capped at 1,000 entries.
- `GetDiagnostics` and `UpdateFirmware` shared one status queue, so firmware updates never
  reported `Installed`.
- Clock-aligned `MeterValues` starved connectors on stations with more than 16 connectors.
- A pending `ChangeAvailability` could stay stuck after a start that never happened.
- `RemoteStartTransaction` ignored a parent id tag that only the central system's `Authorize`
  answer carried.
- Periodic samples stopped while a transaction was suspended; intervals above 24 h sampled every
  24 h; an online sync forced a resend of all status notifications.
- Stale firmware and diagnostics status after a disconnect.
- The `WebSocketPingInterval` key was stored but unused.
- A write that never completed could hang the connection: writes now time out.
- Messages from the central system are limited to 4 MiB; a huge `--call-timeout-ms` no longer
  panics.
- A05.FR.01: setting the current security profile again is rejected as the whitepaper demands.
- Overlapping `SignCertificate` requests could restore a stale private key.

#### Central system

- A dropped `call` future freed the outstanding-CALL slot early.
- `max_stations` could be exceeded by parallel handshakes.
- An empty configured key accepted an empty password.
- The `--timeout` of `--script` could overflow and panic.

### 🔒 Security hardening

- Unbounded memory growth from unauthenticated stations closed (byte caps, action key length,
  station id limits).
- Text sent by the other side (station ids, payloads, reasons, certificate subjects) is
  sanitized before it reaches terminals, logs and reports; C1 controls and bidi controls
  included. A station can no longer forge lines in a script report.
- Secrets stay out of output: URL passwords (`--url`, `--help`, environment echo), `--auth-key`
  in clap errors, `AuthorizationKey` in schema error messages and `Debug` output.
- Certificate checks: a self-signed root needs a valid signature, a `CertificateSigned` chain
  must be signed link by link, wildcard server certificates are rejected by default.
- The secrets file is written before the state file and a corrupt one is moved aside to `.bak`
  instead of being overwritten.
- Release workflow: least-privilege token permissions, third-party actions pinned to commit
  SHAs, no expression injection into shell steps, tag/version check.
- The npm launcher forwards signals to the native binary, and `npm/build.mjs` refuses to wipe
  directories that are not its own output.

### 🛟 Reliability

- A closed stdout (`| head`) no longer kills a run before its JUnit report is written.
- An unread stdout or a stalled log file no longer blocks the process or the log file.
- A clipboard helper that never exits no longer blocks the exit of the TUI.
- SIGTERM during `kirby-csms --script` still writes the JUnit report.
- A scenario `lagged` failure no longer sticks for the rest of the run.

[Unreleased]: https://github.com/archhaze24/kirby-ocpp/compare/v0.9.0...HEAD
[0.9.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/archhaze24/kirby-ocpp/compare/v0.3.0...v0.4.0
