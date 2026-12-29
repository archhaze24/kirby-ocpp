# kirby-csms

`kirby-csms` is an OCPP 1.6J, 2.0.1 and 2.1 central system (CSMS) for testing charge point firmware and running load tests: it accepts any number of stations, answers their CALLs with canned replies, prints every frame and sends commands to stations. It opens a terminal UI on an interactive terminal and runs headless otherwise.

Contents: [Quick start](#quick-start) · [Common tasks](#common-tasks) · [Connecting stations](#connecting-stations) · [How the CSMS answers](#how-the-csms-answers) · [What the CSMS tracks](#what-the-csms-tracks) · [Output](#output) · [Terminal UI](#terminal-ui) · [Web UI](#web-ui) · [Commands on stdin](#commands-on-stdin) · [HTTP API](#http-api) · [Response rules and fault injection](#response-rules-and-fault-injection) · [Scheduled commands and connection hooks](#scheduled-commands-and-connection-hooks) · [Signing CA](#signing-ca) · [Relay to an upstream CSMS](#relay-to-an-upstream-csms) · [Recording](#recording) · [Replay](#replay) · [Headless mode, signals and exit codes](#headless-mode-signals-and-exit-codes) · [Use as a library](#use-as-a-library) · [Related pages](#related-pages)

## Quick start

```sh
kirby-csms --listen 0.0.0.0:9000                          # terminal UI on a terminal, headless otherwise
kirby-csms --listen 127.0.0.1:0 --json --subprotocol omit # free port, JSON lines
kirby-csms --tls-cert cert.pem --tls-key key.pem          # wss://
kirby-csms --script suite.toml --junit junit.xml --timeout 120
echo '{"station":"CP-1","action":"Reset","payload":{"type":"Soft"}}' | kirby-csms
```

Point a station at it, for example the emulator:

```sh
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-1
```

Every flag and its `KIRBY_CSMS_*` variable is in [configuration.md](configuration.md). Precedence: command-line flag, then environment variable, then the configuration file, then the default. A TOML file keeps a whole setup (flags, `[[station]]` keys, `[[rule]]` response rules and faults) in one place: `--config FILE`, `--profile NAME`, `--print-config`, `--check-config`, see [kirby-csms configuration file](configuration.md#kirby-csms-configuration-file).

## Common tasks

| Task | How |
| --- | --- |
| Watch a station boot and send it commands by hand | Start `kirby-csms` in a terminal ([Terminal UI](#terminal-ui)) or with `--web` ([Web UI](#web-ui)) |
| Inspect a 2.x station's device model | In the [terminal](#ocpp-2x-stations), press `b` to request a report and `v` to browse it. In the [web UI](#web-ui), open *Overview* and find *Device report*. |
| Make `Authorize` or a transaction start fail | Use a [test token](#test-tokens) such as `BADTAG`, or set a [response rule](#response-rules-and-fault-injection) |
| Answer the next CALL wrongly, late or not at all | [Inject a fault](#response-rules-and-fault-injection) (`call_error`, `silence`, `close`, `invalid_payload`, `result`) |
| Check a station in CI | `--script FILE` (or a directory of scripts) with `--junit`, see [CSMS scripts](scenarios.md#csms-scripts), [Script suites](scenarios.md#script-suites) and [Headless mode](#headless-mode-signals-and-exit-codes) |
| Test a charging station with the 1.6J or 2.x checks | `--script conformance/station/v201` (or `v16`, `v21`) with `--var station=<id> --skip-tag variant`, see [Station checks](scenarios.md#station-checks) |
| Drive the CSMS from another program | JSON lines on [stdin](#commands-on-stdin), the [HTTP API](api.md), [`kirby-csms ctl`](api.md#command-line-client) or its [MCP server](api.md#mcp-server) |
| Watch the traffic between stations and a real CSMS | [`--upstream URL`](#relay-to-an-upstream-csms) |
| Repeat the commands of a recorded session | [`--record`](#recording), then [`--replay`](#replay) |
| Issue station certificates | [`--signing-ca-cert` and `--signing-ca-key`](#signing-ca) |
| Test TLS, Basic Auth or mutual TLS | [security.md](security.md) |
| Embed the engine in Rust tests | [Use as a library](#use-as-a-library) |

## Connecting stations

**URL and station id.** Stations connect to `ws(s)://HOST:PORT/<any prefix>/<station id>`. The station id is the last path segment: 1 to 128 bytes after percent-decoding, without control characters, line separators or bidi overrides, and not `.` or `..`. A URL without such an id is refused with HTTP 400 and reported as an `auth_failed` event with `station` `null` and the reason `refused: no valid station id in the URL path (1 to 128 bytes, no control characters)`.

**Subprotocols.** `--subprotocol` sets the WebSocket subprotocol policy:

| Policy | Effect |
| --- | --- |
| `require:ocpp1.6,ocpp2.0.1,ocpp2.1` | Default. One listener serves all three versions; a client that offers several gets the one it lists first |
| `require:NAME` | Refuse clients that do not offer `NAME` |
| `require:A,B` | Select the first offered name that is on the list; refuse if none is |
| `select:NAME` | Always select `NAME` |
| `omit` | Select nothing |
| `reject` | Refuse every upgrade |

A session that negotiated no subprotocol, or a name the build does not know, is handled as OCPP 1.6. A connection the policy refuses gets HTTP 400 and an `auth_failed` event with the station id of the URL and the reason `refused: no acceptable subprotocol (offered: <names>; policy: <policy>)`; the offered names are cleaned of control characters and cut at 200 characters.

**OCPP 2.x station ids.** On a 2.0.1 or 2.1 session the id must also be 1 to 48 characters from `a-z A-Z 0-9 * - _ = + | @ .` (OCPP-J §3.1.1: no colon, because the colon separates user and password in Basic Auth). Any other id is refused with HTTP 400 and an `auth_failed` event with `station` `null` and the reason `refused: station id is not valid for ocpp2.0.1 (1 to 48 characters from a-z A-Z 0-9 * - _ = + | @ .)` (`ocpp2.1` on a 2.1 session). This check runs before the credentials: a bad id is a 400 whatever the credentials are, and bad credentials for a valid id stay a 401. The same id is accepted on `ocpp1.6`.

**Reconnects.** A second connection with the same id replaces the first one; the old one shows as "replaced". When the new connection negotiated another protocol than the old one, the station's tracked state starts afresh (the library emits `StateChanged`), because a 1.6 connector map next to a 2.0.1 transaction list would mislead; a reconnect on the same protocol keeps the state. At security profile 0 nothing authenticates the new connection, so anybody who can reach the listener can take over a live station's id: use a security profile or a firewall ([security.md](security.md)).

**Authentication.** TLS, security profiles and keys: [security.md](security.md). Basic Auth accepts the configured key literally on every protocol. Sessions handled as OCPP 1.6 also accept nonempty, even-length hex keys as decoded bytes (either hex case), as OCPP-J 1.6 §6.2.2 requires for a 40-digit key; sessions on 2.x accept only the literal form. Binary passwords need not be UTF-8; their authentication challenge omits the UTF-8 charset hint.

What the CSMS answers once a station is connected: [How the CSMS answers](#how-the-csms-answers).

## How the CSMS answers

For each CALL from a station the CSMS applies, in this order: a matching [fault](#response-rules-and-fault-injection); on 2.x sessions the [registration gate](#registration-gate); [schema validation](#validation-and-unknown-actions); a matching [response rule](#response-rules-and-fault-injection); the [default reply](#default-replies). The full order of faults and rules is in [Response rules and fault injection](#response-rules-and-fault-injection).

### Default replies

Every default reply validates against the response schema of the session's version. OCPP 2.0.1 sessions answer the 25 actions a station may send; OCPP 2.1 sessions answer the 36 actions a 2.1 station may send as a CALL.

| Action | Reply |
| --- | --- |
| `BootNotification` | `Accepted`, `currentTime`, `interval` = `--heartbeat-interval`. Always `Accepted` unless a rule or fault changes it; after a `Pending` or `Rejected` answer on 2.x the [registration gate](#registration-gate) applies |
| `Heartbeat` | `currentTime` |
| `Authorize` | `idTagInfo` (1.6) or `idTokenInfo` (2.x) by [test token](#test-tokens) |
| `StartTransaction` (1.6) | `transactionId` from `--transaction-ids` (default `fixed:123`) and `idTagInfo` by [test token](#test-tokens) |
| `TransactionEvent` (2.x) | `idTokenInfo` by [test token](#test-tokens) when the request carries an `idToken`, otherwise `{}`. The answer depends only on the request, so a retried or duplicated event gets the same answer |
| `DataTransfer` | `Accepted` with `data` `pong` for the vendor id `kirby-ocpp` and ids that start with `kirby-ocpp.`; `UnknownVendorId` for every other vendor (all versions) |
| `SignCertificate` | `Accepted`; with a [signing CA](#signing-ca) a `CertificateSigned` follows |
| `Get15118EVCertificate`, `GetCertificateStatus` (2.x) | `Failed` (no ISO 15118 backend) |
| `NotifyEVChargingNeeds` (2.x) | `Rejected` on 2.0.1; `NoChargingProfile` on 2.1 (no profile follows; on 2.1 `Rejected` makes the station end the transaction) |
| `NotifyEVChargingSchedule` (2.x) | `Rejected` |
| `OpenPeriodicEventStream`, `PullDynamicScheduleUpdate` (2.1) | `Accepted` |
| `VatNumberValidation` (2.1) | `Accepted` with the `vatNumber` (and `evseId`) of the request |
| `GetCertificateChainStatus` (2.1) | `Failed` for each certificate asked about (no PKI backend) |
| `BatterySwap`, `ClosePeriodicEventStream`, `NotifyDERAlarm`, `NotifyDERStartStop`, `NotifyPriorityCharging`, `NotifySettlement`, `ReportDERControl` (2.1) | `{}` |
| every other station action (`StatusNotification`, `MeterValues`, `StopTransaction`, `NotifyReport`, `SecurityEventNotification`, ...) | `{}` |

`NotifyPeriodicEventStream` is a one-way OCPP 2.1 message (SEND), not a CALL, and is not handled: a CALL of that name gets `NotSupported`.

### Test tokens

The idTag (1.6) or `idToken.idToken` (2.x) selects the authorization status:

| Token | 1.6 `Authorize` | 1.6 `StartTransaction` | 2.x `Authorize` and `TransactionEvent` |
| --- | --- | --- | --- |
| `BADTAG` | `Blocked` | `Accepted` | `Blocked` |
| `BLOCKSTART` | `Accepted` | `Blocked` | `Blocked` |
| `INVALIDAUTH` | `Invalid` | `Accepted` | `Invalid` |
| `INVALIDSTART` | `Accepted` | `Invalid` | `Invalid` |
| `CONCURRENTAUTH` | `ConcurrentTx` | `Accepted` | `ConcurrentTx` |
| `CONCURRENTSTART` | `Accepted` | `ConcurrentTx` | `ConcurrentTx` |
| `EXPIREDAUTH` | `Accepted` with an `expiryDate` in the past | `Accepted` | `Expired` |
| `EXPIREDSTART` | `Accepted` | `Accepted` with an `expiryDate` in the past | `Expired` |
| `PARENTAUTH`, `PARENTAUTH2` | `Accepted` with `parentIdTag` `PARENTTAG` | `Accepted` | `Accepted` with `groupIdToken` `PARENTTAG` |
| any other value, and on 2.x any token of type `NoAuthorization` | `Accepted` | `Accepted` | `Accepted` |

### Validation and unknown actions

Inbound CALLs are validated against the schemas of the session's version by default (`--validate-inbound`; OCPP 2.0.1 and 2.1 sessions against the schemas of their own version). An invalid payload gets a CALLERROR and is not tracked:

| Version | Error codes |
| --- | --- |
| OCPP 1.6 | `OccurenceConstraintViolation`, `TypeConstraintViolation`, `PropertyConstraintViolation`, `FormationViolation` |
| OCPP 2.0.1, 2.1 | `OccurrenceConstraintViolation`, `TypeConstraintViolation`, `PropertyConstraintViolation`, `FormatViolation` |

A fault on the same action wins over validation; unknown actions are not checked.

Actions a charge point may not send get a CALLERROR: `NotSupported` for action names the session's protocol defines, `NotImplemented` for the rest. On a 2.0.1 or 2.1 session `Reset` is `NotSupported`, and `Foo` or the 1.6 action `StartTransaction` is `NotImplemented`.

OCPP 2.1 sessions are checked against the 2.1 schemas and the 2.1 action list (91 actions, 27 more than 2.0.1) and are otherwise handled and tracked like 2.0.1 sessions; the station's `protocol` and `state.v2.protocol` read `ocpp2.1`. A script can declare `ocpp_version = "2.1"` ([CSMS scripts](scenarios.md#csms-scripts)), and [`--replay`](#replay) replays 2.0.1 and 2.1 sessions as well.

### Registration gate

OCPP 2.0.1 and 2.1 sessions (B02.FR.09, B03.FR.07). Each session remembers the status of the last BootNotification answer it actually sent (the canned `Accepted`, a rule or a fault payload):

- After `Pending`, every CALL other than `BootNotification`, `NotifyReport` and the messages the server asked for with a `TriggerMessage` sent in that `Pending` window gets CALLERROR `SecurityError` (`the BootNotification was answered Pending; send BootNotification first`).
- After `Rejected`, every CALL other than `BootNotification` does.
- An `Accepted` answer opens the session again. A session that has not booted yet (a reconnect of an accepted station) is not gated.

A fault on the action is applied before the gate; rules and validation come after it. OCPP 1.6 sessions are not gated. Library users switch the gate off with `CsmsConfig::registration_gate = false`.

## What the CSMS tracks

**Station state.** State tracking follows the protocol of the session. For OCPP 2.0.1 and 2.1 the station's `state` keeps the shared fields (boot info, last heartbeat, security events) and a `state.v2` section:

- EVSEs and their connectors from `StatusNotification` (and from a `NotifyEvent` that reports `Connector` `AvailabilityState`); connector keys read `<evse>/<connector>`.
- Transactions from `TransactionEvent`, keyed by their station-made id (at most 36 characters). A repeated `seqNo` counts as a duplicate and changes nothing else; events may arrive late or out of order, optional fields that an event omits keep their value, and an event after `Ended` never reopens a transaction.
- The latest meter readings per EVSE from `MeterValues`, and counters.
- The latest [device report](api.md#device-report) from `NotifyReport` in `state.v2.last_report`. The CSMS keeps up to 2,000 variable attributes per station and flags missing parts and truncated data. It omits credential variables and hides `WriteOnly` values even with `--show-secrets`.
- The last charging needs per EVSE from `NotifyEVChargingNeeds` (`state.v2.ev_charging_needs`: requested energy transfer, control mode, departure time, a short summary of the AC, DC and V2X parameters, and the answer).
- On OCPP 2.1, `state.v2.v21`: the last settlements and VAT numbers, the DER alarm in force, the running DER controls, the open periodic event streams and the last `BatterySwap` events (bounded lists).

**Certificates.** The shared `certificate_request` holds the latest `SignCertificate`, including `certificate_type` on 2.x and `request_id` on 2.1. Both are `null` when absent. The `installed_certificates` entries come from `GetInstalledCertificateIds`, grouped by requested `certificateType` on 1.6 and by certificate type in the answer on 2.x. A 2.x request without types sets an entry for every type the protocol defines. Missing types get `NotFound` with no hashes. A `V2GCertificateChain` lists its leaf first, then the sub-CA certificates.

**Inferred stops.** When a new transaction starts on the same connector (1.6) or EVSE (2.x), the CSMS marks the previous one stopped with `inferred_stop` set to `new_transaction`. On 1.6 a connector reporting `Available` also implies a stop (`available`). A boot alone ends nothing. The terminal transaction details and the web transaction tables show why the CSMS inferred the stop. For an inferred stop the terminal labels the cost `last reported`. When the station sends its own stop report, the CSMS completes the record and clears `inferred_stop`. An offline station shows no power for its transactions. See [OCPP 1.6J conformance](OCPP_1.6J_CONFORMANCE.md#csms-engine-behavior-kirby-csms-core) and [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#csms-side-kirby-csms).

**History and limits.**

- Per station the server keeps the last `--history-cap` frames (default 1000, also capped at 8 MiB of text; a frame above that cap is kept as the marker `{"truncated":true,"originalBytes":N}`) and the last `--transaction-history-cap` stopped transactions (default 100).
- Frame events (`--json`, the HTTP event stream, `CsmsEvent::Frame`) carry the same marker for a frame above 64 KiB, so a stalled event consumer cannot hold large frames. Scripts (`wait_call` with `payload_contains` or `capture`) still see the full payload: it is read from the station's history. If the history no longer holds it, the step fails with `payload truncated (N bytes)` instead of waiting for the timeout.
- Malformed text that is valid JSON with a broken OCPP envelope is shown as re-serialized JSON with the value of an `AuthorizationKey` entry replaced by `***`; text that is not valid JSON is shown as `<redacted: invalid JSON>` (both unless `--show-secrets`).
- Station records are never evicted automatically; `F` in the terminal UI, `forget` on stdin, `DELETE /v1/stations/{id}` or `CsmsHandle::forget` removes a disconnected station.

## Output

The first output line is the listen address, so `--listen 127.0.0.1:0` works in tests:

```text
listening on ws://127.0.0.1:41234
{"type":"listening","addr":"127.0.0.1:41234","url":"ws://127.0.0.1:41234"}   (with --json)
```

Up to three startup lines follow:

| When | Line |
| --- | --- |
| Security profile 0 on a non-loopback listen address | `warning: security profile 0 on a non-loopback address: any peer can connect and take over a station id; see docs/security.md` (with `--json`: `{"type":"warning","text":"security profile 0 on a non-loopback address: ..."}`) |
| Without `--json` | `note: stations connect to ws://<host>:<port>/<prefix>/<station id>`; an unspecified listen host (`0.0.0.0`, `::`) is shown as `<this-host>` |
| With `--upstream` (also with `--json`) | `note: stations are relayed to wss://csms.example.com/ocpp/<station id>` |

In headless runs (`--no-tui`, `--script`, a pipe) these lines go to stdout through the same ordered queue as the events, so each line is whole and `listening on ...` is always first, also when stderr is redirected into the same file (`kirby-csms ... > csms.log 2>&1`). Under the terminal UI they go to stderr before the screen opens. Errors always go to stderr.

Then one line per event:

| Event (`"type"`) | Text line | Notes |
| --- | --- | --- |
| `connected` | `HH:MM:SS.mmm CP-1 connected from 10.0.0.5:4242 (ocpp1.6, profile 2)` | JSON adds `remote_addr` and `protocol` (the negotiated WebSocket subprotocol, `null` when none was selected; the text shows `no subprotocol` then) |
| `disconnected` | `... CP-1 disconnected (reason)` | `reason` field in JSON, for example `ping_timeout`, or `upstream_closed` when the relay connection failed or ended |
| `frame` | `... CP-1 <- [2,"id","Heartbeat",{}]` | `<-` from the station, `->` to it; JSON has `direction` `in` / `out` |
| `state` | `... CP-1 state: connectors [1=Available] active transactions [123]` | Only when connector statuses or active transactions changed |
| `malformed` | `... CP-1 sent malformed text: ...` | |
| `forgotten` | `... CP-1 forgotten` | |
| `upstream_failed` | `... CP-1 upstream failed: closed by upstream (4000)` | Relay mode only, see [Relay](#relay-to-an-upstream-csms); JSON `{"type":"upstream_failed","ts":..,"station":..,"url":..,"reason":..}`, `url` without user name or password |
| `auth_failed` | `... CP-1 refused (reason) from ADDR` | JSON `{"type":"auth_failed","station":..,"remote_addr":..,"reason":..}`; `station` is `null` when the TLS handshake failed or the URL holds no valid station id |
| `signing_refused` | `... CP-1 certificate not signed: the CSR common name "CP-2" is not the station id` | With a [signing CA](#signing-ca) only; JSON `{"type":"signing_refused","ts":..,"station":..,"reason":..}` |
| `listening`, `api_listening` | `listening on URL`, `api listening on URL` | Startup lines; JSON has `addr` and `url` |
| `web_ui` | `web UI on URL` | After `api_listening` when `--web` is on; JSON has `url` |
| `warning` | `warning: ...` | The security profile 0 warning at startup; JSON `{"type":"warning","text":..}` |
| `note` | `note: ...` | For example lines dropped because the output could not keep up, or the `stations connect to ...` startup line; JSON `{"type":"note","text":..}` |

JSON events carry `ts` (RFC 3339, milliseconds), except the startup and housekeeping events `listening`, `api_listening`, `web_ui`, `warning` and `note`. Text supplied by stations is shown with control characters replaced, because station ids and payloads are attacker-controlled. `AuthorizationKey` values in frames are replaced by `***` unless `--show-secrets` is set ([Redaction](security.md#redaction-and---show-secrets)).

`--log-file PATH` appends every event as a JSON line, also under the terminal UI. Stdout and the log file are written by helper threads: if nobody reads stdout, the process keeps running, the log file keeps being written, and the lines that did not fit are dropped with a `note` line saying how many.

## Terminal UI

The UI opens when stdin and stdout are both terminals and none of `--no-tui`, `--json`, `--script`, `--replay`, `--stdin` is given. `--no-tui` (or `KIRBY_CSMS_NO_TUI=1`) keeps it headless. If the terminal cannot be set up, the server runs headless and says so. Quitting the UI shuts the server down: `Ctrl-C` quits at once; `q` asks first while stations are connected or commands are pending (`y` or `q` quits, `n` or `Esc` stays).

### Layout

- **Left: stations.** `●` green connected, gray `○` disconnected, yellow `●` replaced by a newer connection; vendor and model; the protocol as `1.6`, `2.0.1` or `2.1`; `txN` active transactions. The header shows the listen address, connected/total stations and frame counters.
- **Header chips:** `security profile N`, `N auth failures` (refused connections also show as a status-line notice, at most one per second), `N pending` commands, and the pending fault count and rule actions while any is active.
- **Right, top: details** of the selected station. The first line is a summary (`1 EVSE · 1 tx · 7.2 kW · 2 security events`); the second is the same for every protocol (connection, protocol, boot, last heartbeat); then the counters of the protocol, boot details, firmware and diagnostics status, security information and the connector and transaction tables.
- **Transactions table.** `Wh` shows delivered energy, calculated as the latest meter reading minus the start reading. A reported stop reading takes precedence. If the start reading is unknown, the cell shows the register followed by `*`. `W` shows the last power reading while the transaction runs and `-` once it ends. Press `Enter` for the summary and full record.
  - The summary shows state, times, delivered energy, meter readings and power. On 2.1, it includes the tariff, limits on energy, time, cost or state of charge, cost with and without tax, and priority charging when reported.
  - The cost label is `running` during a transaction, `last reported` for an [inferred stop](#what-the-csms-tracks) and `final` after a reported end. The `State` column includes the cost where it fits. The station summary adds the running cost if every active transaction reported one in the same currency.
- **Right, bottom: the frame log** of that station with CALL/CALLRESULT correlation and round-trip times. Each row carries the key fields of the payload (`RequestStartTransaction remoteStartId=1 idToken=TAG1`, `Reset type=Soft`); an OCPP 2.1 SEND frame is a `SEND` row with its fields (`SEND NotifyPeriodicEventStream id=1 ... data[2]`). The title reads `Log: CP-16 [filter: calls]`. The frame detail (`Enter`) shows the request first, then the answer.
- **Before any station has connected** the details pane shows the listen address, a station URL to copy (`ws://<this-host>:9000/<station id>` for an unspecified listen host; a path prefix before the id is accepted) and, at security profile 0, a note that any peer can connect.
- **Small terminals.** Below 100 columns the panes stack. Up to 25 body rows the station list shrinks to the selected row and its count, the details take most of the height and the log keeps a few rows. A pane whose content is cut says so with `▲ N more` / `▼ N more` on its border or table, and the selected row always stays in view; `Enter` on a transaction row acts only on a row that is on screen. The UI needs at least 24 columns by 8 rows; a smaller terminal shows `need 24x8, have WxH` until it is resized. Long station ids are shortened in the middle so ids with a common prefix stay apart.
- **Footer and help.** The footer always ends with the `? help` and `: actions` hints, even in a narrow terminal. `?` opens a help popup with three sections: the focused pane (Stations, Details or Log), `Common tasks` on the selected station (start, stop, reset, trigger, availability, unlock, configuration or variables, faults and rules; `:` holds the rest) and `General`. `Left`/`Right` switch the section; `Up`/`Down` or `j`/`k`, `PageUp`/`PageDown` and `Home`/`End` scroll; the bottom row shows `▲ N more` / `▼ N more` for cut text; `Esc` or `?` closes it. The popup wraps to the terminal width and fits the smallest size.

### Navigation keys

| Key | Action |
| --- | --- |
| `Up` `Down` `j` `k`, `PgUp` `PgDn`, `Home` `End` | Move in the focused pane |
| `Left` `Right` `Tab` `Shift-Tab` | Focus the station list / the details (when a station is selected) / the log |
| `o` (Details) | Open a snapshot of the station summary and every connector in numeric order. Scroll with the arrow keys or `Home` and `End`. Press `c` to copy it or `Esc` to return to the selected transaction. |
| `/` | Narrow the focused pane: filter the stations by id (fuzzy), or search the log when the log pane is focused (`s` also searches the log) |
| `z` | Zoom the focused pane (stations, details, log) to the whole body; `z` or `Esc` restores, and the footer shows `z unzoom` meanwhile |
| `Esc` | Unzoom, else clear the log search, then the station filter |
| `W` | Pending commands with their elapsed time; `x` or `Delete` cancels the selected one, `Esc` closes (see [Pending commands and results](#pending-commands-and-results)) |
| `a` | Log of the selected station / merged live log of all stations |
| `Enter` (log) | Frame detail with pretty JSON and its request or answer (`c` copies) |
| `y` `Y` | Copy the row / all visible rows (clipboard tool, else OSC 52) |
| `f` `s` `p` `G` | Log filter (all, calls, errors, from stations), search, pause/follow, newest |
| `:` | Command palette: fuzzy search over every action, each row with its key; unavailable ones are dimmed with the reason. Without a query the common actions come first (start, stop, reset, trigger, availability, unlock, configuration or variables, faults and rules), then the rest grouped by task (transactions, configuration, smart charging, tariffs, certificates, firmware and diagnostics); actions only OCPP 2.1 has come last. The empty prompt shows a dim `type to filter`; `▲ N more` / `▼ N more` on the border count the rows that do not fit |
| `?` | Help |
| `q`, `Ctrl-C` | Quit (`q` asks while stations are connected or commands are pending) |

### Station keys (OCPP 1.6)

| Key | Action |
| --- | --- |
| `t` | RemoteStartTransaction (idTag, optional connector) |
| `x` | RemoteStopTransaction (pick one of the active transactions) |
| `R` | Reset, soft or hard (asks first) |
| `c` `g` | ChangeConfiguration / GetConfiguration (keys optional) |
| `T` | TriggerMessage (message, optional connector) |
| `u` `A` `C` | UnlockConnector / ChangeAvailability / ClearCache |
| `P` | SetChargingProfile (connector and profile JSON, validated against the schema) |
| `K` `H` | ClearChargingProfile (asks first when no filter is set, because every profile is cleared) / GetCompositeSchedule (the answer opens in a popup) |
| `V` | ReserveNow |
| `U` `O` | UpdateFirmware / GetDiagnostics |
| `B` | SendLocalList (Differential or Full; entries as comma-separated `idTag[:status]`, status defaults to Accepted, `idTag:-` deletes in a differential update, at most 100 entries) |
| `D` | DataTransfer |
| `w` | Raw call: any central system action with a JSON payload checked against its request schema (an empty payload field sends `{}`) |
| `l` | GetLog |
| `I` `d` `L` | InstallCertificate (paste the PEM; line breaks become spaces in the field and are rebuilt on submit) / DeleteCertificate / GetInstalledCertificateIds |
| `E` | ExtendedTriggerMessage (`SignChargePointCertificate` preselected) |
| `S` `X` | SignedUpdateFirmware / CertificateSigned |
| `e` | Browse the last 100 security events. The Station pane shows the last three, the latest log and signed firmware status and the status of the [certificate signing request](#signing-ca). |
| `r` | The last results of the selected station (`Enter` opens one) |
| `m` | Response rule (all stations), see [Response rules](#response-rules-and-fault-injection) |
| `i` | [Inject a fault](#response-rules-and-fault-injection) for one station or all stations |
| `M` | Clear every response rule and pending fault (asks first); one rule can be removed from the palette |
| `F` | Forget a disconnected station and its state (asks first) |
| `n` | Copy the station id |

### OCPP 2.x stations

The details for a `2.0.1` or `2.1` station show its boot reason, EVSE connectors and statuses, transactions, event counters and the progress of the latest `NotifyReport`. A transaction row shows the start of the ID, `EVSE/connector`, `idToken`, charging state, energy, power and whether the transaction is active or ended. Tables narrower than 90 columns shorten charging states to `EVConn`, `SuspEV` and `SuspEVSE`. Press `Enter` on a row for the full ID, a summary and the complete record.

**Browse a report.** Press `b` to open `GetBaseReport`, then `Enter` to send it. If the station accepts, it sends the data in one or more `NotifyReport` calls. Press `v` or choose *Browse report* in the palette to see the latest report, including one requested with `GetReport`. The list updates as parts arrive and remains available while the station is offline.

- Use `/` to filter by a name, attribute, value or other row detail. Matching ignores case. Press `Enter` to keep the filter or `Esc` while typing to clear it.
- Move with `Up` and `Down`, `j` and `k`, `PageUp` and `PageDown`, or `Home` and `End`. Press `Enter` for the retained value, component and variable instances, EVSE, connector, access, type and unit. Press `c` to copy the details and `Esc` to return to the list. Another `Esc` closes the report.

On 2.1 the Station pane shows the 2.1 reports on one line, and the charging needs of up to three EVSEs on a line each, only when there is something to show:

```text
settlements 1, last Settled 12.50 (5s ago)  VAT DE123 Accepted  DER alarm FreqDroop OverFrequency  DER running 1  event streams 1 open  battery swaps 2, last BatteryIn #3 (5s ago) BAT-0100 12%
EV needs EVSE 1 AC_BPT DynamicControl, departs 14:00:00 (Accepted)  V2X target 18000 Wh, charge 1380-11000 W
```

The palette and the hotkeys follow the station's version. Every 2.x CSMS action is in the palette, with a form built from its fields (a JSON field for actions with nested payloads); every request is checked against the schema of the station's version. An action of the same task keeps its 1.6 key:

| Key | Action |
| --- | --- |
| `R` | Reset (`Immediate` or `OnIdle`, plus `ImmediateAndResume` on a 2.1 station; asks first) |
| `t` / `x` | RequestStartTransaction / RequestStopTransaction (picks an active transaction) |
| `g` / `c` | GetVariables / SetVariables |
| `b` | GetBaseReport (the answer is a status; the report arrives as `NotifyReport` frames) |
| `v` | Browse the latest device report |
| `s` | GetTransactionStatus (with the station list focused; in the log pane `s` searches) |
| `T`, `u`, `A`, `C`, `D` | TriggerMessage (`StatusNotification` for EVSE 1, connector 1 preselected; the EVSE and connector are required for `StatusNotification` and optional, empty, for the other messages), UnlockConnector, ChangeAvailability, ClearCache, DataTransfer |
| `P`, `K`, `H` | SetChargingProfile (a `Relative` default profile of 16 A prefilled), ClearChargingProfile, GetCompositeSchedule |
| `V`, `B` | ReserveNow, SendLocalList |
| `I`, `d`, `L`, `X` | InstallCertificate, DeleteCertificate, GetInstalledCertificateIds, CertificateSigned |
| `U`, `l` | UpdateFirmware, GetLog (raw payloads) |

Palette forms (`:`) of the other typed 2.x actions:

| Action | Fields |
| --- | --- |
| `SendLocalList`, `GetLocalListVersion`, `ReserveNow`, `CancelReservation`, `GetReport` | From the action's fields |
| `SetChargingProfile` | `evseId`, the profile as JSON |
| `ClearChargingProfile` | `chargingProfileId`, or the criteria EVSE, purpose and stack level; without input every profile is cleared |
| `GetChargingProfiles` | `requestId` and at least one filter: purpose, stack level, profile ids as a JSON array, limit sources as a JSON array; `evseId` is optional |
| `GetCompositeSchedule` | `duration` (default 3600), `evseId` (default 0 for the station), optional `chargingRateUnit` |
| `CostUpdated` | `totalCost`, `transactionId` |
| `InstallCertificate` | Type and pasted PEM |
| `GetInstalledCertificateIds` | Optional types as a JSON array; the answer opens with one entry per certificate, the sub-CA certificates of a V2G chain below it |
| `DeleteCertificate` | Hash algorithm and the three hashes, as listed by `GetInstalledCertificateIds` |
| `CertificateSigned` | Pasted PEM chain, optional type, and on 2.1 the optional `requestId` |
| `SetNetworkProfile` | Slot (default 1), `ocppCsmsUrl`, `securityProfile`, interface, transport, `messageTimeout` (default 30) and `ocppVersion` (default `OCPP20`); on 2.1 the interface defaults to `Any`, `ocppVersion` is optional and `identity` and `basicAuthPassword` are added |

OCPP 2.1 stations get the 55 CSMS actions of 2.1: the 2.0.1 forms and hotkeys plus forms for the 15 new actions. `Set DER control` asks for `controlType`, `isDefault` and `controlId` and shows only the control object that type needs, as JSON prefilled with a valid default control (`curve` for the curve and trip types, else the field named after the type, such as `freqDroop`). `Get event streams` is sent at once. Forms that act on a transaction pick a running one.

The station's `ReportChargingProfiles` arrives as a CALL in the log. A 1.6 hotkey whose task a 2.x action of another name does points to it (`Extended trigger message: use Trigger message (T) on OCPP 2.0.1 stations`; `S` points to `U`, `O` to `l`); a key of a 2.x action on a 1.6 station says `<action>: not available for OCPP 1.6 stations`.

### Forms

In the terminal and web forms, integer fields accept values from `0` to `2147483647`. The `signal` field of OCPP 2.1 `AFRRSignal` also accepts negative values down to `-2147483648`. The [action table](api.md#actions) gives the minimum for each integer field. The `kirby-ocpp` emulator replies to `AFRRSignal` with `Rejected` and `NoSignalWattCurve` because it has no active signal curve.

- Form titles name the target: `Reset → CP-16 (1.6)`. The cursor starts on the first empty field the form needs (`idTag` of `ReserveNow`), else on the first field. A selector with a single value is not shown.
- Keys: `Tab` next field, `Left` `Right` or a letter picks an option, `Enter` sends, `Esc` cancels. A selector takes typing too: a digit picks the n-th value, letters pick the first value that starts with them (`h` picks `Hard`, `so` picks `Soft`).
- In a text field with a prefilled value, the first printable key (or a paste) replaces the value; a cursor key, `Home`, `End` or `Backspace` keeps it for editing.
- A raw JSON payload field starts with the smallest payload that is valid for the action, taken from the request schema (`Set variables` starts with a `HeartbeatInterval` entry), and keeps that template whatever is typed. It opens with the cursor at the start, so the beginning of a template wider than the field shows (`End` goes to the end). An empty required field reads as a hint (`required`) until it is edited or a send is attempted.
- Fields are checked as you type, and the request is checked against the schema of the station's OCPP version before anything is sent; errors show under the field. The hint of the focused field (or an error) wraps over up to three lines, and a form grows with the terminal from 90 up to 120 columns.
- Limits: a field takes at most 256 KiB (typed or pasted; the rest is dropped and the field says so). DataTransfer limits `vendorId` to 255 characters, `messageId` to 50 and `data` to 64 KiB. Ids and numbers are trimmed; the values of ChangeConfiguration and DataTransfer `data` keep their leading and trailing spaces.

### Pending commands and results

Commands run in the background and several can be in flight (the header shows `N pending`). The answer appears in the status line (`Reset (Soft) on CP-1: Accepted`, the CALLERROR code and text, or a timeout; a 2.x answer that is not accepted adds the reason, `SetChargingProfile on CP-1: Rejected (InvalidSchedule) — <additionalInfo>`) and is kept in a history of the last 20 results per station (`r`). Answers with content (GetConfiguration as a readable key list with `(readonly)` marks and unknown keys, raw calls, DataTransfer with data, GetCompositeSchedule, hash data) open in a popup (`c` copies); an answer that holds only a status (and its reason) stays in the status line. Popups wrap long lines; a JSON string continues indented under its key.

`W` (or `Show pending calls` in the palette) lists every command that waits for a station, oldest first, with the time since it was sent (`7s`, `1m05s`; updated every second). The footer shows `W pending` while commands wait. `x` cancels the selected one: the UI stops waiting and reports `cancelled` in the status line and the results history. The command is already on the wire and cannot be recalled: the engine releases the station's call queue when `--call-timeout` has passed, and an answer that still arrives is recorded in the log and ignored. A command sent to that station meanwhile waits behind it, and the status line says so (`ClearCache to CP-1 waits for the station to answer the cancelled ClearCache, at most 28 s`).

### Colors and time

Every state is also written in words or marks, so `--color never` (or a non-empty `NO_COLOR`; `--color always` wins over it) draws the same screen without color: filled chips and the selected row are reverse video, errors and warnings are bold, a replaced station shows `◐`, and log lines start with `i`, `+`, `!` or `x` (info, success, warning, error) instead of `●`. `--time utc|local|none` sets the clock in front of log rows (default `utc`; copy and export keep UTC).

## Web UI

`--web` serves a browser UI on the API listener, next to the terminal UI or headless mode. Without `--api-listen` it listens on `127.0.0.1:9100`; the server prints `web UI on http://127.0.0.1:9100/`, and the terminal UI shows the address while no station is selected.

```sh
kirby-csms --web
```

The page uses the `/v1` API. Without an API token it is accepted from its own address only. With `--api-token` or `--api-token-file` it opens a dialog and asks for the token, sends it as a bearer on every request, keeps it in the browser's session storage (gone when the tab closes) and asks again when the server answers `401`. Use `--api-tls-cert` and `--api-tls-key` when the page is reached over a network, since the token travels with every request. Serving and security details: [api.md](api.md#web-ui).

The UI is part of the release archives, the npm packages and the container image. A binary built from source includes it only after `trunk build --release` in `crates/kirby-csms-web` ([development.md](development.md#web-ui)); otherwise `/` shows a "Web UI not built" page and the API works as usual.

**Layout.** The header shows the version, the number of stations and how many are connected (outside the fleet overview, which says it itself), the state of the live event stream (`Live`, `Connecting`, `Reconnecting`) and a theme switch. The theme follows the system setting until the switch is used; the choice is remembered in the browser. The stream reconnects with a growing delay and resumes after the last event it saw. The station list on the left shows a status dot, the id, the protocol version and the line of the fleet card (what deviates, or `Idle`; vendor and model in its tooltip); the filter above it matches id, vendor, model and protocol. On wide screens the list steps aside on the fleet overview and the transactions view; on narrow screens it opens from the menu button.

**Addresses.** The screen is part of the URL, so a reload, a bookmark, the back button and a shared link return to it:

| Address | Screen |
| --- | --- |
| `#/` | Fleet overview |
| `#/stations/<id>/<tab>` | A station; `<tab>` is `overview`, `log`, `commands` or `rules`; the id is percent-encoded |
| `#/transactions` | Transactions of every station |

An id the server does not know opens the fleet overview with a note.

**Fleet overview.** One compact card per station: protocol, how long ago the last activity was (the latest frame or connection event; the time in the tooltip) and the status of every connector in the tooltip. The line under the id names only what deviates from a connected, idle station: offline, faulted connectors, connectors in use by status, unavailable connectors, running transactions; only a fault is red. The station list and the station header show the same line. Toggles above the cards show only the stations that need attention, are offline, are in use or are idle, each with its count. A click opens the station; on narrow screens the cards are the station list.

**Times.** A time of today reads `HH:MM:SS`, any other day `YYYY-MM-DD HH:MM`; hover a time for the full date and time.

**Station screens.** The header shows the connection state, what deviates (as in the station list), model and vendor, and the time of the last activity (last seen while disconnected); a disconnected station has a `Forget` button that needs a second click (`Confirm forget`).

- *Overview* shows connectors, grouped by EVSE on 2.x. A connector with a running transaction shows delivered energy, power, a short ID and the token. An idle 2.x EVSE shows its latest energy and power. The transaction tables show energy, power, [inferred stops](#what-the-csms-tracks) and any cost the station reported on 2.1. If the meter has no starting reading or goes backward, `Meter` identifies the register value. `excl. tax` marks a cost without tax. An inferred stop shows the last reported cost. Hover over a short ID for the full ID or use the copy button. On narrow screens the tables turn into cards.
  - *Station reports* shows charging needs and CSMS answers per EVSE on 2.x. On 2.1 it also shows the current DER alarm, running controls, open event streams, settlements, VAT number checks and battery swaps.
  - *Device report* on 2.x shows the [latest report](api.md#device-report), including any warnings about missing parts or truncated data. Choose *Get base report* to open `GetBaseReport` in *Commands*. Press *Send*, then return to *Overview*. Type in *Search report* to match all the words across a row's fields, ignoring case. *Previous* and *Next* move through 20 rows at a time. The report keeps the search and page while parts arrive. A new report starts on page one. Expand a row to see its retained value, instances, mutability, data type and unit.
  - *Station details* shows connection and boot information. A disconnected station keeps its last address.
  - *Start*, *Stop* and *Unlock* open a prefilled form in *Commands*. Press *Send* there to run the command. These buttons are disabled while the station is offline. *Start* is also disabled on a faulted or unavailable connector.
- *Log* shows the station history and live frames. Each row gives the time, direction (`In` from the station, `Out` from the CSMS), kind, action and a summary. Error rows are red. Filter by action, kind or direction. Pause the list, follow the newest frame or clear the view. Open a row to see the message ID and copy the payload. `Show frame` takes you between a CALL and its answer. On OCPP 2.1, SEND has no answer and CALLRESULTERROR links to the rejected result. On narrow screens the detail fills the screen. `Escape` or `Close` returns to the list.
  The tab loads the latest 300 frames. For an older exchange, run `kirby-csms ctl history CP-1` with your station ID. Find the CALL, then look for the first `result` or `error` with the same message ID in the other direction. Stop if that sender reuses the ID. If the exchange has left the [history](api.md#history), check the [recording](#recording) saved with `--record FILE`.
- *Commands*: the actions the server can send in the station's protocol, from `GET /v1/actions`, searchable and grouped (OCPP 1.6: core and security; 2.x: by functional block, the most used first: remote control, provisioning, smart charging, reservation, authorization, tariffs and cost, security, firmware, diagnostics and the rest); `Enter` in the search picks the only match. Each action opens a form built from its fields (text, numbers, choices, booleans, times that start at the current time, PEM text, and a picker of the running transactions that shows the short id, the place and the token and is disabled while none runs). The rules are those of the terminal UI forms: an empty optional field is left out, a dotted field name builds a nested object, and numbers, times and JSON are checked before sending. The `SetDERControl` form shows only the control object the chosen DER control type needs, required and prefilled with a valid default control. Actions without a form take raw JSON, prefilled with a template; actions without input send with one click; `Custom call` sends any action name with any JSON payload. `Send` is disabled while the station is offline, and `Reset` asks for a second click (`Confirm reset`). On narrow screens the page scrolls to the form and the cursor lands in its first empty field. `Ctrl+Enter` sends from a JSON editor.
  The *Results* panel (beside the form on wide screens, under it otherwise) lists each answer with its outcome (`Answered`, `Call error`, `Timeout`, or `Not sent` when the API did not deliver the call), the `status` of the station's payload, the payload or the error code and description, and the time. A refusal adds one line, `Rejected (NotEnabled): <the station's words>`, and the answer JSON wraps. `Raw` shows the whole API answer instead.
- *Rules and faults* lists the station's rules, global rules and pending faults. Choose *Add rule* for a fixed answer or *Add fault* for a limited number of calls. For a temporary regular answer, select `result` and enter a JSON object. In either JSON editor press `Ctrl+Enter` or `Cmd+Enter` to submit. See [Response rules and fault injection](#response-rules-and-fault-injection).

**Transactions.** The `Transactions` button in the header lists the transactions of every station (newest first), filtered by state and station; `Download CSV` saves the rows on screen as a file with the columns of the API's CSV export plus delivered energy and cost. The `delivered_wh` field stays empty when the meter readings do not establish the energy delivered. The list reloads when a station reports a transaction event.

**Keyboard.** `/` focuses the station filter, `Escape` closes the station list on narrow screens and the frame detail, `Enter` sends a form. Text that comes from stations is shown as text, never as HTML.

## Commands on stdin

Without `--script` or `--replay`, when stdin is not a terminal (or always with `--stdin`), each input line is a JSON object and gets exactly one answer line. End of input does not stop the server. Answers are always JSON, also without `--json`.

```text
{"station":"CP-1","action":"ChangeConfiguration","payload":{"key":"HeartbeatInterval","value":"60"},"timeout_ms":5000,"id":"my-tag"}
-> {"type":"result","station":"CP-1","action":"ChangeConfiguration","ok":true,"result":{"status":"Accepted"},"id":"my-tag"}
-> {"type":"result","station":"CP-1","action":"Reset","ok":false,"error":"CALLERROR NotSupported: ..."}
{"cmd":"stations"}
-> {"type":"stations","stations":[{"active_transactions":[],"connected":true,"connectors":{"1":"Available"},"id":"CP-1","model":"...","protocol":"ocpp1.6","received_calls":3,"remote_addr":"127.0.0.1:4242","security_events":0,"vendor":"..."}]}
```

| Field | Meaning |
| --- | --- |
| `station`, `action` | Required for a CALL; strings |
| `payload` | Request payload, default `{}`; sent as given, not schema-checked, so malformed requests can be tested |
| `timeout_ms` | 1 to 86 400 000, default `--call-timeout` (30 s) |
| `id` | Optional tag echoed in the answer |
| `cmd` | A command instead of a CALL: `stations`, `history`, `forget`, `rules`, `faults` or `sign_certificate` |

A line with `cmd` needs no `action`; `id` is echoed as for a CALL. A failure is an `"ok":false` result with the `error` text and, when the line names one, the `station`.

| Line | Answer |
| --- | --- |
| `{"cmd":"stations"}` | `{"type":"stations","stations":[...]}` |
| `{"cmd":"history","station":"CP-1","limit":50}` | `{"type":"history","station":"CP-1","frames":[...]}`: the newest `limit` frames (default all), oldest first, shaped like the `--json` frame lines and redacted like them (`AuthorizationKey` is `***` unless `--show-secrets`); an unknown station is an error |
| `{"cmd":"forget","station":"CP-1"}` | `{"type":"forgotten","station":"CP-1","forgotten":true}`; an unknown or a connected station is an error |
| `{"cmd":"rules"}` (or `"op":"list"`, optional `station`) | `{"type":"rules","global":["Heartbeat"],"scoped":[{"station","action","protocol","payload"}]}`: actions with a global rule, and the scoped rules (of `station` only, when given; `station` is `null` for a global rule limited to a protocol) |
| `{"cmd":"rules","op":"set","action":"Authorize","payload":{...},"station":"CP-1","protocol":"ocpp1.6"}` | `{"type":"rule","action":..,"station":..,"protocol":..,"set":true}`; `station` and `protocol` are optional, `payload` must be an object, `action` must be a charge-point action of the protocol; a rule beyond the [caps](api.md#rules-and-faults) is an error |
| `{"cmd":"rules","op":"clear","action":"Authorize","station":"CP-1"}` | `{"type":"rule",..,"cleared":true\|false}` |
| `{"cmd":"faults"}` (or `"op":"list"`, optional `station`) | `{"type":"faults","remaining":N,"faults":[{"id","scope","station","protocol","action","kind","remaining"}]}` |
| `{"cmd":"faults","op":"inject","action":"Heartbeat","kind":"silence","times":2,"station":"CP-1","protocol":"ocpp1.6","payload":{...}}` | `{"type":"fault","injected":true,"fault_id":"f1","remaining":2}`; the optional request tag `id` is echoed as `id`; `kind`, `times` (default 1) and `payload` follow the [fault rules](#response-rules-and-fault-injection) |
| `{"cmd":"faults","op":"remove","fault_id":"f1"}` | `{"type":"fault","fault_id":"f1","removed":true\|false}`. The fault id is `fault_id` on stdin because `id` is the request tag of every stdin command; the HTTP API calls it `id` |
| `{"cmd":"faults","op":"clear"}` | `{"type":"faults","remaining":0,"faults":[]}`: drops every fault of every scope |
| `{"cmd":"sign_certificate","station":"CP-1","valid_days":30,"expired":false,"timeout_ms":5000}` | The result of the `CertificateSigned` call, like a CALL line (`"action":"CertificateSigned"`); `valid_days`, `expired` and `timeout_ms` are optional. Without a [signing CA](#signing-ca), or before the station sent a `SignCertificate`, an `"ok":false` result with the reason |

- Answers can arrive out of order (a slow command does not hold back later ones). Match them by `id`, not by position.
- A CALLERROR, a timeout, an unknown station or a bad line (invalid JSON, not an object, invalid UTF-8, longer than 1 MiB) is an `"ok":false` result with an `error` text, never a crash. A CALLERROR answer also carries `code` and `details`.
- At most 256 commands are in flight; the reader waits while all slots are busy.

## HTTP API

`--api-listen 127.0.0.1:9100` starts a local JSON HTTP API next to the server (off by default; works with the terminal UI, headless and `--script`). It lists stations, reads state and frame history (with cursors, filters and CSV or NDJSON export), lists transactions, sends CALLs (to one station or as a [bulk call](api.md#bulk-calls)), signs station certificates again, forgets stations, streams events (SSE, resumable with `Last-Event-ID`), serves Prometheus metrics and manages response rules and faults. Calls share the 256-command limit with stdin. A non-loopback address needs a token and TLS. The shapes are a versioned contract (`/v1`).

Endpoints, auth model, error codes and examples: [api.md](api.md). `kirby-csms ctl` drives a running server from a shell: [Command-line client](api.md#command-line-client).

## Response rules and fault injection

Both apply to CALLs sent by stations, not to commands sent by the CSMS. By default they apply to every station; a rule or fault can be limited to one station (exact id), to one protocol (`ocpp1.6`) or to both.

- **Response rule:** answer every CALL of one action with a fixed CALLRESULT payload, for example `{"status":"Rejected"}` for `Authorize`, until the rule is cleared. The payload is not validated, so it can break the schema on purpose.
- **Fault:** for the next N occurrences of an action (N from 1 to 1 000 000, default 1) do something other than the normal answer. Faults win over rules and over the default replies.

| Fault kind | Effect |
| --- | --- |
| `call_error` | CALLERROR `InternalError` ("injected CALLERROR") |
| `silence` | No reply; the station's call times out |
| `close` | Close the WebSocket with code 1011 without replying |
| `invalid_payload` | CALLRESULT with the payload you give, as is (for example schema-invalid) |
| `result` | The same CALLRESULT, as a regular answer to the next CALLs only, listed as `result`. Example: `kirby-csms ctl faults add BootNotification --kind result --times 1 --payload '{"status":"Pending","interval":5,"currentTime":"2030-01-01T00:00:00Z"}'` answers the next boot `Pending` and later ones as usual |

For one CALL the engine picks, first match wins:

1. a fault of that station, then a global fault; each group in injection order. A fault with a `protocol` applies only to stations that negotiated it. One CALL uses up one occurrence of one fault, so two faults for the same action and scope are used one after the other;
2. schema validation, when `--validate-inbound` is on (a fault still wins over it);
3. the rule of that station for the action (a `protocol` on the rule must match the station's protocol);
4. the global rule that names the station's protocol (one per action and protocol, so rules for the same action with `ocpp1.6` and `ocpp2.0.1` both stay);
5. the global rule without a protocol (one per action; setting it again replaces it);
6. the default reply.

A station that negotiated no subprotocol matches only rules and faults without a `protocol`. A rule or fault without a `protocol` applies to every protocol by action name, and a rule's payload is sent as given: when one listener serves several OCPP versions, give a rule whose payload has the shape of one version (an `Authorize` answer with `idTagInfo`, or one with `idTokenInfo`) a `protocol`, otherwise it also answers stations of the other version. Rules and faults of a station stay when the station is forgotten and apply when it connects again; the station id does not have to be known yet. Faults are listed with an opaque id (`f1`, ...) that stays valid until the fault is used up or removed; remove one by id over the API, stdin or a script.

**Choosing a payload.** For `result`, the terminal checks the JSON object against the selected protocol's response schema. With `(all)`, the object must pass for every protocol that supports the action. Select a single protocol if their replies differ, as for `Authorize`. The web form requires a JSON object for `result` and leaves the response schema to you. Both forms accept any non-null JSON for `invalid_payload`. The HTTP endpoint accepts non-null JSON for either kind.

Action names and station IDs must be 1 to 128 bytes without control characters. See [Rules and faults](api.md#rules-and-faults) for the limits on counts and sizes.

| Interface | How |
| --- | --- |
| Terminal UI | `m` sets a rule and `i` injects a fault. The fault form defaults to the selected station's protocol or `(all)` without a selection. The rule form offers a protocol choice on 2.x. Leave the station field empty to match every station in scope. The palette lists station rules as `Action@station` and protocol rules as `Action [protocol]`. Remove a rule there or press `M` to clear all rules and faults. |
| Web UI | The *Rules and faults* tab of a station ([Web UI](#web-ui)) |
| stdin | The `rules` and `faults` commands ([Commands on stdin](#commands-on-stdin)) |
| HTTP API | `/v1/rules`, `/v1/stations/{id}/rules`, `/v1/faults` ([Rules and faults](api.md#rules-and-faults)) |
| Scripts | The `respond`, `clear_respond` and `inject_fault` steps (optional `station` and `protocol`), plus `remove_fault`, `faults` and `rules` ([scenarios.md](scenarios.md#steps)) |
| Configuration file | `[[rule]]` blocks with `behavior = "respond"` or a fault kind ([configuration.md](configuration.md#blocks)) |

`[[rule]]` blocks without `station` apply to every station. They are installed before the first connection is accepted; clients connecting during initialization wait in the listener's backlog. A refused rule exits with code 2 without accepting stations. Scripts and the API apply rules at runtime. The emulator has the mirror feature for CSMS commands ([emulator.md](emulator.md)).

## Scheduled commands and connection hooks

`[[command]]` blocks in a configuration file send a call after a delay (`after`), at fixed-delay intervals (`interval`), or once per observed live WebSocket connection (`on_connect`). Select stations by a whole-id glob and optionally by negotiated protocol.

- Each run shares the command and payload limits with the HTTP API and stdin; a full budget rejects the run instead of queueing it.
- Hooks are bound to a connection, so a reconnect never receives a command meant for its predecessor.
- Shutdown cancels pending automation before closing stations. Summaries report counts without payloads or answers.

Format, bounds, timing and examples: [configuration.md](configuration.md#scheduled-commands-and-connection-hooks). To send one call to many stations at once, use [`POST /v1/calls`](api.md#bulk-calls).

## Signing CA

If the CSMS accepts a certificate signing request (CSR) and the terminal sees no `CertificateSigned` within 3 seconds, check the Station pane. It shows whether a signing CA is configured. Without a CA it suggests the signing flags or `X` to send `CertificateSigned` manually. A refusal shows its reason. When embedding the terminal UI, set `TuiOptions.signing_ca` to `true` if `CsmsConfig.signing_ca` is set.

With `--signing-ca-cert FILE --signing-ca-key FILE` (both or neither; configuration file keys `signing_ca_cert` and `signing_ca_key` in `[security]`) the server signs station certificates itself, in OCPP 1.6 (Security Whitepaper) and 2.x (A02, A03):

```sh
kirby-csms --signing-ca-cert ca.pem --signing-ca-key ca-pkcs8.key
```

- **When it signs.** After it answered a `SignCertificate` with `Accepted` (the canned answer, a rule or a fault payload), it signs the CSR and sends `CertificateSigned` with the signed certificate followed by the CA certificate. A 2.x answer repeats the request's `certificateType`; a 2.1 answer also its `requestId`. A `SignCertificate` answered otherwise, or answered by an upstream CSMS (`--upstream`), is not signed.
- **Deferred signing.** A script can [hold accepted signing requests](scenarios.md#checking-certificate-requests) on one connection for validation or a retry test. Other connections continue signing as usual. The script discards pending requests before cleanup.
- **The certificate.** It keeps the subject of the CSR and is valid from the start of yesterday (UTC) until at least 365 days from now. It is never a CA, whatever the CSR asks for. The key usages follow the CSR. For a charging station certificate, a CSR without a key usage gets `digitalSignature`, and a CSR without an extended key usage gets `clientAuth` (the station is the TLS client towards the CSMS); a 2.x request without a type also gets `serverAuth`, because that certificate also serves the ISO 15118 link, where the station is the TLS server. A `V2GCertificate` (or another V2G type) gets exactly the usages its CSR asks for.
- **Common Name check.** A charging station certificate (OCPP 1.6, a 2.x request of type `ChargingStationCertificate` or without a type) must name the station: its Common Name must equal the station id, as security profile 3 requires ([security.md](security.md)). Otherwise nothing is sent and the server reports `signing_refused` (`{"type":"signing_refused","ts":..,"station":..,"reason":..}` with `--json` and on the event stream; a line in the station's log in the terminal UI). A `V2GCertificate` names the SECC and is signed without that check.
- **The CA files.** The CA file may hold further certificates after the signing one (the issuers of an intermediate CA); they follow it in every chain. The first certificate must be a CA (basic constraints) and match the key, or the server exits with code 2. The key must be unencrypted PKCS#8 (`BEGIN PRIVATE KEY`); convert an `EC PRIVATE KEY` or `RSA PRIVATE KEY` with `openssl pkcs8 -topk8 -nocrypt -in ca.key -out ca-pkcs8.key`. Keep the key file private: a warning is printed when group or others can read it (Unix).
- **Sign again on demand.** `sign_certificate` signs the station's last CSR again: the [stdin command](#commands-on-stdin), the [script step](scenarios.md#csms-scripts) and `POST /v1/stations/{id}/certificates/sign` of the [HTTP API](api.md#endpoints). It takes `valid_days` (1 to 3650, default 365) and `expired` (`true` issues a certificate that ended yesterday, for tests where the station must refuse it). It fails without a signing CA or when the station has sent no `SignCertificate` since it connected with its current protocol.

## Relay to an upstream CSMS

With `--upstream URL` the server sits between the stations and another CSMS: every station that connects is relayed to `URL/<station id>` (the id is appended as one path segment unless the URL already ends with it, like the emulator's `--url`). Use it to watch and record the traffic of a real backend, answer chosen CALLs locally, break answers on purpose and still send your own commands.

```sh
kirby-csms --upstream wss://csms.example.com/ocpp                 # system roots
kirby-csms --upstream wss://10.0.0.7/ocpp --upstream-ca ca.pem    # private CA
```

- **Handshake.** The station's handshake is checked here first (station id, `--security-profile`, `--subprotocol`). Then the upstream connection opens, offering exactly the negotiated subprotocol and passing the station's `Authorization` header unchanged (also at profile 0, where it is not checked here). The upstream must select the same subprotocol. An upstream URL with a user name or password is refused.
- **Station CALLs.** A matching fault, then a matching rule of the station, then a global rule is applied here as described in [Response rules](#response-rules-and-fault-injection), and the CALL never reaches the upstream. Every other CALL goes to the upstream unchanged and its answer comes back unchanged. The default replies, `--validate-inbound`, `--heartbeat-interval` and `--transaction-ids` do not apply: the upstream answers. Tracked state (boot data, connectors, transactions) follows the relayed answers as if this server had sent them.
- **Upstream CALLs** reach the station unchanged, and the station's answers go back unchanged. One exception: an upstream CALL id that starts with `csms-` could clash with the ids of this server's own commands, so the station sees it as `csms-u<n>` (counted per connection), and the answer goes upstream with the original id. History and recordings show the id the station saw. OCPP 2.1 SEND and CALLRESULTERROR frames and malformed text pass in both directions (malformed station text is still reported as `malformed`, without a local error reply); binary frames are dropped. The frame size limit applies to both connections.
- **Own commands** (terminal UI, web UI, API, stdin, scripts, scheduled commands) still go to the station; their answers stay here. One CALL at a time is outstanding towards a station: an own command waits for the station's answer to an upstream CALL and the other way around. Up to 64 upstream CALLs wait in line (and up to 64 station CALLs wait for upstream answers); beyond that both connections are closed with code 1011 and an `upstream_failed` event with the reason `relay queue full`. A command that timed out keeps its place until its late answer or the disconnect.
- **Recording.** History, events, recording and redaction cover the station's connection as without relay; the upstream connection is not recorded separately.
- **Connect and close.** The upstream connection gets 10 seconds for TCP, TLS and the WebSocket handshake. Messages the station sends meanwhile wait and are handled once the upstream connection is open (up to 64; one more closes the station with code 1011 and `relay queue full`); a station that closes meanwhile cancels the upstream connection. When the upstream connection fails (unreachable, TLS error, HTTP refusal, another subprotocol), the station is closed with code 1011 and the reason `upstream unavailable`. When the upstream closes later, the station is closed with the upstream's code (1000, 1001 or 3000 to 4999; otherwise 1011 `upstream closed`). Both print an `upstream_failed` event (`CP-1 upstream failed: closed by upstream (4000)`, 1006 when the connection broke without a close frame) and end with the disconnect reason `upstream_closed`. A station that closes takes its upstream connection down with its own close code (1000 when the code is not 1000, 1001 or 3000 to 4999), as do a replacement, `forget`, an injected disconnect and shutdown. The upstream gets a WebSocket ping every 30 seconds and is dropped when no pong arrives by the next one.
- **TLS.** A `wss://` upstream is checked against the system roots, or against `--upstream-ca`, which replaces them; wildcard server certificates are accepted. `--upstream-cert` and `--upstream-key` present one client certificate for every relayed station, so an upstream at security profile 3 (which wants the station id as the certificate's CN) accepts only the station that certificate names.
- **UI.** The terminal UI names the upstream in the header and the empty details pane, counts failures in the header (`2 upstream failures`) and shows a notice (at most one per second); the web UI shows the latest failure on the station page until the station connects again.
- Not with `--replay`: replayed answers would be compared against the upstream's.

## Recording

`--record session.jsonl` records the frames of all stations in one file, in arrival order. The format is shared with the emulator: [Recording and replay](emulator.md#recording-and-replay).

- Each frame names its station and session; direction is relative to the CSMS. CALL frames include an action; replies are identified by message id. Each frame also names the WebSocket subprotocol its session negotiated (`protocol`, for example `ocpp1.6`); the key is left out when the session negotiated none.
- Initial frames are included even when history is disabled. Frames from a replaced or forgotten connection keep their original session identity. Malformed text is represented by its byte count, without the original content.
- `AuthorizationKey` values and URL passwords are always redacted, also with `--show-secrets`.
- The recorder stops and marks the file incomplete if its queue fills, a frame exceeds 64 KiB, or writing fails. An incomplete recording turns an exit code 0 into 1; any other code is kept.
- New files are private on Unix; an existing file requires `--record-overwrite`, and symlinks are refused. An empty run leaves no new file and preserves an existing one. The recording cannot share a path with an input file, log or report.
- `--check-config` does not open a recording or check its path for collisions.

## Replay

`kirby-csms --replay session.jsonl` sends the CALLs a CSMS recording holds to the stations that connect, then exits with a verdict. Only the CALLs the CSMS originated are sent, in recorded order and with fresh message ids; what the stations sent is never replayed.

```sh
kirby-csms --replay session.jsonl --timeout 300
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-1   # start the recorded stations as usual
```

The run waits for every recorded station to connect, for at most `--timeout` seconds (default 60, 1 to 86400). `--replay` excludes `--script`, never opens the terminal UI and reads no stdin commands unless `--stdin` is given. `--record` may record the replay; the recording cannot be the replayed file.

**What can be replayed.** The whole file is checked before the server binds or any output opens; a problem exits 2 with `cannot replay the recording: <reason>`. A recording is replayable when it:

- is a complete CSMS recording (an `end` line without `incomplete`, no unknown lines, continuous `seq`, no truncated or invalid frame) of OCPP 1.6, 2.0.1 or 2.1 sessions. The protocol of each session comes from the `protocol` key of its frames; frames without it (recordings from earlier versions, sessions without a subprotocol) count as 1.6. One recording may mix protocols across stations;
- has one session per station (a station that reconnected during the recording is refused; record one connection per station);
- holds an answer for every CALL the CSMS sent, and for every `StartTransaction`;
- holds no redacted value (`***` `AuthorizationKey`, URL password) in a replayed CALL; masked values elsewhere in the file are ignored because they are never sent;
- names a transaction id only where the replay can map it: on 1.6 the top-level `transactionId` of `RemoteStopTransaction`; on 2.x the top-level `transactionId` of `RequestStopTransaction`, `GetTransactionStatus`, `CostUpdated`, `ChangeTransactionTariff` and `UsePriorityCharging`, and `chargingProfile.transactionId` of `SetChargingProfile`. The id must belong to a transaction a recorded `StartTransaction` was answered with (1.6) or a recorded `TransactionEvent` `Started` opened (2.x), and that did not end before. A `transactionId` key anywhere else in a replayed CALL is refused;
- holds at most 1024 transaction starts per station;
- spans less recorded time between its first and last CALL than `--timeout`.

**How it runs.** Payloads are sent as recorded; text such as `${name}` stays literal. Recorded pauses between CALLs are kept (the first CALL is not delayed), one CALL at a time. A live station must negotiate the protocol its session in the recording used. A CALL waits for the live BootNotification (answer `Accepted`) when the recording booted the station before it.

**Transaction ids.** A recorded transaction id is never sent: the CALL carries the id of the matching live start, which must come from the same station, in the same order as the recorded starts, with the same connector and `idTag` (1.6, `StartTransaction`) or the same EVSE and `idToken` (2.x, `TransactionEvent` `Started`). Every live start is compared, also one no CALL refers to. A 2.x `Started` sent again for an active transaction with the same `seqNo` is a retry and counts once; with another `seqNo` it is an error. The run fails instead of guessing when a live start differs, was not answered with a transaction id (1.6), got a transaction id that is still active, is no longer active when its CALL is due, or has not happened within `--call-timeout`.

**Verdict.** One line, `replay PASSED` or `replay FAILED after n of m CALLs: <reason>`, or an object with `"type":"replay"` with `--json`.

| Exit code | Meaning |
| --- | --- |
| 0 | Every CALL was answered as recorded: a CALLRESULT where the recording has one, a CALLERROR where it has one (the payload is not compared) |
| 1 | A CALL failed, timed out or was answered differently; a replayed station disconnected or was replaced while it still had CALLs to receive; the run exceeded `--timeout`; or the engine could not follow the stations. The run stops at the first problem. SIGTERM also exits 1 |
| 2 | Usage or recording error |
| 130 | Interrupted by SIGINT |

## Headless mode, signals and exit codes

- Events go to stdout (text or `--json`); `--log-file` also gets them.
- Stdin commands are read when stdin is not a terminal and there is no `--script` or `--replay` (or always with `--stdin`).
- `--script FILE` runs a TOML script against the stations that connect, prints the report (`--json` for JSON), writes `--report` (JSON) and `--junit` (XML), then exits. `--timeout SECONDS` (default 60) bounds the run. Script syntax (steps, `[vars]`, `--var`, `capture`, `expect_payload`): [CSMS scripts](scenarios.md#csms-scripts).
- `--script DIR` (or several `--script` paths) runs a suite: the scripts one after another in this process against the same stations, each with its own `--timeout` and its own view of the stations' CALLs, and the rules and faults a script set removed when it ends. `--filter`, `--skip`, `--tag` and `--skip-tag` select scripts, `--fail-fast` stops at the first failure, and `--report` writes the suite summary of `kirby-ocpp suite`: [Script suites](scenarios.md#script-suites).
- A script can [disconnect a station](scenarios.md#testing-a-connection-loss) and refuse its attempts to reconnect until the script lets it back in. Other stations stay connected.
- A `manual_action` with `confirm = true` waits for Enter on an empty line or a successful command. Use the command if stdin already carries JSON commands.
- `--on-manual-action COMMAND` runs a shell command for every `manual_action` step instead of waiting for a person, for example `kirby-ocpp ctl step` with the step's `example`: [Manual actions](scenarios.md#manual-actions).
- SIGINT or SIGTERM shuts the server down gracefully (SIGHUP and a closed console window on Windows count as SIGTERM). During a single `--script`, SIGTERM still writes the `--junit` file (one failed suite, `interrupted`) and exits 1; SIGINT exits 130 without a report. A suite writes its reports for what finished on either signal.
- `--ping-interval` / `--pong-timeout`: a WebSocket ping goes to each station after this much silence; a station that sends nothing for the timeout after a ping is dropped (disconnect reason `ping_timeout`). A non-zero ping interval below the pong timeout is a usage error.

Exit codes: 0 on success or a clean shutdown; 1 when a script or replay fails or times out, or the server cannot start; 2 on usage, configuration, script or recording errors; 130 when a script or replay is interrupted by SIGINT. Full table: [configuration.md](configuration.md#exit-codes).

## Use as a library

`kirby-csms-core` is the UI-free engine, published as a crate. `CsmsServer::start(CsmsConfig)` returns a `CsmsHandle`; everything else goes through the handle:

| Item | Purpose |
| --- | --- |
| `CsmsHandle::call` / `call_timeout` / `call_typed` and command helpers (`reset`, `remote_start_transaction`, ...) | Send a CALL to a station and await the answer; typed ones are schema-checked |
| `outstanding_call(id)` | `OutstandingCall` (`action`, `abandoned`, `release_in`, `queued`): the CALL the station owes an answer to, which further calls wait for; a CALL whose caller gave up (a cancelled command) holds the queue until the station answers or for at most the default call timeout |
| `subscribe()` | `broadcast::Receiver<CsmsEvent>` (`Connected`, `Disconnected`, `Frame`, `StateChanged`, `Malformed`, `Forgotten`, `AuthFailed`, `UpstreamFailed`, `SigningRefused`) |
| `CsmsConfig::signing_ca`, `sign_certificate(id, SignOptions, timeout)` | `Some(Arc<SigningCa>)` (`SigningCa::from_pem(cert, key)`) signs every `SignCertificate` answered `Accepted`; `sign_certificate` signs the station's last CSR again, see [Signing CA](#signing-ca) |
| `CsmsConfig::upstream` | `Some(UpstreamConfig)` turns on relay mode (`UpstreamConfig::new(url)`, optional rustls `tls`, `connect_timeout`); see [Relay](#relay-to-an-upstream-csms) |
| `stations()`, `station(id)`, `history(id)`, `state(id)` | Read model (`StationInfo`, `FrameEntry`, `StationState`) |
| `respond(action, closure)`, `clear_responder`, `inject(Fault)`, `clear_faults`, `faults_remaining`, `try_inject_scoped_as(Fault, Scope, kind)` | Response rules and faults (`try_inject_scoped_as` lists a fault under its own kind, such as `result`) |
| `forget(id)`, `shutdown()`, `url()`, `local_addr()` | Housekeeping |
| `CsmsServer::start_initialized(config, StartOptions, init)` | Like `start_with`, and runs `init(&CsmsHandle)` before the first connection is accepted: install rules and faults and take `subscribe()` receivers there. An `Err` of `init` closes the listener (`InitError::Init`) |

```rust
use kirby_csms_core::{CsmsConfig, CsmsError, CsmsEvent, CsmsServer};
use serde_json::json;

async fn run() -> Result<(), CsmsError> {
    let csms = CsmsServer::start(CsmsConfig::new("0.0.0.0:9000".parse().unwrap())).await?;
    let mut events = csms.subscribe();
    while let Ok(event) = events.recv().await {
        if let CsmsEvent::Connected { station, .. } = event {
            let reply = csms
                .call(&station, "ChangeConfiguration", json!({ "key": "HeartbeatInterval", "value": "60" }))
                .await?;
            println!("{station}: {}", reply.to_json_string());
        }
    }
    csms.shutdown().await;
    Ok(())
}
```

`call_typed` picks the schemas of the station's protocol, so the same method sends typed OCPP 2.0.1 and 2.1 commands (the 2.0.1 types serve the actions both versions share); the types are in `kirby_ocpp_core::ocpp::v2::messages`. Any action name also works through `call` with a raw payload.

```rust
use kirby_csms_core::{CsmsError, CsmsHandle};
use kirby_ocpp_core::ocpp::v2::messages::{Reset, ResetRequest};

async fn reset(csms: &CsmsHandle, station: &str) -> Result<(), CsmsError> {
    let request: ResetRequest = serde_json::from_value(serde_json::json!({ "type": "OnIdle" }))
        .expect("valid request");
    let answer = csms.call_typed::<Reset>(station, request).await?;
    println!("{station}: {}", serde_json::to_string(&answer).unwrap_or_default());
    Ok(())
}
```

`CsmsHandle::transactions` returns neutral `TransactionRow`s for both protocols (`id` is a number on 1.6 and the station-made string on 2.x, `evse` is set on 2.x only). `StationState` has accessors that work for both: `vendor_model()`, `connector_statuses()`, `active_transactions()`, `active_transaction_count()` and `transaction_rows()`; the 2.x details are in `StationState::v2`.

`CsmsConfig` fields mirror the CLI flags (listen address, subprotocol and transaction id policies, heartbeat interval, history caps, `tls`, `security`, `show_secrets`, `validate_inbound`, ping settings). A subscriber that falls behind the event channel (4096 events) gets `RecvError::Lagged` and loses events. Internals: [architecture.md](architecture.md#csms-internals).

## Related pages

- [configuration.md](configuration.md): every flag and environment variable
- [api.md](api.md): the local HTTP control API, `kirby-csms ctl` and MCP
- [security.md](security.md): profiles, TLS, certificates
- [scenarios.md](scenarios.md): TOML scripts and scenarios
- [emulator.md](emulator.md): the charge point side
- [architecture.md](architecture.md): crate map and contracts
