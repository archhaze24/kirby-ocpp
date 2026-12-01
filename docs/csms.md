# kirby-csms

`kirby-csms` is a terminal OCPP 1.6J, 2.0.1 and 2.1 central system (CSMS) for charge point firmware development and load tests. It accepts any number of stations, answers their CALLs with canned replies, prints everything that happens and sends commands to stations. On an interactive terminal it opens a terminal UI; otherwise it runs headless.

Contents: [Quick start](#quick-start) · [Connecting stations](#connecting-stations) · [Output](#output) · [Terminal UI](#terminal-ui) · [Commands on stdin](#commands-on-stdin) · [HTTP API](#http-api) · [Response rules and fault injection](#response-rules-and-fault-injection) · [Relay to an upstream CSMS](#relay-to-an-upstream-csms) · [Headless behavior](#headless-behavior) · [Exit codes](#exit-codes) · [Use as a library](#use-as-a-library) · [Related pages](#related-pages)

## Quick start

```sh
kirby-csms --listen 0.0.0.0:9000                          # TUI on a terminal, headless otherwise
kirby-csms --listen 127.0.0.1:0 --json --subprotocol omit # free port, JSON lines
kirby-csms --tls-cert cert.pem --tls-key key.pem          # wss://
kirby-csms --script suite.toml --junit junit.xml --timeout 120
echo '{"station":"CP-1","action":"Reset","payload":{"type":"Soft"}}' | kirby-csms
```

Point a station at it, for example the emulator: `kirby-ocpp --url ws://localhost:9000/ocpp --id CP-1`. Every flag and its `KIRBY_CSMS_*` variable is in [configuration.md](configuration.md); precedence is command line, then environment, then default. A TOML file keeps a whole setup (flags, `[[station]]` keys and `[[rule]]` response rules and faults) in one place: `--config FILE`, `--profile NAME`, `--print-config`, `--check-config`, see [kirby-csms configuration file](configuration.md#kirby-csms-configuration-file).

## Connecting stations

- URL: `ws(s)://HOST:PORT/<any prefix>/<station id>`. The station id is the last path segment, 1 to 128 bytes after percent-decoding, without control characters, line separators or bidi overrides (and not `.` or `..`). A connection whose URL holds no such id is refused with HTTP 400 and reported as an `auth_failed` event with `station` `null` and the reason `refused: no valid station id in the URL path (1 to 128 bytes, no control characters)`.
- OCPP 2.0.1 and 2.1 stations connect when the subprotocol policy allows `ocpp2.0.1` or `ocpp2.1`, for example `--subprotocol require:ocpp2.1` or `require:ocpp1.6,ocpp2.0.1,ocpp2.1` (one listener serves all three; the order of the client's offer decides). A 2.1 session is handled like a 2.0.1 one, with the differences listed below. On a 2.x session the station id must also be 1 to 48 characters from `a-z A-Z 0-9 * - _ = + | @ .` (OCPP-J §3.1.1: no colon, because it separates user and password in Basic Auth). Any other id is refused with HTTP 400 and reported as an `auth_failed` event with `station` `null` and the reason `refused: station id is not valid for ocpp2.0.1 (1 to 48 characters from a-z A-Z 0-9 * - _ = + | @ .)` (`ocpp2.1` on a 2.1 session). This check runs before the credentials: a bad id is a 400 whatever the credentials are, bad credentials for a valid id stay a 401. The same id is accepted on `ocpp1.6`.
- A second connection with the same id replaces the first one (the old one shows as "replaced"). When the new connection negotiated another protocol than the old one, the station's tracked state starts afresh (the library emits `StateChanged`), because a 1.6 connector map next to a 2.0.1 transaction list would mislead; a reconnect on the same protocol keeps the state. At security profile 0 nothing authenticates the new connection, so anybody who can reach the listener can take over a live station's id; use a profile or a firewall (see [security.md](security.md)).
- Default WebSocket subprotocol policy is `require:ocpp1.6,ocpp2.0.1,ocpp2.1` (`--subprotocol`: `require:NAME`, `require:A,B` to accept the first offered name on the list, `select:NAME`, `omit`, `reject`). A session that negotiated no subprotocol, or a name the build does not know, is handled as OCPP 1.6. A connection the policy refuses gets HTTP 400 and an `auth_failed` event with the station id of the URL and the reason `refused: no acceptable subprotocol (offered: <names>; policy: <policy>)` (the offered names are cleaned of control characters and cut at 200 characters).
- TLS and authentication: [security.md](security.md). Basic Auth accepts the configured key literally on every protocol. Sessions handled as OCPP 1.6 also accept nonempty, even-length hex keys as decoded bytes (either hex case), as required by OCPP-J 1.6 §6.2.2 for a 40-digit key. Sessions on 2.x accept only the literal form. Binary passwords need not be UTF-8; their authentication challenge omits the UTF-8 charset hint.
- Inbound CALLs are validated against the schemas of the session's protocol by default (`--validate-inbound`). An invalid payload gets a CALLERROR and is not tracked. OCPP 1.6 sessions get `OccurenceConstraintViolation`, `TypeConstraintViolation`, `PropertyConstraintViolation` or `FormationViolation`; OCPP 2.0.1 and 2.1 sessions get the 2.x spelling (`OccurrenceConstraintViolation`, `TypeConstraintViolation`, `PropertyConstraintViolation`, `FormatViolation`), checked against the schemas of their own version. A fault on the same action wins; unknown actions are not checked.
- Actions a charge point may not send get a CALLERROR: `NotSupported` for action names the session's protocol defines, `NotImplemented` for the rest. On a 2.0.1 or 2.1 session `Reset` is `NotSupported` and `Foo` or the 1.6 action `StartTransaction` is `NotImplemented`.
- OCPP 2.0.1 sessions answer the 25 actions a station may send with canned replies that validate against the 2.0.1 response schemas:

  | Action | Reply |
  | --- | --- |
  | `BootNotification` | `Accepted`, `currentTime`, `interval` = `--heartbeat-interval` |
  | `Heartbeat` | `currentTime` |
  | `Authorize`, and `TransactionEvent` when the request carries an `idToken` | `idTokenInfo` with the status below; a `TransactionEvent` without `idToken` is answered `{}` |
  | `DataTransfer` | `Accepted` with `data` `pong` for the vendor id `kirby-ocpp` and ids that start with `kirby-ocpp.`; `UnknownVendorId` for every other vendor (also on OCPP 1.6) |
  | `SignCertificate` | `Accepted`; with a [signing CA](#signing-ca) a `CertificateSigned` follows |
  | `Get15118EVCertificate`, `GetCertificateStatus` | `Failed` (no ISO 15118 backend) |
  | `NotifyEVChargingNeeds`, `NotifyEVChargingSchedule` | `Rejected` |
  | every other station action (`StatusNotification`, `MeterValues`, `NotifyReport`, `SecurityEventNotification`, ...) | `{}` |

  The status of `idTokenInfo` depends on `idToken.idToken`: `BADTAG` and `BLOCKSTART` give `Blocked`; `EXPIREDAUTH` and `EXPIREDSTART` give `Expired`; `CONCURRENTAUTH` and `CONCURRENTSTART` give `ConcurrentTx`; `INVALIDAUTH` and `INVALIDSTART` give `Invalid`; `PARENTAUTH` gives `Accepted` with `groupIdToken` `PARENTTAG`; every other value, and any token of type `NoAuthorization`, gives `Accepted`. The answer to a `TransactionEvent` depends only on the request, so a retried or duplicated event gets the same answer. The boot answer is always `Accepted` unless a rule or fault changes it; after a `Pending` or `Rejected` answer the [registration gate](#registration-gate) applies. OCPP 1.6 sessions answer by idTag in the same way: in `Authorize`, `BADTAG` gives `Blocked`, `INVALIDAUTH` `Invalid`, `CONCURRENTAUTH` `ConcurrentTx`, `PARENTAUTH` `Accepted` with `parentIdTag` `PARENTTAG` and `EXPIREDAUTH` `Accepted` with an `expiryDate` in the past; in `StartTransaction`, `BLOCKSTART` gives `Blocked`, `INVALIDSTART` `Invalid`, `CONCURRENTSTART` `ConcurrentTx` and `EXPIREDSTART` `Accepted` with an `expiryDate` in the past; every other idTag is `Accepted`.
- OCPP 2.1 sessions are checked against the 2.1 schemas and the 2.1 action list (91 actions, 27 more than 2.0.1), and tracked like 2.0.1 sessions; the station's `protocol` and `state.v2.protocol` read `ocpp2.1`. The 36 actions a 2.1 station may send as a CALL get the replies of the table above, valid against the 2.1 response schemas, except `NotifyEVChargingNeeds`, which gets `NoChargingProfile` (no profile follows; on 2.1 `Rejected` makes the station end the transaction), and the 11 that 2.1 added get: `OpenPeriodicEventStream` and `PullDynamicScheduleUpdate` `Accepted`; `VatNumberValidation` `Accepted` with the `vatNumber` (and `evseId`) of the request; `GetCertificateChainStatus` `Failed` for each certificate asked about (no PKI backend); `BatterySwap`, `ClosePeriodicEventStream`, `NotifyDERAlarm`, `NotifyDERStartStop`, `NotifyPriorityCharging`, `NotifySettlement` and `ReportDERControl` `{}`. `NotifyPeriodicEventStream` is a one-way message, not a CALL, and is not handled: a CALL of that name gets `NotSupported`. The terminal UI offers the 55 CSMS actions of 2.1 (the 2.0.1 forms and hotkeys, plus forms for the 15 new actions: `Set DER control` asks for `controlType`, `isDefault` and `controlId` and shows only the control object that type needs, as JSON prefilled with a valid default control (`curve` for the curve and trip types, else the field named after the type, such as `freqDroop`), `Get event streams` is sent at once, and the forms that act on a transaction pick a running one; every request is checked against the 2.1 schema) and marks a 2.1 station `2.1` in the list. A script can declare `ocpp_version = "2.1"`. `--replay` replays 2.0.1 and 2.1 sessions as well (see [Replay](#replay)).
- <a id="registration-gate"></a>Registration gate (OCPP 2.0.1 and 2.1 sessions, B02.FR.09 and B03.FR.07): each session remembers the status of the last BootNotification answer it actually sent (the canned `Accepted`, a rule or a fault payload). After `Pending`, every CALL other than `BootNotification`, `NotifyReport` and the messages the server asked for with a `TriggerMessage` sent in that `Pending` window gets CALLERROR `SecurityError` (`the BootNotification was answered Pending; send BootNotification first`); after `Rejected`, every CALL other than `BootNotification` does. An `Accepted` answer opens the session again, and a session that has not booted yet (a reconnect of an accepted station) is not gated. A fault on the action is applied before the gate; rules and validation come after it. OCPP 1.6 sessions are not gated. Library users switch it off with `CsmsConfig::registration_gate = false`.
- State tracking follows the protocol of the session. For OCPP 2.0.1 and 2.1 the station's `state` keeps the shared fields (boot info, last heartbeat, security events) and a `state.v2` section: EVSEs with their connectors from `StatusNotification` (and from a `NotifyEvent` that reports `Connector` `AvailabilityState`), transactions from `TransactionEvent`, the latest meter readings per EVSE from `MeterValues`, the last charging needs per EVSE from `NotifyEVChargingNeeds` (`state.v2.ev_charging_needs`: requested energy transfer, control mode, departure time, a short summary of the AC, DC and V2X parameters and the answer), and counters; for OCPP 2.1 also `state.v2.v21` with the last settlements and VAT numbers, the DER alarm in force, the running DER controls, the open periodic event streams and the last `BatterySwap` events (bounded lists, see [API](api.md#endpoints)). The Station pane of the terminal UI shows the 2.1 reports on one line (`settlements 1, last Settled 12.50 (5s ago)  VAT DE123 Accepted  DER alarm FreqDroop OverFrequency  DER running 1  event streams 1 open  battery swaps 2, last BatteryIn #3 (5s ago) BAT-0100 12%`) and the charging needs of up to three EVSEs on a line each (`EV needs EVSE 1 AC_BPT DynamicControl, departs 14:00:00 (Accepted)  V2X target 18000 Wh, charge 1380-11000 W`), only when there is something to show. Transactions are keyed by their station-made id (at most 36 characters). A repeated `seqNo` counts as a duplicate and changes nothing else; events may arrive late or out of order, optional fields that an event omits keep their value, and an event after `Ended` never reopens a transaction. Connector keys of 2.0.1 stations read `<evse>/<connector>`. Device-model values from `NotifyReport` are never stored. The shared `certificate_request` holds the last `SignCertificate` of every protocol, with `certificate_type` and `request_id` (2.1) of a 2.x request (`null` when absent and in 1.6). `installed_certificates` holds the answers to `GetInstalledCertificateIds`: in 1.6 per requested `certificateType`, in 2.x per certificate type of the answer. A 2.x request without types sets an entry for every type of the protocol, `NotFound` with no hashes for the types the answer does not list; a `V2GCertificateChain` lists its leaf first, then the sub-CA certificates.
- A transaction whose end the station never reported does not stay running forever: a new transaction on the same connector (OCPP 1.6) or EVSE (OCPP 2.x), and on OCPP 1.6 an `Available` status of its connector, mark it stopped with `inferred_stop` set (`new_transaction`, `available`); a boot alone ends nothing, and a stop report that still arrives completes it. An offline station shows no power for its transactions. Details: [OCPP 1.6J conformance](OCPP_1.6J_CONFORMANCE.md#csms-engine-behavior-kirby-csms-core), [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#csms-side-kirby-csms).
- Per station the server keeps the last `--history-cap` frames (default 1000, also capped at 8 MiB of text; a frame above that cap is kept as the marker `{"truncated":true,"originalBytes":N}`) and the last `--transaction-history-cap` stopped transactions (default 100). Frame events (`--json`, the HTTP event stream, `CsmsEvent::Frame`) carry the same marker for a frame above 64 KiB, so a stalled event consumer cannot hold large frames. Scripts (`wait_call` with `payload_contains` or `capture`) still see the full payload of such a frame: it is read from the station's history. If the history no longer holds it, the step fails with `payload truncated (N bytes)` instead of waiting for the timeout. A malformed text that is valid JSON with a broken OCPP envelope is shown as re-serialized JSON with the value of an `AuthorizationKey` entry replaced by `***`; text that is not valid JSON is shown as `<redacted: invalid JSON>` (both unless `--show-secrets`). Records are never evicted automatically; `F` in the TUI (or `CsmsHandle::forget`) removes a disconnected station.

## Signing CA

With `--signing-ca-cert FILE --signing-ca-key FILE` (both or neither; configuration file keys `signing_ca_cert` and `signing_ca_key` in `[security]`) the server signs station certificates itself, in OCPP 1.6 (Security Whitepaper) and 2.x (A02, A03):

- After it answered a `SignCertificate` with `Accepted` (the canned answer, a rule or a fault payload), it signs the CSR and sends `CertificateSigned` with the signed certificate followed by the CA certificate. A 2.x answer repeats the request's `certificateType`; a 2.1 answer also its `requestId`. A `SignCertificate` answered otherwise, or answered by an upstream CSMS (`--upstream`), is not signed.
- The certificate keeps the subject of the CSR and is valid from the start of yesterday (UTC) until at least 365 days from now; it is never a CA, whatever the CSR asks for. The key usages follow the CSR. For a charging station certificate, a CSR without a key usage gets `digitalSignature`, and a CSR without an extended key usage gets `clientAuth` (the station is the TLS client towards the CSMS); a 2.x request without a type also gets `serverAuth`, because that certificate serves the ISO 15118 link too, where the station is the TLS server. A `V2GCertificate` (or another V2G type) gets exactly the usages its CSR asks for.
- A charging station certificate (OCPP 1.6, a 2.x request of type `ChargingStationCertificate` or without a type) must name the station: its Common Name must equal the station id, as security profile 3 requires (see [security.md](security.md)). Otherwise nothing is sent and the server reports `signing_refused` (`{"type":"signing_refused","ts":..,"station":..,"reason":..}` with `--json` and on the event stream; a line in the station's log in the terminal UI). A `V2GCertificate` names the SECC and is signed without that check.
- The CA file may hold further certificates after the signing one (the issuers of an intermediate CA); they follow it in every chain. The first certificate must be a CA (basic constraints) and match the key, or the server exits with code 2. The key must be unencrypted PKCS#8 (`BEGIN PRIVATE KEY`); convert an `EC PRIVATE KEY` or `RSA PRIVATE KEY` with `openssl pkcs8 -topk8 -nocrypt -in ca.key -out ca-pkcs8.key`. The key file is read like the other key files: keep it private, a warning is printed when group or others can read it (Unix).
- `sign_certificate` signs the station's last CSR again on demand: the [stdin command](#commands-on-stdin), the [script step](scenarios.md#csms-scripts) and `POST /v1/stations/{id}/certificates/sign` of the [HTTP API](api.md#endpoints). It takes `valid_days` (1 to 3650, default 365) and `expired` (`true` issues a certificate that ended yesterday, for tests where the station must refuse it). It fails without a signing CA or when the station has sent no `SignCertificate` since it connected with its current protocol.

## Output

The first output line is the listen address, so `--listen 127.0.0.1:0` works in tests:

```text
listening on ws://127.0.0.1:41234
{"type":"listening","addr":"127.0.0.1:41234","url":"ws://127.0.0.1:41234"}   (with --json)
```

Under the TUI the `listening on ...` line goes to stderr before the screen opens.

After it come up to three more lines. With security profile 0 on a non-loopback listen address: `warning: security profile 0 on a non-loopback address: any peer can connect and take over a station id; see docs/security.md` (with `--json`: `{"type":"warning","text":"security profile 0 on a non-loopback address: ..."}`). Without `--json`: `note: stations connect to ws://<host>:<port>/<prefix>/<station id>`, where an unspecified listen host (`0.0.0.0`, `::`) is shown as `<this-host>`. With `--upstream` (also with `--json`): `note: stations are relayed to wss://csms.example.com/ocpp/<station id>`.

In headless runs (`--no-tui`, `--script`, a pipe) all of these lines go to stdout, through the same ordered queue as the events, so each line is whole and `listening on ...` is always first, also when stderr is redirected into the same file (`kirby-csms ... > csms.log 2>&1`). Under the TUI they go to stderr, before the screen opens. Errors always go to stderr.

Then one line per event:

| Event (`"type"`) | Text line | Notes |
| --- | --- | --- |
| `connected` | `HH:MM:SS.mmm CP-1 connected from 10.0.0.5:4242 (ocpp1.6, profile 2)` | JSON adds `remote_addr` and `protocol` (the negotiated WebSocket subprotocol, `null` when none was selected); the text shows `no subprotocol` then, and the security profile number |
| `disconnected` | `... CP-1 disconnected (reason)` | `reason` field in JSON, for example `ping_timeout`, or `upstream_closed` when the relay connection failed or ended |
| `frame` | `... CP-1 <- [2,"id","Heartbeat",{}]` | `<-` from the station, `->` to it; JSON has `direction` `in` / `out` |
| `state` | `... CP-1 state: connectors [1=Available] active transactions [123]` | only when connector statuses or active transactions changed |
| `malformed` | `... CP-1 sent malformed text: ...` | |
| `forgotten` | `... CP-1 forgotten` | |
| `upstream_failed` | `... CP-1 upstream failed: closed by upstream (4000)` | relay mode only, see [Relay to an upstream CSMS](#relay-to-an-upstream-csms); JSON: `{"type":"upstream_failed","ts":..,"station":..,"url":..,"reason":..}`, `url` without user name or password |
| `auth_failed` | `... CP-1 refused (reason) from ADDR` | JSON: `{"type":"auth_failed","station":..,"remote_addr":..,"reason":..}`; `station` is `null` when the TLS handshake failed or the URL holds no valid station id |
| `signing_refused` | `... CP-1 certificate not signed: the CSR common name "CP-2" is not the station id` | with a [signing CA](#signing-ca) only; JSON: `{"type":"signing_refused","ts":..,"station":..,"reason":..}` |
| `listening`, `api_listening` | `listening on URL`, `api listening on URL` | startup lines, see above; JSON has `addr` and `url` |
| `web_ui` | `web UI on URL` | after `api_listening` when `--web` is on; JSON has `url` |
| `warning` | `warning: ...` | the security profile 0 warning at startup; JSON `{"type":"warning","text":..}` |
| `note` | `note: ...` | for example lines dropped because the output could not keep up, or the `stations connect to ...` startup line; JSON `{"type":"note","text":..}` |

JSON events carry `ts` (RFC 3339, milliseconds), except the startup and housekeeping events `listening`, `api_listening`, `web_ui`, `warning` and `note`, which have none. Text supplied by stations is shown with control characters replaced, because station ids and payloads are attacker-controlled. `AuthorizationKey` values in frames are replaced by `***` unless `--show-secrets` is set; see [security.md](security.md#redaction-and---show-secrets).

`--log-file PATH` appends every event as a JSON line, also under the TUI. Stdout and the log file are written by helper threads: if nobody reads stdout, the process keeps running, the log file keeps being written, and the lines that did not fit are dropped with a `note` line saying how many.

## Terminal UI

With a terminal on both stdin and stdout and none of `--no-tui`, `--json`, `--script`, `--stdin`, the UI opens. `--no-tui` (or `KIRBY_CSMS_NO_TUI=1`) keeps it headless. If the terminal cannot be set up, the server runs headless and says so. Quitting the UI (`q`, `Ctrl-C`) shuts the server down. `q` asks first while stations are connected or commands are pending (`y` or `q` quits, `n` or `Esc` stays); `Ctrl-C` quits at once.

Layout:

- Left: the stations (`●` green connected, gray `○` disconnected, yellow `●` replaced by a newer connection; vendor and model; the protocol as `1.6`, `2.0.1` or `2.1`; `txN` active transactions). The header shows the listen address, connected/total stations and frame counters.
- Right, top: details of the selected station. The first line is a summary (`1 EVSE · 1 tx · 7.2 kW · 2 security events`); the second line is the same for every protocol (connection, protocol, boot, last heartbeat), then the counters of the protocol, boot details, firmware and diagnostics status, security information and the connector and transaction tables.
- Transactions table: `Wh` is the energy delivered (the meter register minus the reading at the start; an ended transaction uses its stop reading). When the start reading is unknown the cell shows the register followed by `*`. `W` is the last power reading of a running transaction and `-` once it ended. The transaction popup (`Enter` on a row) starts with a summary: state, times, `Delivered` (with the meter and the start reading, or `unknown (start reading missing)` and the meter), `Power`, and for OCPP 2.1 `Tariff`, `Limit` (whichever of `max energy`, `max time`, `max cost`, `max SoC` the station reported), `Cost` with its currency (`running` while active, `final` after the end, with and without tax as reported) and `Priority`; a line appears only when the station reported it. The full record follows. On 2.1 the summary line adds the running cost (`cost 3.20 EUR`) when every running transaction reported one in the same currency, and the `State` column adds the cost where it fits.
- Right, bottom: the frame log of that station with CALL/RESULT correlation and round-trip times. Each row carries the key fields of the payload (`RequestStartTransaction remoteStartId=1 idToken=TAG1`, `Reset type=Soft`); an OCPP 2.1 SEND frame is a `SEND` row with its fields (`SEND NotifyPeriodicEventStream id=1 ... data[2]`). The title reads `Log: CP-16 [filter: calls]`. The frame detail (`Enter`) shows the request first, then the answer.
- In a terminal below 100 columns the panes stack. Up to 25 body rows the station list shrinks to the selected row and its count, the details take most of the height and the log keeps a few rows. A pane whose content is cut says so: `▲ N more` / `▼ N more` on its border or table, and the selected row always stays in view. `Enter` on a transaction row acts only on a row that is on screen.
- `z` zooms the focused pane (stations, details, log) to the whole body; `Esc` or `z` restores it and the footer shows `z unzoom` meanwhile.
- Before any station has connected the details pane shows the listen address, a station URL to copy (`ws://<this-host>:9000/<station id>` for an unspecified listen host; a path prefix before the id is accepted) and, at security profile 0, a secondary-text note that any peer can connect. The footer always ends with the `? help` and `: actions` hints, even in a narrow terminal. `?` opens a help popup with three sections: the focused pane (Stations, Details or Log), `Common tasks` on the selected station (start, stop, reset, trigger, availability, unlock, configuration or variables, faults and rules; `:` holds the rest) and `General`. `Left`/`Right` switch the section, `Up/Down` or `j/k`, `PageUp/PageDown` and `Home/End` scroll, the bottom row shows `▲ N more` / `▼ N more` for the text that is cut, and `Esc` or `?` closes it.
- The UI needs at least 24 columns by 8 rows; a smaller terminal shows `need 24x8, have WxH` until it is resized. The help popup wraps to the terminal width and fits the smallest size, and long station ids are shortened in the middle so ids with a common prefix stay apart.
- Header chips: `security profile N`, `N auth failures` (refused connections also show as a status-line notice, at most one per second), `N pending` commands, and the pending fault count and rule actions while any is active.

Navigation:

| Key | Action |
| --- | --- |
| `Up` `Down` `j` `k`, `PgUp` `PgDn`, `Home` `End` | move in the focused pane |
| `Left` `Right` `Tab` `Shift-Tab` | focus the station list / the details (when a station is selected) / the log |
| `/` | narrow the focused pane: filter the stations by id (fuzzy), or search the log when the log pane is focused (`s` also searches the log) |
| `z` | zoom the focused pane to the whole body; `z` or `Esc` restores |
| `Esc` | unzoom, else clear the log search, then the station filter |
| `W` | pending commands with their elapsed time; `x` or `Delete` cancels the selected one, `Esc` closes (see below) |
| `a` | log of the selected station / merged live log of all stations |
| `Enter` (log) | frame detail with pretty JSON and its request or answer (`c` copies) |
| `y` `Y` | copy the row / all visible rows (clipboard tool, else OSC 52) |
| `f` `s` `p` `G` | log filter (all, calls, errors, from stations), search, pause/follow, newest |
| `:` | command palette: fuzzy search over every action below, each row with its key; unavailable ones are dimmed with the reason. Without a query the common actions come first (start, stop, reset, trigger, availability, unlock, configuration or variables, faults and rules), then the rest grouped by task (transactions, configuration, smart charging, tariffs, certificates, firmware and diagnostics); actions only OCPP 2.1 has come last. The empty prompt shows a dim `type to filter`; `▲ N more` / `▼ N more` on the border count the rows that do not fit |
| `?` | help |
| `q`, `Ctrl-C` | quit (`q` asks while stations are connected or commands are pending) |

Actions on the selected station:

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
| `B` | SendLocalList (Differential or Full; entries as comma separated `idTag[:status]`, status defaults to Accepted, `idTag:-` deletes in a differential update, at most 100 entries) |
| `D` | DataTransfer |
| `w` | raw call: any central system action with a JSON payload checked against its request schema (an empty payload field sends `{}`) |
| `l` | GetLog |
| `I` `d` `L` | InstallCertificate (paste the PEM; line breaks become spaces in the field and are rebuilt on submit) / DeleteCertificate / GetInstalledCertificateIds |
| `E` | ExtendedTriggerMessage (`SignChargePointCertificate` preselected) |
| `S` `X` | SignedUpdateFirmware / CertificateSigned |
| `e` | the last 100 security events the station reported (scrollable); the Station pane shows the last three, the last log and signed firmware status and a CSR marker. A CSR answered `Accepted` that no `CertificateSigned` followed within 3 s adds `CSR not signed: needs --signing-ca-cert/-key, or send CertificateSigned (X)` (see [Signing CA](#signing-ca)); a CSR the signing CA refused shows `CSR not signed: <reason>` instead |
| `r` | the last results of the selected station (`Enter` opens one) |
| `m` | response rule (all stations), see below |
| `i` | inject a fault (all stations), see below |
| `M` | clear every response rule and pending fault (asks first); one rule can be removed from the palette |
| `F` | forget a disconnected station and its state (asks first) |
| `n` | copy the station id |

Form titles name the target: `Reset → CP-16 (1.6)`. The cursor starts on the first empty field the form needs (`idTag` of `ReserveNow`), else on the first field. A selector with a single value is not shown. A form grows with the terminal from 90 up to 120 columns, and the hint of the focused field (or an error) wraps over up to three lines. In a text field with a prefilled value, the first printable key (or a paste) replaces the value; a cursor key, `Home`, `End` or `Backspace` keeps it for editing. A raw JSON payload keeps its template whatever is typed. A selector takes typing too: a digit picks the n-th value, letters pick the first value that starts with them (`h` picks `Hard`, `so` picks `Soft`). A raw JSON payload field starts with the smallest payload that is valid for the action (`Set variables` starts with a `HeartbeatInterval` entry), taken from the request schema; it opens with the cursor at the start, so the beginning of a template wider than the field is the part that shows (`End` goes to the end); an empty required field reads as a hint (`required`) until it is edited or a send is attempted. Forms: `Tab` next field, `Left` `Right` or a letter picks an option, `Enter` sends, `Esc` cancels. Fields are checked as you type and the request is checked against the schema of the station's OCPP version before anything is sent; errors show under the field. A field takes at most 256 KiB (typed or pasted; the rest is dropped and the field says so). DataTransfer limits `vendorId` to 255 characters, `messageId` to 50 and `data` to 64 KiB. Ids and numbers are trimmed; the values of ChangeConfiguration and DataTransfer `data` keep their leading and trailing spaces.

OCPP 2.0.1 stations (marked `2.0.1` in the list; 2.1 stations, marked `2.1`, get the same views): the details show the boot reason, the EVSE connectors with their 2.0.1 status, the transactions (first characters of the id, `EVSE/connector`, `idToken`, charging state (`EVConn`, `SuspEV` and `SuspEVSE` in a table narrower than 90 columns), energy, power, `active` or `ended` with the stop reason; select a row and press `Enter` for a summary and every field of the record, with the full id), the event counters and the progress of the last `NotifyReport` (`report #6: 3 parts so far, more to come`, then `report #6 complete: 4 parts`; the variables themselves are in the `NotifyReport` frames of the log). The palette and the hotkeys follow the station's version; every 2.0.1 CSMS action is in the palette, with a form built from its fields (a JSON field for actions with nested payloads). An action of the same task keeps its 1.6 key. Hotkeys on a 2.0.1 station:

| Key | Action |
| --- | --- |
| `R` | Reset (`Immediate` or `OnIdle`, plus `ImmediateAndResume` on a 2.1 station; asks first) |
| `t` / `x` | RequestStartTransaction / RequestStopTransaction (picks an active transaction) |
| `g` / `c` | GetVariables / SetVariables |
| `b` | GetBaseReport (the answer is a status; the report arrives as `NotifyReport` frames) |
| `s` | GetTransactionStatus (with the station list focused; in the log pane `s` searches) |
| `T`, `u`, `A`, `C`, `D` | TriggerMessage (`StatusNotification` for EVSE 1, connector 1 preselected; the EVSE and connector are required for `StatusNotification` and optional, empty, for the other messages), UnlockConnector, ChangeAvailability, ClearCache, DataTransfer |
| `P`, `K`, `H` | SetChargingProfile (a `Relative` default profile of 16 A prefilled), ClearChargingProfile, GetCompositeSchedule |
| `V`, `B` | ReserveNow, SendLocalList |
| `I`, `d`, `L`, `X` | InstallCertificate, DeleteCertificate, GetInstalledCertificateIds, CertificateSigned |
| `U`, `l` | UpdateFirmware, GetLog (raw payloads) |

The other typed 2.0.1 actions have a form in the palette (`:`): `SendLocalList`, `GetLocalListVersion`, `ReserveNow`, `CancelReservation`, `GetReport` and the smart charging actions `SetChargingProfile` (`evseId`, the profile as JSON), `ClearChargingProfile` (`chargingProfileId`, or the criteria EVSE, purpose and stack level; without input every profile is cleared), `GetChargingProfiles` (`requestId` and at least one filter: purpose, stack level, profile ids as a JSON array, limit sources as a JSON array; `evseId` is optional) and `GetCompositeSchedule` (`duration`, default 3600, `evseId`, default 0 for the station, optional `chargingRateUnit`), and `CostUpdated` (`totalCost`, `transactionId`). The certificate actions have forms too: `InstallCertificate` (type and pasted PEM), `GetInstalledCertificateIds` (optional types as a JSON array; the answer opens with one entry per certificate, the sub-CA certificates of a V2G chain below it), `DeleteCertificate` (hash algorithm and the three hashes, as listed by `GetInstalledCertificateIds`) and `CertificateSigned` (pasted PEM chain, optional type, and on 2.1 the optional `requestId`). `SetNetworkProfile` has a form as well: slot (default 1), `ocppCsmsUrl`, `securityProfile`, interface, transport, `messageTimeout` (default 30) and `ocppVersion` (default `OCPP20`); on 2.1 the interface defaults to `Any`, `ocppVersion` is optional and `identity` and `basicAuthPassword` are added. The station's `ReportChargingProfiles` arrives as a CALL in the log. A 1.6 hotkey whose task a 2.x action of another name does points to it (`Extended trigger message: use Trigger message (T) on OCPP 2.0.1 stations`; `S` points to `U`, `O` to `l`); a key of a 2.x action on a 1.6 station says `<action>: not available for OCPP 1.6 stations`. The response rule and fault forms start with a protocol field (default: the selected station's); a rule or fault limited to a protocol applies only to stations that speak it, `(all)` applies to every station as before.

Pending commands: `W` (or `Show pending calls` in the palette) lists every command that waits for a station, oldest first, with the time since it was sent (`7s`, `1m05s`; the list updates every second). `x` cancels the selected one: the UI stops waiting and reports `cancelled` in the status line and the results history. The command itself is already on the wire and cannot be recalled; the engine releases the station's call queue when the call timeout (`--call-timeout`) has passed, and an answer that still arrives is recorded in the log and ignored. A command sent to that station meanwhile waits behind it, and the status line says so (`ClearCache to CP-1 waits for the station to answer the cancelled ClearCache, at most 28 s`). The footer shows `W pending` while commands wait.

Colors and markers: every state is also written in words or marks, so `--color never` (or a non-empty `NO_COLOR`; `--color always` wins over it) draws the same screen without color: filled chips and the selected row are reverse video, errors and warnings are bold, a replaced station shows `◐`, and log lines start with `i`, `+`, `!` or `x` (info, success, warning, error) instead of `●`. `--time utc|local|none` sets the clock in front of log rows (default `utc`, the same as before; copy and export keep UTC).

Results: commands run in the background, several can be in flight (the header shows `N pending`). The answer appears in the status line (`Reset (Soft) on CP-1: Accepted`, or the CALLERROR code and text, or a timeout; a 2.x answer that is not accepted adds the reason, `SetChargingProfile on CP-1: Rejected (InvalidSchedule) — <additionalInfo>`) and is kept in a history of the last 20 results per station (`r`). Answers that carry content (GetConfiguration as a readable key list with `(readonly)` marks and unknown keys, raw calls, DataTransfer with data, GetCompositeSchedule, hash data) open in a popup (`c` copies); an answer that holds only a status (and its reason) stays in the status line. Popups wrap long lines, a JSON string continues indented under its key.

## Commands on stdin

Without `--script`, when stdin is not a terminal (or with `--stdin`), each input line is a JSON object and gets exactly one answer line. End of input does not stop the server. Answers are always JSON, also without `--json`.

```text
{"station":"CP-1","action":"ChangeConfiguration","payload":{"key":"HeartbeatInterval","value":"60"},"timeout_ms":5000,"id":"my-tag"}
-> {"type":"result","station":"CP-1","action":"ChangeConfiguration","ok":true,"result":{"status":"Accepted"},"id":"my-tag"}
-> {"type":"result","station":"CP-1","action":"Reset","ok":false,"error":"CALLERROR NotSupported: ..."}
{"cmd":"stations"}
-> {"type":"stations","stations":[{"active_transactions":[],"connected":true,"connectors":{"1":"Available"},"id":"CP-1","model":"...","protocol":"ocpp1.6","received_calls":3,"remote_addr":"127.0.0.1:4242","security_events":0,"vendor":"..."}]}
```

| Field | Meaning |
| --- | --- |
| `station`, `action` | required for a CALL; strings |
| `payload` | request payload, default `{}`; sent as given, not schema-checked, so malformed requests can be tested |
| `timeout_ms` | 1 to 86 400 000, default `--call-timeout` (30 s) |
| `id` | optional tag echoed in the answer |
| `cmd` | A command instead of a CALL: `stations`, `history`, `forget`, `rules`, `faults` or `sign_certificate`, see below |

Commands (a line with `cmd` needs no `action`; `id` is echoed like for a CALL; a failure is an `"ok":false` result with the `error` text and, when the line names one, the `station`):

| Line | Answer |
| --- | --- |
| `{"cmd":"stations"}` | `{"type":"stations","stations":[...]}` |
| `{"cmd":"history","station":"CP-1","limit":50}` | `{"type":"history","station":"CP-1","frames":[...]}`: the newest `limit` frames (default all), oldest first, shaped like the `--json` frame lines and redacted like them (`AuthorizationKey` is `***` unless `--show-secrets`); an unknown station is an error |
| `{"cmd":"forget","station":"CP-1"}` | `{"type":"forgotten","station":"CP-1","forgotten":true}`; an unknown or a connected station is an error |
| `{"cmd":"rules"}` (or `"op":"list"`, optional `station`) | `{"type":"rules","global":["Heartbeat"],"scoped":[{"station","action","protocol","payload"}]}`: actions with a global rule, and the per-station rules (of `station` only, when given; `station` is `null` for a global rule limited to a protocol) |
| `{"cmd":"rules","op":"set","action":"Authorize","payload":{...},"station":"CP-1","protocol":"ocpp1.6"}` | `{"type":"rule","action":..,"station":..,"protocol":..,"set":true}`; `station` and `protocol` are optional, `payload` must be an object, `action` must be a charge-point action of the protocol; a rule beyond the [caps](api.md#rules-and-faults) is an error |
| `{"cmd":"rules","op":"clear","action":"Authorize","station":"CP-1"}` | `{"type":"rule",..,"cleared":true\|false}` |
| `{"cmd":"faults"}` (or `"op":"list"`, optional `station`) | `{"type":"faults","remaining":N,"faults":[{"id","scope","station","protocol","action","kind","remaining"}]}` |
| `{"cmd":"faults","op":"inject","action":"Heartbeat","kind":"silence","times":2,"station":"CP-1","protocol":"ocpp1.6","payload":{...}}` | `{"type":"fault","injected":true,"fault_id":"f1","remaining":2}`; the optional request tag `id` is echoed as `id`; `kind`, `times` (default 1) and `payload` follow the [fault rules](#response-rules-and-fault-injection) |
| `{"cmd":"faults","op":"remove","fault_id":"f1"}` | `{"type":"fault","fault_id":"f1","removed":true\|false}`. The fault id is `fault_id` on stdin because `id` is the request tag of every stdin command; the HTTP API calls it `id` |
| `{"cmd":"faults","op":"clear"}` | `{"type":"faults","remaining":0,"faults":[]}`: drops every fault of every scope |
| `{"cmd":"sign_certificate","station":"CP-1","valid_days":30,"expired":false,"timeout_ms":5000}` | The result of the `CertificateSigned` call, like a CALL line (`"action":"CertificateSigned"`); `valid_days`, `expired` and `timeout_ms` are optional. Without a [signing CA](#signing-ca), or before the station sent a `SignCertificate`, an `"ok":false` result with the reason |

Rules:

- Answers can arrive out of order (a slow command does not hold back later ones). Match them by `id`, not by position.
- A CALLERROR, a timeout, an unknown station or a bad line (invalid JSON, not an object, invalid UTF-8, longer than 1 MiB) is an `"ok":false` result with an `error` text, never a crash. A CALLERROR answer also carries `code` and `details`.
- At most 256 commands are in flight; the reader waits while all slots are busy.
- Response rules and faults are available through the `rules` and `faults` commands, the TUI, [scripts](scenarios.md#steps) and the HTTP API.

## HTTP API

`--api-listen 127.0.0.1:9100` starts a local JSON HTTP API next to the server (off by default; works with the TUI, headless and `--script`): list stations, read state and frame history (with cursors, filters and CSV or NDJSON export), list transactions, send CALLs, sign station certificates again ([Signing CA](#signing-ca)), forget stations, stream events (SSE, resumable with `Last-Event-ID`), scrape Prometheus metrics and manage response rules and faults. See [History, export and metrics](api.md#history-export-and-metrics).
- Calls share the 256-command limit with stdin. The answer is the stdin result object without `type`, `station` and `action`, plus an `outcome` field; stdin answers are unchanged. After the `listening` line the server prints `api listening on http://ADDR` (`https://` with TLS) (`{"type":"api_listening","addr":..,"url":..}` with `--json`).
- A non-loopback address needs `--api-token` / `--api-token-file` and `--api-tls-cert` / `--api-tls-key` (HTTPS, optional client certificates with `--api-tls-client-ca`); without a token browser-like requests (`Origin`, cross-site, non-loopback `Host`) are refused. Plain HTTP is for loopback. The shapes are a versioned contract (`/v1`, `api_version` 1; a release that serves OCPP 2.0.1 or 2.1 on the same listener keeps them). Endpoints, error codes, auth model and examples: [api.md](api.md). `kirby-csms ctl` drives a running server through the API from a shell, see [Command-line client](api.md#command-line-client).

## Web UI

`--web` serves a browser UI on the API listener, next to the terminal UI or headless mode. Without `--api-listen` it listens on `127.0.0.1:9100`; the server prints `web UI on http://127.0.0.1:9100/` and the terminal UI shows the address while no station is selected. The page uses the same API: with an API token it asks for the token, without one it is accepted from its own address only. Security details: [api.md](api.md#web-ui).

The UI is part of the release archives, the npm packages and the container image. A binary built from source includes it only after `trunk build --release` in `crates/kirby-csms-web` ([development.md](development.md#web-ui)); otherwise `/` shows a "Web UI not built" page and the API works as usual.

**Token.** With `--api-token` or `--api-token-file` the page opens a dialog and asks for the token. It sends the token as a bearer on every request, keeps it in the browser's session storage (gone when the tab closes) and asks again when the server answers `401`. Without a token nothing is asked. Use `--api-tls-cert` and `--api-tls-key` when the page is reached over a network, since the token travels with every request.

**Layout.** The header shows the version, the number of stations and how many are connected (outside the fleet overview, which says it itself), the state of the live event stream (`Live`, `Connecting`, `Reconnecting`) and a theme switch. The theme follows the system setting until the switch is used; the choice is remembered in the browser. The stream reconnects with a growing delay and resumes after the last event it saw. The station list at the left shows a status dot, the id, the protocol version and the line of the fleet card (what deviates, or `Idle`; vendor and model in its tooltip); the filter above it matches id, vendor, model and protocol. On wide screens the list steps aside on the fleet overview and the transactions view; on narrow screens it opens from the menu button.

**Addresses.** The screen is part of the URL, so a reload, a bookmark, the back button and a shared link return to it: `#/` is the fleet overview, `#/stations/<id>/<tab>` a station (`<tab>` is `overview`, `log`, `commands` or `rules`; the id is percent-encoded) and `#/transactions` the transactions view. An id the server does not know opens the fleet overview with a note.

**Fleet overview.** The landing page has one compact card per station: protocol, how long ago the last activity was (the latest frame or connection event; the time in the tooltip) and the status of every connector in the tooltip. The line under the id names only what deviates from a connected, idle station: offline, faulted connectors, connectors in use by status, unavailable connectors, running transactions; only a fault is red. The station list and the station header show the same line. Toggles above the cards show only the stations that need attention, are offline, are in use or are idle, each with its count. A click opens the station; on narrow screens the cards are the station list.

**Times.** A time of today reads `HH:MM:SS`, any other day `YYYY-MM-DD HH:MM`; hover a time for the full date and time.

**Station screens.** Select a station to open its page. The header shows the connection state, what deviates (as in the station list), model and vendor, and the time of the last activity (last seen while disconnected); a disconnected station has a `Forget` button that needs a second click (`Confirm forget`).
- *Overview*: a grid of connectors (or EVSEs and their connectors for OCPP 2.x) first; a connector with a running transaction shows its delivered energy, power, short id and token, an idle 2.x EVSE its latest energy and power. Then the transactions of the station with delivered energy, power and, for OCPP 2.1 stations that report it, the cost; for an OCPP 2.x station that reported any, the *Station reports*: the last charging needs per EVSE with the CSMS answer (`state.v2.ev_charging_needs`, 2.0.1 and 2.1) and, from `state.v2.v21`, the DER alarm in force and the running DER controls, the open event streams, the settlements, the VAT number checks and the battery swaps, newest first; and last the station details: connection facts (the address of a disconnected station is its last one) and boot data. Long transaction ids are shortened; hover for the whole id or use the copy button. On narrow screens the tables turn into cards. Quick actions open the Commands tab with the action and its fields filled in; nothing is sent until `Send` is pressed there: `Start` (or `Stop` while a transaction runs on it) and `Unlock` on a connector, `Stop` on a running transaction. They are disabled while the station is offline, and `Start` also on a faulted or unavailable connector.
- *Log*: the frames of the station, live and loaded from the history when the tab opens, in the height of the window. Each row shows the time, whether the station sent the frame (`In`) or the CSMS did (`Out`), the kind, the action and a summary; a CALLERROR row is red. Filter by action, kind and direction (a reply matches the action of its CALL), pause the list, let it follow the newest frame, clear it, and click a frame to open its detail: action, kind, direction in words, time, message id, the payload (scrolls sideways, with a copy button) and the frame that goes with it, the answer to a CALL or the CALL of an answer (`Show frame` jumps to it). On narrow screens the detail fills the screen. `Escape` or `Close` returns to the list.
- *Commands*: the actions the server can send in the station's protocol, searchable and grouped (OCPP 1.6: core and security; 2.x: by functional block, the most used first: remote control, provisioning, smart charging, reservation, authorization, tariffs and cost, security, firmware, diagnostics and the rest), from `GET /v1/actions`; `Enter` in the search picks the only match. Each action opens a form built from its fields (text, numbers, choices, booleans, times that start at the current time, PEM text, a picker of the running transactions that shows the short id, the place and the token and is disabled while none runs). The rules are those of the terminal UI forms: an empty optional field is left out, a dotted field name builds a nested object, and numbers, times and JSON are checked before sending. The `SetDERControl` form shows only the control object the chosen DER control type needs, required and prefilled with a valid default control. A refusal adds one line to its result, `Rejected (NotEnabled): <the station's words>`, and the answer JSON wraps. Actions without a form take raw JSON, prefilled with a template; actions without input send with one click; `Custom call` sends any action name with any JSON payload. `Send` is disabled while the station is offline, and `Reset` asks for a second click (`Confirm reset`). On narrow screens the page scrolls to the form and the cursor lands in its first empty field. `Ctrl+Enter` sends from a JSON editor.
  The *Results* panel (beside the form on wide screens, under it otherwise) lists each answer with its outcome (`Answered`, `Call error`, `Timeout`, or `Not sent` when the API did not deliver the call), the `status` of the station's payload, the payload or the error code and description, and the time. `Raw` shows the whole API answer instead.
- *Rules and faults*: the station's response rules and the global rules (set, list, clear), and the stored faults with a form to inject one for this station or for every station ([Response rules and fault injection](#response-rules-and-fault-injection)). The forms stay closed until `Add rule` or `Add fault` is pressed.

**Transactions.** The `Transactions` button in the header lists the transactions of every station (newest first), filtered by state and station, and `Download CSV` saves the rows on screen as a file: the columns of the API's CSV export plus delivered energy and cost. The list loads again by itself when a station reports a transaction event.

**Keyboard.** `/` focuses the station filter, `Escape` closes the station list on narrow screens and the frame detail, `Enter` sends a form. All text that comes from stations is shown as text, never as HTML.

## Response rules and fault injection

Both apply to CALLs sent by stations (not to commands sent by the CSMS). By default they apply to all stations, not to the selected one; a rule or fault can be limited to one station (exact id), to one protocol (`ocpp1.6`) or to both.

- Response rule (`m`): answer every CALL of one action with a fixed CALLRESULT payload, for example `{"status":"Rejected"}` for `Authorize`. The payload is not validated, so it can break the schema on purpose. The form's last field limits it to one station (empty means all stations). Remove one rule from the palette (rules of a station are listed as `Action@station`, rules limited to one protocol as `Action [protocol]`); `M` clears all, rules of stations included.
- Fault (`i`): for the next N occurrences of an action (N up to 1 000 000) do something else than the normal answer. Faults win over rules and over the canned replies. The form has the same optional station field.

For one CALL the engine picks, first match wins:
1. a fault of that station, then a global fault; each group in the order the faults were injected, and a CALL uses up one occurrence of one fault;
2. schema validation, when `validate_inbound` is on (a fault still wins over it);
3. the rule of that station for the action;
4. the global rule that names the station's protocol (from a `[[rule]]` block with `protocol`; one per action and protocol, so a block per protocol for the same action all stay);
5. the global rule without a protocol (one per action; setting it again replaces it);
6. the default answer.

A rule or fault with a `protocol` applies only to stations that negotiated it; a station that negotiated no subprotocol matches only rules and faults without a `protocol`. A rule or fault without a `protocol` applies to every protocol by action name, and the payload of a rule is sent as given. When one listener serves several OCPP versions, give a rule whose payload has the shape of one version (an `Authorize` answer with `idTagInfo`, or one with `idTokenInfo`) a `protocol`, otherwise it also answers stations of the other version. Rules and faults of a station stay when the station is forgotten. Faults are listed with an opaque id (`f1`, ...) that stays valid until the fault is used up or removed; remove one by id over the API, stdin or a script.

| Fault kind | Effect |
| --- | --- |
| `call_error` | CALLERROR `InternalError` ("injected CALLERROR") |
| `silence` | no reply; the station's call times out |
| `close` | close the WebSocket with code 1011 without replying |
| `invalid_payload` | CALLRESULT with the payload you give, as is (for example schema-invalid) |
| `result` | the same CALLRESULT, for a regular answer to the next CALLs only, listed as `result`: `kirby-csms ctl faults add BootNotification --kind result --times 1 --payload '{"status":"Pending","interval":5,"currentTime":"2030-01-01T00:00:00Z"}'` answers the next boot `Pending` and later ones as usual. A response rule answers every CALL until it is cleared |

Scripts, stdin and the HTTP API check faults the same way: the action name is 1 to 128 bytes without control characters, `times` is 1 to 1 000 000, a station id is 1 to 128 bytes, and at most 1000 faults (100 for one station, 8 MiB of text in all) and 1000 scoped rules (rules of stations and global rules that carry a protocol; 64 for one station, 8 MiB of text in all) are stored at once.

Rules and faults can also be installed at start from `[[rule]]` blocks of a [configuration file](configuration.md#blocks) (`behavior = "respond"` or a fault kind). Without `station` they apply to all stations. They are installed before the first connection is accepted; clients connecting during initialization wait in the listener's backlog. A refused rule exits with code 2 without accepting stations. Script and API rules apply at runtime.

In scripts the same exist as the `respond`, `clear_respond` and `inject_fault` steps (with optional `station` and `protocol`), plus `remove_fault`, `faults` and `rules`, see [scenarios.md](scenarios.md#steps). The emulator has the mirror feature for CSMS commands ([emulator.md](emulator.md)).

## Relay to an upstream CSMS

With `--upstream URL` the server sits between the stations and another CSMS: every station that connects is relayed to `URL/<station id>` (the id is appended as one path segment unless the URL already ends with it, like the emulator's `--url`). Watch and record the traffic of a real backend, answer chosen CALLs locally, break answers on purpose and still send own commands.

```sh
kirby-csms --upstream wss://csms.example.com/ocpp                 # system roots
kirby-csms --upstream wss://10.0.0.7/ocpp --upstream-ca ca.pem    # private CA
```

- The station's handshake is checked here first (station id, `--security-profile`, `--subprotocol`). Then the upstream connection opens, offering exactly the negotiated subprotocol and passing the station's `Authorization` header unchanged (also at profile 0, where it is not checked here). The upstream must select the same subprotocol. A URL with a user name or password is refused.
- Station CALLs: a matching fault, then a matching rule of the station, then a global rule is applied here as described above, and the CALL never reaches the upstream. Every other CALL goes to the upstream unchanged and its answer comes back unchanged. The canned replies, `--validate-inbound`, `--heartbeat-interval` and `--transaction-ids` do not apply: the upstream answers. Tracked state (boot data, connectors, transactions) follows the relayed answers as if this server had sent them.
- Upstream CALLs reach the station unchanged, and the station's answers go back unchanged. One exception: an upstream CALL id that starts with `csms-` could clash with the ids of this server's own commands, so the station sees it as `csms-u<n>` (counted per connection), and the answer goes upstream with the original id. History and recordings show the id the station saw. OCPP 2.1 SEND and CALLRESULTERROR frames and malformed text pass in both directions (malformed station text is still reported as `malformed`, without a local error reply); binary frames are dropped. The frame size limit applies to both connections.
- Own commands (terminal UI, web UI, API, stdin, scripts, scheduled commands) still go to the station; their answers stay here. One CALL at a time is outstanding towards a station: an own command waits for the station's answer to an upstream CALL and the other way around. Up to 64 upstream CALLs wait in line (and up to 64 station CALLs wait for upstream answers); beyond that both connections are closed with code 1011 and an `upstream_failed` event with the reason `relay queue full`. A command that timed out keeps its place until its late answer or the disconnect.
- History, events, recording and redaction cover the station's connection as without relay; the upstream connection is not recorded separately.
- The upstream connection gets 10 seconds for TCP, TLS and the WebSocket handshake. Messages the station sends meanwhile wait and are handled once the upstream connection is open (up to 64; one more closes the station with code 1011 and `relay queue full`); a station that closes meanwhile cancels the upstream connection. When it fails (unreachable, TLS error, HTTP refusal, another subprotocol), the station is closed with code 1011 and the reason `upstream unavailable`. When the upstream closes later, the station is closed with the upstream's code (1000, 1001 or 3000 to 4999; otherwise 1011 `upstream closed`). Both print an `upstream_failed` event (`CP-1 upstream failed: closed by upstream (4000)`, 1006 when the connection broke without a close frame) and end with the disconnect reason `upstream_closed`. A station that closes takes its upstream connection down with its own close code (1000 when the code is not 1000, 1001 or 3000 to 4999), as do a replacement, `forget`, an injected disconnect and shutdown. The upstream gets a WebSocket ping every 30 seconds and is dropped when no pong arrives by the next one.
- TLS: a `wss://` upstream is checked against the system roots, or against `--upstream-ca`, which replaces them; wildcard server certificates are accepted. `--upstream-cert` and `--upstream-key` present one client certificate for every relayed station, so an upstream at Security Profile 3 (which wants the station id as the certificate's CN) accepts only the station that certificate names.
- The terminal UI names the upstream in the header and the empty details pane, counts failures in the header (`2 upstream failures`) and shows a notice (at most one per second); the web UI shows the latest failure on the station page until the station connects again.
- Not with `--replay`: replayed answers would be compared against the upstream's.

## Scheduled commands and connection hooks

Use `[[command]]` blocks in a configuration file to send a call after a delay (`after`),
at fixed-delay intervals (`interval`), or once per observed live WebSocket connection
(`on_connect`). Select stations by a whole-id glob and optionally by negotiated protocol.
Each run shares command and payload limits with the HTTP API and stdin; a full budget
rejects the run instead of queueing indefinitely. Hooks are bound to a connection, so a
reconnect never receives a command intended for its predecessor. Shutdown cancels pending
automation before closing stations. Summaries report counts without payloads or answers.
See [configuration.md](configuration.md#scheduled-commands-and-connection-hooks) for the
complete format, bounds, timing and examples. To send an immediate bulk call, use
[`POST /v1/calls`](api.md#bulk-calls).

## Recording

Use `--record session.jsonl` to record frames from all stations in one file, in arrival order. Each frame includes its station and session; direction is relative to the CSMS. Initial frames are included even when history is disabled. `AuthorizationKey` values and URL passwords are always redacted, including with `--show-secrets`.

The recorder stops and marks the file incomplete if its queue fills, a frame exceeds 64 KiB, or writing fails. An incomplete recording turns an exit code 0 into 1; any other code is kept. New files are private on Unix; existing files require `--record-overwrite`, and symlinks are refused. An empty run leaves no new file and preserves an existing one. The recording cannot share a path with an input file, log or report. CALL frames include an action; replies are identified by message ID. Each frame also names the WebSocket subprotocol its session negotiated (`protocol`, for example `ocpp1.6`); the key is left out when the session negotiated none. See [the format](emulator.md#recording-and-replay).

Frames from a replaced or forgotten connection retain their original session identity. Malformed text is represented by its byte count, without the original content.

`--check-config` does not open a recording or check its path for collisions.

## Replay

`kirby-csms --replay session.jsonl` sends the CALLs a CSMS recording holds to the stations that connect, then exits with a verdict. Only the CALLs the CSMS originated are sent, in recorded order and with fresh message ids; what the stations sent is never replayed. Start stations as usual (for example with `kirby-ocpp`); the run waits for every recorded station to connect, for at most `--timeout` seconds (default 60, 1 to 86400). `--replay` excludes `--script`, never opens the terminal UI and reads no stdin commands unless `--stdin` is given. `--record` may record the replay; the recording cannot be the replayed file.

The whole file is checked before the server binds or any output opens; a problem exits 2 with `cannot replay the recording: <reason>`. A recording is replayable when it:

* is a complete CSMS recording (an `end` line without `incomplete`, no unknown lines, continuous `seq`, no truncated or invalid frame) of OCPP 1.6, 2.0.1 or 2.1 sessions. The protocol of each session comes from the `protocol` key of its frames; frames without it (recordings from earlier versions, sessions without a subprotocol) count as 1.6. One recording may mix protocols across stations;
* has one session per station (a station that reconnected during the recording is refused; record one connection per station);
* holds an answer for every CALL the CSMS sent, and for every `StartTransaction`;
* holds no redacted value (`***` `AuthorizationKey`, URL password) in a replayed CALL; masked values elsewhere in the file are ignored because they are never sent;
* names a transaction id only where the replay can map it: on 1.6 the top-level `transactionId` of `RemoteStopTransaction`; on 2.x the top-level `transactionId` of `RequestStopTransaction`, `GetTransactionStatus`, `CostUpdated`, `ChangeTransactionTariff` and `UsePriorityCharging`, and `chargingProfile.transactionId` of `SetChargingProfile`. The id must belong to a transaction a recorded `StartTransaction` was answered with (1.6) or a recorded `TransactionEvent` `Started` opened (2.x), and that did not end before. A `transactionId` key anywhere else in a replayed CALL is refused;
* holds at most 1024 transaction starts per station;
* spans less recorded time between its first and last CALL than `--timeout`.

Payloads are sent as recorded; text such as `${name}` stays literal. Recorded pauses between CALLs are kept (the first CALL is not delayed), one CALL at a time. A recorded transaction id is never sent: the CALL carries the id of the matching live start, which must come from the same station, in the same order as the recorded starts, with the same connector and `idTag` (1.6, `StartTransaction`) or the same EVSE and `idToken` (2.x, `TransactionEvent` `Started`). Every live start is compared, also one no CALL refers to. A 2.x `Started` sent again for an active transaction with the same `seqNo` is a retry and counts once; with another `seqNo` it is an error. The run fails instead of guessing when a live start differs, was not answered with a transaction id (1.6), got a transaction id that is still active, is no longer active when its CALL is due, or has not happened within `--call-timeout`. A live station must negotiate the protocol its session in the recording used. A CALL waits for the live BootNotification (answer `Accepted`) when the recording booted the station before it.

Exit codes: 0 when every CALL was answered as recorded (a CALLRESULT where the recording has one, a CALLERROR where it has one; the payload is not compared), 1 when a CALL fails, times out or is answered differently, a replayed station disconnects or is replaced while it still has CALLs to receive, the run exceeds `--timeout`, or the engine cannot follow the stations (the run stops at the first problem), 2 for usage or recording errors, 130 for SIGINT (SIGTERM exits 1). The verdict is one line (`replay PASSED` or `replay FAILED after n of m CALLs: <reason>`), or an object with `"type":"replay"` with `--json`.

## Headless behavior

- Events go to stdout (text or `--json`); `--log-file` also gets them.
- Stdin commands are read when stdin is not a terminal and there is no `--script` (or always with `--stdin`).
- `--script FILE` runs a TOML script against the stations that connect, prints the report (`--json` for JSON), writes `--report` (JSON) and `--junit` (XML), then exits. `--timeout SECONDS` (default 60) bounds the run. Script syntax (steps, `[vars]`, `--var`, `capture`, `expect_payload`): [scenarios.md](scenarios.md#csms-scripts).
- SIGINT or SIGTERM shuts the server down gracefully (SIGHUP and a closed console window on Windows count as SIGTERM). During `--script`, SIGTERM still writes the `--junit` file (one failed suite, `interrupted`) and exits 1; SIGINT exits 130 without a report.
- `--ping-interval` / `--pong-timeout`: a WebSocket ping goes to each station after this much silence; a station that sends nothing for the timeout after a ping is dropped (disconnect reason `ping_timeout`). A non-zero ping interval below the pong timeout is a usage error.

## Exit codes

`kirby-csms` exits 0 on success or a clean shutdown, 1 when a script or replay fails or times out or the server cannot start, 2 on usage, configuration, script or recording errors, and 130 when a script or replay is interrupted by SIGINT. The full table is in [configuration.md](configuration.md#exit-codes).

## Use as a library

`kirby-csms-core` is the UI-free engine (published as a crate). It exposes `CsmsServer::start(CsmsConfig) -> CsmsHandle`; everything else goes through the handle:

| Item | Purpose |
| --- | --- |
| `CsmsHandle::call` / `call_timeout` / `call_typed` and command helpers (`reset`, `remote_start_transaction`, ...) | send a CALL to a station and await the answer; typed ones are schema-checked |
| `outstanding_call(id)` | `OutstandingCall` (`action`, `abandoned`, `release_in`, `queued`): the CALL the station owes an answer to, which further calls wait for; a CALL whose caller gave up (a cancelled command) holds the queue until the station answers or for at most the default call timeout |
| `subscribe()` | `broadcast::Receiver<CsmsEvent>` (`Connected`, `Disconnected`, `Frame`, `StateChanged`, `Malformed`, `Forgotten`, `AuthFailed`, `UpstreamFailed`, `SigningRefused`) |
| `CsmsConfig::signing_ca`, `sign_certificate(id, SignOptions, timeout)` | `Some(Arc<SigningCa>)` (`SigningCa::from_pem(cert, key)`) signs every `SignCertificate` answered `Accepted`; `sign_certificate` signs the station's last CSR again, see [Signing CA](#signing-ca) |
| `CsmsConfig::upstream` | `Some(UpstreamConfig)` turns on relay mode (`UpstreamConfig::new(url)`, optional rustls `tls`, `connect_timeout`); see [Relay to an upstream CSMS](#relay-to-an-upstream-csms) |
| `stations()`, `station(id)`, `history(id)`, `state(id)` | read model (`StationInfo`, `FrameEntry`, `StationState`) |
| `respond(action, closure)`, `clear_responder`, `inject(Fault)`, `clear_faults`, `faults_remaining`, `try_inject_scoped_as(Fault, Scope, kind)` | response rules and faults (`try_inject_scoped_as` lists a fault under its own kind, such as `result`) |
| `forget(id)`, `shutdown()`, `url()`, `local_addr()` | housekeeping |
| `CsmsServer::start_initialized(config, StartOptions, init)` | like `start_with`, and runs `init(&CsmsHandle)` before the first connection is accepted: install rules and faults and take `subscribe()` receivers there. An `Err` of `init` closes the listener (`InitError::Init`) |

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

`CsmsHandle::transactions` returns neutral `TransactionRow`s for both protocols (`id` is a number on 1.6 and the station-made string on 2.0.1, `evse` is set on 2.0.1 only). `StationState` has accessors that work for both: `vendor_model()`, `connector_statuses()`, `active_transactions()`, `active_transaction_count()` and `transaction_rows()`; the 2.0.1 details are in `StationState::v2`.

`CsmsConfig` fields mirror the CLI flags (listen address, subprotocol and transaction id policies, heartbeat interval, history caps, `tls`, `security`, `show_secrets`, `validate_inbound`, ping settings). A subscriber that falls behind the event channel (4096 events) gets `RecvError::Lagged` and loses events. Internals: [architecture.md](architecture.md#csms-internals).

## Related pages

- [configuration.md](configuration.md): every flag and environment variable
- [api.md](api.md): the local HTTP control API
- [security.md](security.md): profiles, TLS, certificates
- [scenarios.md](scenarios.md): TOML scripts and scenarios
- [emulator.md](emulator.md): the charge point side
- [architecture.md](architecture.md): crate map and contracts
