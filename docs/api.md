# HTTP control API

The local HTTP API of `kirby-csms` lets scripts, CI jobs and tools drive a running central system: list stations, send CALLs, read history and transactions, stream events, and set response rules and faults. JSON over plain HTTP or HTTPS, off by default. `kirby-csms ctl` and its MCP server are clients of this API.

Contents: [Quick start](#quick-start) · [Contract](#contract) · [Auth model](#auth-model) · [TLS](#tls) · [Web UI](#web-ui) · [Endpoints](#endpoints) · [Actions](#actions) · [Bulk calls](#bulk-calls) · [Event stream](#event-stream) · [History, export and metrics](#history-export-and-metrics) · [Rules and faults](#rules-and-faults) · [Command-line client](#command-line-client) · [Errors and limits](#errors-and-limits) · [Related pages](#related-pages)

## Quick start

```text
$ kirby-csms --listen 127.0.0.1:9000 --api-listen 127.0.0.1:9100
listening on ws://127.0.0.1:9000
api listening on http://127.0.0.1:9100
```

```text
$ curl -s http://127.0.0.1:9100/v1/stations
{"stations":[{"active_transactions":[],"connected":true,"connectors":{"1":"Available"},"id":"CP-1","model":"Emu","protocol":"ocpp1.6","received_calls":3,"remote_addr":"127.0.0.1:4242","security_events":0,"vendor":"kirby-ocpp"}]}

$ curl -s -X POST http://127.0.0.1:9100/v1/stations/CP-1/calls \
    -d '{"action":"ChangeConfiguration","payload":{"key":"HeartbeatInterval","value":"60"}}'
{"outcome":"result","ok":true,"result":{"status":"Accepted"}}

$ curl -s 'http://127.0.0.1:9100/v1/stations/CP-1/history?limit=5'
$ curl -N http://127.0.0.1:9100/v1/events?station=CP-1
$ curl -s -X DELETE http://127.0.0.1:9100/v1/stations/CP-1
```

With a token, add `-H "Authorization: Bearer $TOKEN"` to every request. The same requests from a shell without curl: [Command-line client](#command-line-client).

- The `api listening` line comes right after the `listening` line (with `--json`: `{"type":"api_listening","addr":"127.0.0.1:9100","url":"http://127.0.0.1:9100"}`). Port `0` picks a free port.
- The API works in the terminal UI, headless and `--script` modes. It stops when the server stops, gracefully, waiting at most 3 s for open requests.
- It uses only the engine handle that the stdin commands use, so it adds no capabilities beyond them.
- Flags: [configuration.md](configuration.md#listener-and-security).

## Contract

The machine-readable [OpenAPI document](kirby-csms-openapi.json) lists the routes, parameters, request bodies and response formats. It ships as `kirby-csms-openapi.json` in every release archive and as a separate release asset. Protocol-defined payloads and station state remain protocol-dependent. The document describes explicit routes; `HEAD` for `GET` routes and `OPTIONS` follow the common behavior below.

The shapes in this page are a public contract, versioned by the path prefix and by `api_version` (`GET /v1` and `GET /v1/health` return it; now `1`).

- **Stable within `/v1`:** the paths and methods in the [endpoint table](#endpoints), the field names and types of every JSON body, the error `code` values, the SSE event types and their `id:` lines. Additive changes (new fields, new event types, new endpoints, new error codes) keep `/v1`: clients must ignore fields and event types they do not know. A change that removes or renames a field, changes a type, or changes the meaning of a status or code is breaking and ships as `/v2` (with `/v1` kept for a release where feasible).
- **Not part of the contract:** the text of `message` fields and of `error` strings in call answers, the order of object keys, the order of stations in a list, and the `ts` precision.
- **Protocol-neutral.** A station object carries `protocol`, the WebSocket subprotocol negotiated for its connection (`"ocpp1.6"`, `"ocpp2.0.1"` or `"ocpp2.1"`, `null` when the subprotocol policy selected none), so stations of several OCPP versions are served on the same listener without a new API version. Protocol ids are strings in the API (see [Ids](#ids)).
- **Call outcomes.** Protocol-level outcomes of a call (the station answered with a CALLERROR, or did not answer in time) are HTTP `200` with `"ok":false`. HTTP errors mean the request was not delivered or was not valid, see [Errors and limits](#errors-and-limits).
- **No browsers.** There are no CORS headers, and a request with an `Origin` header is refused without a token. The one exception is the page of the [web UI](#web-ui) calling its own listener. `OPTIONS` answers `204` with an `Allow` header for every known path (behind the same token and `Host` checks) and is meant for tools, not for browser preflights.
- **`Allow`** is derived from the route table that `GET /v1` lists and appears only on a `405` and on the `204` answer to `OPTIONS`, in one format: the route's methods plus `HEAD` (for a `GET` route) and `OPTIONS`, sorted, joined by a comma and a space (`GET, HEAD, OPTIONS`). No other status (`200`, `401`, `403`, `404`, ...) carries it.
- **Absent and `null`.** A field that exists in a shape is always present, with one exception: the outcome-dependent fields of the single-call answer (`POST /v1/stations/{id}/calls`), see [Send a call](#send-a-call). A value that is not known yet is an explicit `null` (a station that never booted has `"vendor":null`), an empty collection is `[]` or `{}`, a counter is `0`. A missing key means the field does not exist in this version of the API: clients must tolerate keys they do not know and must not rely on a key being absent. Optional extension fields that are not defined yet are not sent.

**Golden shapes.** The test suite checks the top-level keys of these shapes:

| Shape | Keys |
| --- | --- |
| Health | `ok`, `api_version`, `version`, `stations` |
| Index | `api_version`, `version`, `resources` (each `path`, `methods`) |
| Station object (in the list and in `GET /v1/stations/{id}`) | `id`, `connected`, `protocol`, `received_calls`, `remote_addr`, `vendor`, `model`, `connectors`, `active_transactions`, `security_events`, and `state` in `GET /v1/stations/{id}` only |
| History | `station`, `frames`, `next_cursor`, `gap`; each frame the keys of an event frame plus `cursor` |
| Transaction list | `transactions`, `truncated`; each transaction `station`, `id`, `connector`, `id_tag`, `id_tag_status`, `meter_start`, `started_at`, `status`, `meter_stop`, `stopped_at`, `stop_reason`, `energy_wh`, `power_w`, `last_meter_at`, `evse`, `tariff_id`, `transaction_limit`, `cost`, `priority_charging`, `inferred_stop` |
| Frames and events | As in [Event stream](#event-stream) |
| Action table | `protocol`, `actions`; each action `name`, `title`, `summary`, `group`, `input`, `fields`, `template`; each field `name`, `label`, `type`, `min`, `choices`, `default`, `required`, `hint`, `when` |
| Faults list | `remaining`, `faults`; each fault `id`, `scope`, `station`, `protocol`, `action`, `kind`, `remaining` |
| Station rules list | `station`, `rules` (each `action`, `protocol`, `payload`) |
| One station rule | `station`, `action`, `protocol`, `payload` |

## Auth model

**Without a token** the API accepts only loopback addresses (`--api-listen 0.0.0.0:...` without a token exits with code 2). Any local process of any user can use it. Browsers are kept out by three checks, each answered with `403`:

- a request with an `Origin` header;
- a request with `Sec-Fetch-Site: cross-site`;
- a `Host` header that is not a loopback IP literal (`127.0.0.1`, `[::1]`, `[0:0:0:0:0:0:0:1]`, any `127.x.y.z`), the address the API is bound to (when it is a specific address), or `localhost` / `localhost.` (case-insensitive), each with an optional port.

The `403` text lists the accepted values. The `Host` rule is what stops DNS rebinding: a page on `evil.example` rebound to 127.0.0.1 sends no `Origin` on a same-origin GET, but its `Host` is still `evil.example`. A request without any `Host` header is let through (no browser sends one). Reaching the API by another name (an SSH tunnel to a host name, a reverse proxy) needs a token.

With `--web` a request from the web UI's own page is also accepted: its `Origin` equals `<scheme>://<Host>` exactly (`http`, or `https` with API TLS; compared case-insensitively), the `Host` passes the loopback check above and `Sec-Fetch-Site` is absent or `same-origin`. `Origin: null`, any other origin and `Sec-Fetch-Site` `cross-site` or `same-site` stay `403`.

**With a token** (`--api-token TOKEN` / `--api-token-file FILE`, env `KIRBY_CSMS_API_TOKEN`, `KIRBY_CSMS_API_TOKEN_FILE`) every request, whatever the path, needs exactly one `Authorization: Bearer TOKEN` header (scheme case-insensitive, exactly one space, compared in constant time; two `Authorization` headers are refused), otherwise `401` with `WWW-Authenticate: Bearer`.

- The `Host` and `Origin` rules do not apply: the bearer proves intent.
- A token must be visible ASCII without spaces (startup exit code 2 otherwise).
- With `--web` every file of the [web UI](#web-ui) is served without the token, since the files hold no data; every other path still needs it. The page asks for the token itself.
- `--api-token` is visible in `ps`; prefer the environment variable or the file (read once, trailing newline dropped, must not be empty; on Unix a warning goes to stderr when the file is readable by group or others). `KIRBY_CSMS_API_TOKEN` together with `--api-token-file`, or with `--api-token`, is a usage error (exit 2).

There is no per-user permission: every holder of the token can do everything the API can (send any CALL to any station, forget stations). Over plain HTTP the token travels in clear text, so a plain listener belongs on loopback; see [TLS](#tls).

## TLS

`--api-tls-cert FILE` and `--api-tls-key FILE` (env `KIRBY_CSMS_API_TLS_CERT`, `KIRBY_CSMS_API_TLS_KEY`; configuration keys `api_tls_cert`, `api_tls_key` in `[api]`) make the API listener serve HTTPS: a PEM certificate chain (leaf first) and one private key (PKCS#8, PKCS#1 or SEC1), the same formats as `--tls-cert` / `--tls-key` of the station listener, which the API does not share. The two flags come as a pair and need `--api-listen` or `--web` (usage error, exit 2, otherwise). TLS 1.2 and 1.3, HTTP/1.1 only (ALPN `http/1.1`). The certificate and key are read at startup; `--check-config` loads them and prints nothing from them. The key file permissions are not checked; keep it `0600`.

```text
$ kirby-csms --api-listen 127.0.0.1:9100 --api-tls-cert server.pem --api-tls-key server.key --api-token-file api.token
api listening on https://127.0.0.1:9100
```

```sh
curl --cacert ca.pem -H "Authorization: Bearer $(cat api.token)" https://localhost:9100/v1/stations
```

Which combinations start:

| `--api-listen` address | Token | TLS | Result |
| --- | --- | --- | --- |
| loopback | none | none | Starts; the `Origin`, `Sec-Fetch-Site` and `Host` checks of the [auth model](#auth-model) apply (with `--web`, a request from the page's own origin passes the `Origin` check) |
| loopback | set | none | Starts |
| loopback | none or set | set | Starts; with TLS and no token the same browser checks apply |
| other (including `0.0.0.0`, `[::]`) | none | any | Exit 2: a token is required |
| other | set | none | Exit 2: the token would travel in clear text; set `--api-tls-cert` and `--api-tls-key` or listen on loopback |
| other | set | set | Starts |

`--api-tls-client-ca FILE` (env `KIRBY_CSMS_API_TLS_CLIENT_CA`, key `api_tls_client_ca`) turns on mutual TLS: every client must present a certificate that chains to a CA in the file, otherwise the handshake fails and no request is read. It needs `--api-tls-cert`, and it adds to the token rather than replacing it. Client certificates are not mapped to identities.

```sh
curl --cacert ca.pem --cert client.pem --key client.key https://localhost:9100/v1/health
```

Handshakes: a client has 5 s to finish the TLS handshake, and at most 64 handshakes run at the same time; a connection that arrives over that number is closed at once. A failed, slow or silent handshake closes the connection without a log line. Handshakes in progress count against the 512-connection limit, not against the 256 command slots. A plain HTTP request to the TLS port gets no HTTP answer.

## Web UI

`--web` (env `KIRBY_CSMS_WEB`, key `web` in `[api]`) serves a browser UI on the API listener. What the screens do: [csms.md](csms.md#web-ui).

```text
$ kirby-csms --web
api listening on http://127.0.0.1:9100
web UI on http://127.0.0.1:9100/
```

- Without `--api-listen` the API listens on `127.0.0.1:9100`; when that address is taken, startup fails (exit 1) and the error names `--api-listen` as the way to pick another one.
- After the `api listening` line the server prints `web UI on URL` (the API URL plus `/`, `https` with API TLS; with `--json` `{"type":"web_ui","url":"..."}`). It works in the terminal UI, headless and `--script` modes; the Station pane of the terminal UI shows `Web UI: URL` while no station is selected.
- **Files.** The UI is a set of static files built from `crates/kirby-csms-web` and embedded in the binary: `index.html`, a small `boot.js`, the WebAssembly module (`kirby-csms-web_bg.wasm`) with its JavaScript glue, the style sheets and the icon. `GET` and `HEAD` of `/` and `/index.html` serve the start page; every other file is served at `/<name>`. Content types follow the extension (`text/html; charset=utf-8`, `text/javascript; charset=utf-8`, `text/css; charset=utf-8`, `application/wasm`, `image/svg+xml`, `application/json`, otherwise `application/octet-stream`). Without `--web` these paths are `404` `not_found`; an unknown path is `404` either way. They are not part of `/v1`: `GET /v1` and the OpenAPI document do not list them.
- **Not built.** A binary built without the UI files (a plain `cargo build`) answers `/` and `/index.html` with a short "Web UI not built" page that names the build command (`trunk build --release` in `crates/kirby-csms-web`); no other path exists then. Release archives, the npm packages and the container image include the UI.
- **Headers.** Every file carries `Content-Security-Policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'` (`'wasm-unsafe-eval'` only lets the browser compile the WebAssembly module; there is no inline script), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cache-Control: no-cache` and `Connection: close`.
- **Requests.** The page calls the `/v1` endpoints of its own listener. Without a token the same-origin rule of the [auth model](#auth-model) lets those calls through (`/v1/events` included); with a token the page sends the bearer itself (`Authorization: Bearer`) and reads the event stream through `fetch`, since `EventSource` cannot set headers. It resumes the stream with `Last-Event-ID` after a reconnect. No CORS headers are sent.

## Endpoints

JSON in and out, `Content-Type: application/json`. Errors have the body `{"error":{"code":"...","message":"..."}}`, see [Errors and limits](#errors-and-limits). Station ids in the path are percent-decoded; an id longer than 128 bytes or with control or bidi characters is `400`. Text from stations is escaped like the `--json` lines.

| Method and path | Meaning |
| --- | --- |
| `GET /v1` | Index: `{"api_version":1,"version":"...","resources":[{"path":"/v1/health","methods":["GET"]},...]}`, every route with its methods (`{id}` and `{action}` are path parameters) |
| `GET /v1/health` | `{"ok":true,"api_version":1,"version":"...","stations":N}` |
| `GET /v1/stations` | `{"stations":[...]}`, the [station objects](#station-object) |
| `GET /v1/stations/{id}` | The station object plus [`state`](#station-state); `404` `unknown_station` if never seen |
| `GET /v1/stations/{id}/history` | `{"station":..,"frames":[...],"next_cursor":..,"gap":..}`, oldest first; query parameters `limit`, `since`, `action`, `kind`, `direction`, `format` (`json`, `ndjson`, `csv`); frames are shaped like the `--json` frame lines plus a `cursor`; `AuthorizationKey` values are redacted unless `--show-secrets`; `404` `unknown_station` if never seen. See [History](#history) |
| `GET /v1/transactions` | `{"transactions":[...],"truncated":..}`: the transactions of every station, filters `station`, `state`, `since`, `limit`, `format` (`json`, `csv`). See [Transactions](#transactions) |
| `GET /v1/metrics` | Counters and gauges in the Prometheus text format, see [Metrics](#metrics) |
| `GET /v1/actions?protocol=P` | The actions the server can send in protocol `P` with the input of each, see [Actions](#actions) |
| `POST /v1/stations/{id}/calls` | Sends a CALL, see [Send a call](#send-a-call) |
| `POST /v1/stations/{id}/certificates/sign` | Signs the last CSR the station sent in a `SignCertificate` again with the signing CA (`--signing-ca-cert`, see [Signing CA](csms.md#signing-ca)) and sends `CertificateSigned`; body `{"valid_days":365,"expired":false,"timeout_ms":5000}` (every field optional, `{}` for the defaults; `valid_days` 1..=3650; other fields are `400`). Answers like a call of `CertificateSigned`; `409` `no_signing_ca` without a signing CA, `409` `no_certificate_request` when the station has sent no `SignCertificate` since it connected with its current protocol, `409` `signing_failed` when the CSR cannot be signed (for example its Common Name is not the station id) |
| `POST /v1/calls` | Sends one action to at most 64 stations selected by a glob and optional protocol; returns bounded per-station outcomes, sorted by station id. See [Bulk calls](#bulk-calls) |
| `DELETE /v1/stations/{id}` | Forgets a disconnected station (`{"station":..,"forgotten":true}`); `409` `conflict` while it is connected (decided atomically with the removal), `404` `unknown_station` if never seen |
| `GET /v1/events?station=ID` | Server-Sent Events, see [Event stream](#event-stream); resumes after the `Last-Event-ID` header or `last_event_id=ID` |
| `GET /v1/rules` | `{"rules":["Heartbeat",...],"protocol_rules":[{"action","protocol"},...]}`: `rules` lists the actions that have a fixed reply for every station, sorted; `protocol_rules` lists the global rules limited to one protocol (set by stdin, scripts, `[[rule]]` blocks or `PUT ?protocol=`), sorted by action, `[]` when none |
| `PUT /v1/rules/{action}` | Sets the fixed CALLRESULT payload (body: a JSON object) for a charge-point action. `?protocol=` limits the rule to stations that negotiated that protocol (`protocol_rules`) |
| `DELETE /v1/rules/{action}` | Removes the rule (`{"action":..,"cleared":true\|false}`) and restores the default answer. Without `?protocol=` it removes the rule that applies to every station; with `?protocol=` it removes the global rule limited to that protocol, and only when its protocol matches |
| `GET /v1/stations/{id}/rules` | `{"station":..,"rules":[{"action","protocol","payload"}]}`: the rules of one station, sorted by action |
| `GET /v1/stations/{id}/rules/{action}` | `{"station","action","protocol","payload"}`; `404` `unknown_rule` when the station has no rule for the action |
| `PUT /v1/stations/{id}/rules/{action}` | Sets the fixed CALLRESULT payload (body: a JSON object) for one station; optional `?protocol=ocpp1.6` |
| `DELETE /v1/stations/{id}/rules/{action}` | Removes the station's rule (`{"station","action","cleared":true\|false}`); the global rule or the default answer applies again |
| `POST /v1/faults` | Injects a fault, see [Rules and faults](#rules-and-faults) |
| `GET /v1/faults` | `{"remaining":N,"faults":[...]}`: fault occurrences not triggered yet, and the stored faults with their ids |
| `DELETE /v1/faults` | Clears all faults of every scope (`{"remaining":0}`) |
| `DELETE /v1/faults/{id}` | Removes one fault (`{"id":..,"removed":true\|false}`) |

### Send a call

`POST /v1/stations/{id}/calls` with the body `{"action":"Reset","payload":{...},"timeout_ms":5000}`. `payload` defaults to `{}`; `timeout_ms` is 1..=86400000, default `--call-timeout`. The answer is the stdin result object without `type`, `station` and `action` (the request names them):

| Field | Present |
| --- | --- |
| `outcome` | Always: `"result"`, `"call_error"` or `"timeout"` |
| `ok` | Always |
| `result` | Only for `result` |
| `error`, `code`, `details` | Only for `call_error` |
| `error` | For `timeout` (no `result`, `code` or `details`) |

`result` and `details` have `AuthorizationKey` values redacted unless `--show-secrets`.

| Status | When |
| --- | --- |
| `200` | The station answered, also with a CALLERROR, or the call timed out (`"ok":false` and `outcome` `call_error` or `timeout`) |
| `404` `unknown_station` | The id was never seen |
| `409` `station_not_connected` | The station is known but has no open connection (or the connection closed before the answer) |
| `400` | A bad body |
| `413` | A body above 1 MiB |
| `429` `too_many_requests` | 256 commands (stdin and API together) are already in flight, or the request bodies of the calls in flight already hold 32 MiB (a body counts while its call runs; only the payload is kept in memory, the rest of the body is dropped before the call starts) |

- Request bodies are also bounded while they arrive: every JSON body being read (calls, bulk, rules, faults) is charged its declared length, or 1 MiB when it declares none, against a 32 MiB budget. A request that does not fit gets `429` `too_many_requests` at once; the charge is returned when the body is parsed.
- The 256 slots are shared with the stdin handler: when they are full the API answers `429` at once, while a stdin line waits for a free slot.

### Station object

| Field | Value |
| --- | --- |
| `id` | Station id |
| `connected` | `true` while a connection is open |
| `protocol` | Negotiated subprotocol (string) or `null` |
| `received_calls` | Count of CALLs received from the station |
| `remote_addr` | Peer address (string) or `null` |
| `vendor`, `model` | Strings, `null` until the station sent a `BootNotification` |
| `connectors` | Connector key to status, `{}` until known. Keys are opaque strings: clients must not parse them or assume they are unique numbers. They are the decimal connector id in OCPP 1.6 and `"<evse>/<connector>"` (for example `"1/1"`) in OCPP 2.x, where connector ids repeat per EVSE |
| `active_transactions` | List of `{"id","connector","evse"}`, `[]` until known. `connector` is the connector id of the protocol, or `null` while an OCPP 2.x transaction has not reported one; `evse` is the EVSE id or `null` (always `null` in OCPP 1.6, which has no EVSEs) |
| `security_events` | Count of security events, `0` until known |

`GET /v1/stations/{id}` adds `state` (`null` when the engine holds no state for the station).

### Station state

The CSMS builds `state` from the messages it exchanges with the station. Its keys depend on `protocol`. For OCPP 2.0.1 and 2.1, `state` keeps the shared fields such as boot information, the last heartbeat and security events. The `state.v2` object holds `protocol`, EVSEs and their connectors, `transactions`, the latest meter readings, counters, the [device report](#device-report) in `last_report`, `ev_charging_needs` and `v21`.

`state.v2` is always present: `null` for an OCPP 1.6 station and for a 2.x station that has not yet sent a `BootNotification`, `StatusNotification` or other message the state reads.

`state.v2.ev_charging_needs` maps an EVSE number (1 and up) to the last `NotifyEVChargingNeeds` an ISO 15118 EV sent there, on 2.0.1 and 2.1 (one entry per EVSE, at most 1024 EVSEs; `{}` until one arrives):

| Key | Value |
| --- | --- |
| `requested_energy_transfer` | The requested energy transfer mode |
| `control_mode` | 2.1 only, else `null` |
| `departure_time` | The departure time |
| `parameters` | The AC, DC and V2X charging parameters in one line of at most 160 characters, such as `AC 30000 Wh, 6-32 A, 230 V`; `null` without any |
| `status` | The answer of the CSMS |
| `at` | When it arrived |

`state.v2.v21` holds what an OCPP 2.1 station reported (empty lists and a `null` alarm for 2.0.1):

| Key | Value |
| --- | --- |
| `settlements` | The last 16 `NotifySettlement`s: `psp_ref`, `status`, `amount`, `transaction_id`, `at` |
| `vat_numbers` | The last 16 `VatNumberValidation`s: `vat_number`, `evse`, `status` of the answer, `at` |
| `der_alarm` | The DER alarm in force: `control_type`, `grid_event_fault` and `since` of the last `NotifyDERAlarm` without `alarmEnded`. A station has one alarm, a control that takes it over replaces it, and an `alarmEnded` report sets it to `null` |
| `der_running` | Ids of the DER controls that `NotifyDERStartStop` reported started and not yet stopped or superseded through `supersededIds` |
| `event_streams` | Streams opened with an accepted `OpenPeriodicEventStream` and not closed: `id`, `variable_monitoring_id`, `interval`, `values` (as adjusted by an accepted `AdjustPeriodicEventStream`), `opened_at` |
| `battery_swaps` | The last 16 `BatterySwap` events of a battery swap station: `event_type`, `request_id`, `id_token`, `token_type`, `batteries` (the `evse`, `serial`, `soc` and `soh` of at most 16 batteries), `at` |

#### Device report

For OCPP 2.0.1 and 2.1, read `state.v2.last_report` in `GET /v1/stations/{id}`. It is `null` until the station sends a `NotifyReport`. A `GetBaseReport` or `GetReport` answer gives the request status. The report itself arrives separately, sometimes in several parts.

| Key | Value |
| --- | --- |
| `request_id`, `seq_no` | Numeric request ID and sequence number of the latest part. The first part is number 0. |
| `at` | Time the CSMS received the latest part |
| `tbc` | `true` when the station says more parts will follow |
| `incomplete` | `true` when the retained sequence starts after part 0, including after a gap |
| `truncated` | `true` when the CSMS dropped rows or shortened a field to fit a limit |
| `rows` | One row per retained variable attribute in arrival order, or `[]` if none remain |

The CSMS keeps one report per station. It appends a part only if the previous part had `"tbc": true`, the request ID matches and the sequence number increases by one. Otherwise the new part replaces the previous rows. If the station accepts a new report request with the same ID, the old report remains visible until the next part arrives. That part starts a separate report. Check both `incomplete` and `truncated` even after `tbc` becomes `false`.

Each row has `component`, `component_instance`, `evse`, `connector`, `variable`, `variable_instance`, `attribute`, `value`, `mutability`, `data_type` and `unit`. The EVSE and connector IDs are numbers. Other values are strings. Missing optional fields are `null`. The attribute defaults to `Actual`.

The limit is 2,000 rows per station, 256 UTF-8 bytes for `value` and 64 UTF-8 bytes for each other string in a row. The CSMS omits credential variables, including `AuthorizationKey`, and returns `null` for the value of a `WriteOnly` attribute. Both protections apply even with `--show-secrets`.

### Ids

Protocol ids are strings in the API, so OCPP 2.x transaction ids (strings) fit the same shape as OCPP 1.6 ones (integers). `id` of `active_transactions[]`, of `state.transactions[]` and of `state.v2.transactions[]` is a string such as `"123"`, in station objects and in `state` events. Frames, call payloads and results are passed through as the protocol defines them (a 1.6 `transactionId` stays a number there). The stdin answers and the `--json` lines of `kirby-csms` keep 1.6 transaction ids as numbers: only the API converts.

## Actions

`GET /v1/actions?protocol=P` returns the action table of one protocol: what the server can send to a station (the data behind the forms of the terminal UI and the web UI), in table order. `protocol` is required and takes `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`; it must be given once, no other parameter is accepted, and a missing, repeated or unknown value is `400` `bad_request`. The endpoint is always available, with or without `--web`.

```json
{"protocol":"ocpp2.1","actions":[{"name":"Reset","title":"Reset","summary":"...","group":"provisioning","input":"form","fields":[{"name":"type","label":"type","type":"choice","min":null,"choices":["Immediate","OnIdle","ImmediateAndResume"],"default":"OnIdle","required":true,"hint":"","when":null}],"template":null}]}
```

| Action key | Value |
| --- | --- |
| `name` | The action name as it appears in a CALL; send it with `POST /v1/stations/{id}/calls` |
| `title`, `summary` | The menu title and the one-line description |
| `group` | The menu group. OCPP 1.6: `core`, or `security` (the Security Whitepaper actions). OCPP 2.0.1 and 2.1: the functional block of the specification, small blocks merged: `provisioning` (B), `authorization` (C, D), `remote_control` (E, F, G), `reservation` (H), `tariff_and_cost` (I), `smart_charging` (K), `firmware` (L), `security` (A, M), `diagnostics` (N), `display` (O), `data_transfer` (P), and for 2.1 `bidirectional` (Q), `der_control` (R), `battery_swap` (S). More names may be added |
| `input` | `form`: build the payload from `fields`. `none`: the action takes no input, send `{}`. `raw`: edit the payload as JSON, starting from `template` |
| `fields` | The form fields in order, `[]` unless `input` is `form` |
| `template` | For `raw`: a minimal valid payload, or `null` when none could be derived; `null` otherwise |

| Field key | Value |
| --- | --- |
| `name` | The JSON key in the payload; a dotted name (`log.remoteLocation`) is a key of a nested object |
| `label`, `hint` | The form label and a short note (`""` when none) |
| `type` | `text`, `integer`, `choice`, `json`, `pem`, `timestamp`, `boolean`, or `transaction`: a choice among the running transactions of the station, which the client fills in |
| `min` | Inclusive lower bound for `integer` fields, otherwise `null`. The forms accept integers up to `2147483647`. The minimum is `0` except for the `signal` field of OCPP 2.1 `AFRRSignal`, which accepts signed integers down to `-2147483648`. |
| `choices` | The allowed values of a `choice` field in menu order, `[]` otherwise |
| `default` | The initial value in the JSON type of the payload: a number for an `integer`, `true` or `false` for a `boolean`, the JSON value of a `json` field (the `SetChargingProfile` template is an object), a string otherwise; `null` when there is none |
| `required` | Whether the request is invalid without a value; for a field with a `when`, while it applies (a station may need a value that the schema leaves optional) |
| `when` | `{"field","values"}`: the field applies only while the field named `field` holds one of `values` (the control objects of `SetDERControl` apply to their `controlType`). A client hides such a field and leaves it out of the payload while the condition does not hold. One `name` can appear in several fields whose conditions never hold together: the `TriggerMessage` EVSE and connector are required and prefilled for `StatusNotification` and optional for the other messages. `null` for a field that always applies |

Every key is always present. New action keys and field types may be added within `/v1`.

## Bulk calls

`POST /v1/calls` sends one action to a snapshot of matching known stations.

```json
{"station":"CP-*","protocol":"ocpp1.6","action":"Reset","payload":{"type":"Soft"},"timeout_ms":5000}
```

| Body field | Value |
| --- | --- |
| `station` | Required glob over the whole id, case-sensitive: `*` matches any sequence of characters, `?` one character; no escapes or character classes |
| `action` | Required |
| `payload` | Default `{}` |
| `protocol` | Optional filter on the negotiated subprotocol; it must be supported by the action registry |
| `timeout_ms` | The single-call timeout range |

Unknown fields are refused. Patterns and action names are 1 to 128 UTF-8 bytes without control or bidirectional characters.

- The snapshot includes disconnected stations and is sorted by id. At most 64 stations may match; a larger selection is `400 bad_request` before any CALL is sent. No match returns `200` with an empty `results` array.
- Slots for every selected station, and the request size multiplied by the selection size, are reserved before dispatch against the shared 256-command and 32 MiB budgets. Insufficient capacity returns `429 too_many_requests` without sending a CALL. There are no automatic retries.
- Dropping a request abandons its unfinished calls and releases its budget.

The response is `200` with `action` and `results`. Every result has `station`, `protocol`, `outcome`, `ok`, `result`, `error`, `code` and `details`, with `null` for unused values. `outcome` is `result`, `call_error`, `timeout` or `error`. Transport and admission failures use the API error codes in `error: {"code","message"}`; CALLERROR diagnostics use the same object, with the protocol error code in `code` and its details in `details`. One station's failure does not discard other results. Result payloads and error details larger than 64 KiB become `{"truncated":true,"originalBytes":N}`. Diagnostic messages are limited to 1024 characters; protocol error codes to 128 characters.

## Event stream

`GET /v1/events` is a Server-Sent Events stream of everything the server sees, from the moment of the request, or from the position a reconnecting client names (see [Resume](#resume)). The event log subscribes before the first station is accepted, so connections made during startup are included in the bounded ring.

```text
$ curl -N http://127.0.0.1:9100/v1/events?station=CP-1
id: 1
event: connected
data: {"protocol":"ocpp1.6","remote_addr":"127.0.0.1:4242","station":"CP-1","ts":"2030-01-01T10:00:00.000Z","type":"connected"}

id: 2
event: frame
data: {"action":"Heartbeat","direction":"in","id":"...","kind":"call","payload":{},"station":"CP-1","ts":"...","type":"frame"}

: keep-alive
```

- **Messages.** Each SSE message has an `id:` line, an `event: <type>` line and one `data:` line. The `id:` is the number of the event in one log that every stream reads from: an event has the same `id:` on every stream, ids grow by one per event, and they start from the start time of the server in microseconds, so an id from an earlier run of the server is smaller than every id of the current one. Treat ids as opaque numbers that only compare equal or ascending. A stream with `station=` skips the ids of other stations' events.
- **Events.** The `data:` line holds the same JSON object that `--json` prints for that event ([Output](csms.md#output)). Event types are `connected`, `disconnected`, `frame`, `state`, `malformed`, `forgotten`, `auth_failed`, with `--upstream` `upstream_failed`, and with a signing CA `signing_refused` (`{"type":"signing_refused","ts":..,"station":..,"reason":..}`: a `SignCertificate` was answered `Accepted` but its CSR was not signed, see [Signing CA](csms.md#signing-ca)).
- **Redaction.** The event stream escapes text like `--json` and masks credentials such as `AuthorizationKey` unless `--show-secrets` is set. By default, malformed frames containing valid JSON receive recursive masking and invalid JSON becomes `<redacted: invalid JSON>`. The [device report](#device-report) always excludes credential variables and hides write-only values.
- **Large frames.** A `frame` event whose frame is larger than 64 KiB as JSON carries the payload marker `{"truncated":true,"originalBytes":N}` instead of the payload, like the frame history does above its own 8 MiB cap; `GET .../history` still returns the frame in full while it fits that cap.
- **Parameters.** The optional `station=ID` (percent-encoded, at most once) shows only that station's events (and the notes below); an id that does not exist is fine and matches nothing. The only other parameter is `last_event_id`; a repeated or any other parameter is `400`. A new stream without a resume point replays nothing: use `/history` for the past.
- **Keep-alive.** A `: keep-alive` comment is sent every 15 s.
- **Slow readers.** A client that reads too slowly loses events (it fell behind the log, see [Resume](#resume)) and gets `event: note` with `{"type":"note","text":"N events were dropped"}`; the stream continues with the oldest event that is still held. With `?station=ID` the count is of events of all stations lost from the shared log, because a lost event cannot be attributed to a station; the note then reads `{"type":"note","text":"N events of all stations were dropped from the shared stream; some may belong to other stations"}`. A note is also sent to every stream when the server itself lost events it could not read in time, whatever the `station=` filter.
- **Stream limit.** At most 16 streams at a time; the 17th gets `503` with a JSON error. The slot is freed when the client disconnects, when its socket stops accepting writes for 30 s or fails (TCP keepalive: first probe after 30 s idle, then every 10 s, 3 probes, where the platform allows it), or when the stream reaches its maximum age of 1 hour: the last event is then `event: note` with `{"type":"note","text":"the stream reached its maximum age; reconnect to continue"}` and the stream ends. A client that is connected but never reads is only cut by that age limit, since its kernel keeps acknowledging.
- **After a gap.** After a lag note or a `resync`, read the state again (`GET /v1/stations`): a `state` event is sent only when the view of a station changed, so events the client missed are not repeated.
- **Shutdown.** Streams end when the server stops, after the closing events of the shutdown (`disconnected` with reason `shutdown`) were sent; the API stops after the CSMS. The token and `Origin` rules apply as for every route (`curl -N -H "Authorization: Bearer $TOKEN" ...`).

### Resume

A client that lost its connection asks for the events it missed with the `Last-Event-ID` header (what `EventSource` sends by itself) or, for a client that cannot set headers, the query parameter `last_event_id=ID`. The header wins when both are sent.

- The server keeps the newest events in a ring: at most 1024 events and 8 MiB of event text. A stream resumes with exactly the events after `ID` that are still held, in order, once each, then continues with live events. Nothing is missed or repeated in between. With `station=`, only that station's events are replayed.
- The event after `ID` must still be held. When `ID` is older than that, newer than the newest event (an id of an earlier run counts as older), or a header value that is not a decimal number, the stream starts with `event: resync` (`{"type":"resync","text":"..."}`) and then continues live without a replay. The `id:` of a `resync` is the id of the newest event at that moment, so the id a client keeps stays valid. On `resync` read the state again (`GET /v1/stations`, `GET /v1/stations/{id}/history`). A malformed `last_event_id` query value is `400`; a malformed header value is not (a client that reconnects by itself could not fix it).
- A `note` (slow reader, maximum age) carries the id of the last event the stream has accounted for, not a new one, so reconnecting with the id of a note resumes right after that point.
- The ring is memory only: a restarted server holds no events, and every older id gets a `resync`.

```text
$ curl -N -H 'Last-Event-ID: 1794161964006230' http://127.0.0.1:9100/v1/events
id: 1794161964006231
event: frame
data: {"direction":"in","id":"csms-2","kind":"result","payload":{...},"station":"CP-1","ts":"...","type":"frame"}

$ curl -N -H 'Last-Event-ID: 1' http://127.0.0.1:9100/v1/events
id: 1794161964006229
event: resync
data: {"text":"the requested event id is no longer held; read the current state and continue from here","type":"resync"}
```

## History, export and metrics

All of these are read-only and need the same token as every other route.

### History

`GET /v1/stations/{id}/history` returns the frames the server holds for a station (the newest `--history-cap` frames, 1000 by default, within 8 MiB), oldest first.

| Parameter | Value |
| --- | --- |
| `limit` | Number of frames: ASCII decimal digits (`+5`, `-1` and an empty value are `400`). Default: every held frame. Without `since` the newest `limit` frames, with `since` the first `limit` frames after the cursor. `0` gives none |
| `since` | A `cursor` from an earlier answer (`c` and decimal digits): only frames recorded after that frame |
| `action` | Only frames of CALLs and SENDs of this action (1 to 128 bytes without control characters) and the replies to the CALLs |
| `kind` | `call`, `result`, `error`, `send` or `result_error` |
| `direction` | `in` (from the station) or `out` (to the station) |
| `format` | `json` (default), `ndjson` or `csv` |

Every value is percent-decoded like `station=`. An unknown parameter, a repeated one, a value outside the table, or a `since` that is no cursor or is newer than any frame of this run is `400` `bad_request`. Filters combine with AND.

```text
$ curl -s 'http://127.0.0.1:9100/v1/stations/CP-1/history?since=c0&limit=2&kind=call'
{"frames":[{"action":"BootNotification","cursor":"c1794161964005842","direction":"in","id":"4039ce3d-f072-421f-af29-e654b802a973","kind":"call","payload":{"chargePointModel":"kirby-ocpp","chargePointVendor":"archhaze24"},"station":"CP-1","ts":"2026-11-08T18:19:25.023Z","type":"frame"},{"action":"StatusNotification","cursor":"c1794161964005844",...}],"gap":false,"next_cursor":"c1794161964005844","station":"CP-1"}
```

- **Paging.** Walk a long history with `since` and `limit`: start with `since=c0`, then repeat with `next_cursor` until `frames` is empty. Poll for new traffic the same way.
- **`cursor`.** Each frame has a `cursor` besides the keys of an event frame. A cursor is an opaque string that stays valid while the server runs: it names a position, not a count, so it survives the eviction of older frames. Cursors increase with recording order across all stations, and a cursor from an earlier run of the server is older than every frame of this run. Do not parse it.
- **`next_cursor`** is the value to pass as `since` on the next request. If `limit` cuts a page short, it points to the last frame returned. With `limit=0` and a matching frame after `since`, it stays at `since`. Otherwise it advances to the newest frame scanned, even when filters leave `frames` empty. If there are no newer frames, it stays at `since`. It is `null` only if no frames remain and you omitted `since`.
- **`gap`** is `true` when `since` was sent and frames after it were already evicted from the station's history (or were too big to be kept): the answer then starts with the oldest frame still held. Without `since` it is `false`.
- **`action` filter.** It matches CALLs, SENDs and the first `result` or `error` for each CALL. The reply must travel in the opposite direction with the same message ID. If a sender reuses an ID, follow recording order. The new CALL takes that ID for subsequent replies. The CALL can be on a previous page. If it has left the history, the filter skips its reply. The filter also skips `result_error`.
- **OCPP 2.1 kinds**, in the history, the CSV and the event stream: `send` carries `id`, `action` and `payload` (the CSV fills `action` and `payload`); `result_error` carries `id`, `code`, `description` and `details` (the CSV fills `code`, `description` and `details`).
- **Formats.** `format=ndjson` is one frame object per line (the same objects, escaped like every JSON body, `Content-Type: application/x-ndjson`). `format=csv` is a [CSV](#csv) document with the columns `cursor`, `ts`, `station`, `direction`, `kind`, `id`, `action`, `payload`, `code`, `description`, `details` (`payload` and `details` as compact JSON text; a column that does not apply to a frame is empty). Use the last row's `cursor` as `since`. If there are no rows, keep the old `since`. For filtered polling, use `format=json` to get `next_cursor` even when no frames match.
- **Size.** An answer is bounded by the history itself (at most `--history-cap` frames and 8 MiB of frames), so there is no separate cap.

```text
$ curl -si 'http://127.0.0.1:9100/v1/stations/CP-1/history?format=csv&limit=2'
HTTP/1.1 200 OK
content-type: text/csv; charset=utf-8
...

cursor,ts,station,direction,kind,id,action,payload,code,description,details
c1794161964005848,2026-11-08T18:19:25.039Z,CP-1,in,call,b69364b7-eba9-4e42-bd14-c2436c4b4787,SecurityEventNotification,"{""timestamp"":""2026-11-08T18:19:25.037695010Z"",""type"":""StartupOfTheDevice""}",,,
c1794161964005849,2026-11-08T18:19:25.039Z,CP-1,out,result,b69364b7-eba9-4e42-bd14-c2436c4b4787,,{},,,
```

### Transactions

`GET /v1/transactions` lists the transactions the server tracks (per station, the newest `--transaction-history-cap` stopped ones, 100 by default, and the active ones), ordered by station id and then as the station holds them.

| Parameter | Value |
| --- | --- |
| `station` | Only this station (exact id, 1 to 128 bytes without control characters); an id that does not exist matches nothing |
| `state` | `active` or `stopped` (the values of the `status` field) |
| `since` | RFC 3339 timestamp: only transactions that started at or after it, by the station's clock. A `+` in an offset must be written `%2B`; `Z` is simplest |
| `limit` | At most this many transactions, 0 to 10000, default 1000 |
| `format` | `json` (default) or `csv` |

Bad values are `400` `bad_request` as for the history. An answer is `{"transactions":[...],"truncated":false}`; `truncated` is `true` when more transactions matched than `limit`: narrow the filters or ask for the stations one by one.

| Transaction field | Value |
| --- | --- |
| `station` | Station id |
| `id` | Transaction id, a string. With the default fixed transaction id policy several transactions can share an id; `station` plus `started_at` tell them apart |
| `connector` | Connector id; `null` while an OCPP 2.x transaction has not reported one |
| `id_tag`, `id_tag_status` | The token and its authorization status |
| `meter_start`, `started_at` | Start reading and time |
| `status` | `active` or `stopped` |
| `meter_stop`, `stopped_at`, `stop_reason` | Stop reading, time and reason |
| `energy_wh` | The latest energy register reading, not the energy delivered: subtract `meter_start` |
| `power_w` | Last power reading; `null` once the transaction stopped and while the station is offline |
| `last_meter_at` | Time of the last meter reading |
| `evse` | The EVSE id of an OCPP 2.x transaction, `null` in OCPP 1.6 |
| `tariff_id` | OCPP 2.1, from `TransactionEvent` |
| `transaction_limit` | OCPP 2.1: `{"max_cost","max_energy","max_time","max_soc"}` |
| `cost` | OCPP 2.1: `{"currency","total_excl_tax","total_incl_tax"}` from `costDetails.totalCost` |
| `priority_charging` | OCPP 2.1, from `NotifyPriorityCharging`; `false` unless activated |
| `inferred_stop` | `null`, or why the server took the transaction for stopped although the station has not reported its end: `new_transaction` (another transaction started on its connector, or on its EVSE in OCPP 2.x) or `available` (its connector reported `Available`, OCPP 1.6 only). Such a transaction is `stopped` without `meter_stop` or `stop_reason`; the station's own stop report, when it still arrives, completes it and sets `inferred_stop` back to `null` (see [OCPP 1.6J conformance](OCPP_1.6J_CONFORMANCE.md#csms-engine-behavior-kirby-csms-core)) |

A value that is not known yet is `null`, and the 2.1 fields stay `null`/`false` for 1.6 and 2.0.1 stations. The `csv` format has the fields up to `evse` (the 2.1 fields and `inferred_stop` are JSON only) as columns in this order: `station`, `id`, `connector`, `id_tag`, `id_tag_status`, `meter_start`, `started_at`, `status`, `meter_stop`, `stopped_at`, `stop_reason`, `energy_wh`, `power_w`, `last_meter_at`, `evse`, and the response header `X-Truncated: true|false`.

```text
$ curl -s http://127.0.0.1:9100/v1/transactions
{"transactions":[{"connector":1,"cost":null,"energy_wh":null,"evse":null,"id":"123","id_tag":"TAG","id_tag_status":"Accepted","inferred_stop":null,"last_meter_at":null,"meter_start":0,"meter_stop":null,"power_w":null,"priority_charging":false,"started_at":"2026-11-08T18:19:42.397963001Z","station":"CP-1","status":"active","stop_reason":null,"stopped_at":null,"tariff_id":null,"transaction_limit":null}],"truncated":false}
$ curl -s 'http://127.0.0.1:9100/v1/transactions?state=active&format=csv'
station,id,connector,id_tag,id_tag_status,meter_start,started_at,status,meter_stop,stopped_at,stop_reason,energy_wh,power_w,last_meter_at,evse
CP-1,123,1,TAG,Accepted,0,2026-11-08T18:19:42.397963001Z,active,,,,,,,
```

### CSV

CSV answers follow RFC 4180: a header row, CRLF line ends, a cell with a comma or a double quote in double quotes (a quote doubled), `Content-Type: text/csv; charset=utf-8`. Text in a cell comes from stations and is not trusted:

- Control and bidirectional characters (the ones `--json` escapes) are replaced by U+FFFD.
- A text cell that starts with `=`, `+`, `-` or `@` gets a leading `'`, so a spreadsheet does not read it as a formula (`=CP1` becomes `'=CP1`). Cells that hold a number (`connector`, `meter_start`, `meter_stop`, `energy_wh`, `power_w`) are written as the number and are never prefixed; a negative meter value stays `-5`.
- Secrets are redacted exactly as in the JSON history (`AuthorizationKey` values, unless `--show-secrets`).

### Metrics

`GET /v1/metrics` answers in the Prometheus text exposition format 0.0.4 (`Content-Type: text/plain; version=0.0.4; charset=utf-8`). The names and the labels below are part of the `/v1` contract; new metrics may be added. With a token, give the scraper the bearer token (`authorization` in the Prometheus scrape config, see [cookbook.md](cookbook.md)).

| Metric | Type | Meaning |
| --- | --- | --- |
| `kirby_csms_uptime_seconds` | gauge | Seconds since the API started |
| `kirby_csms_stations_known` | gauge | Stations in the registry, connected or not |
| `kirby_csms_stations_connected` | gauge | Stations with an open connection |
| `kirby_csms_faults_active` | gauge | Stored faults not used up |
| `kirby_csms_fault_occurrences_remaining` | gauge | Fault occurrences not triggered yet |
| `kirby_csms_rules_global` | gauge | Global response rules |
| `kirby_csms_rules_station` | gauge | Per-station response rules |
| `kirby_csms_history_frames_dropped_total` | counter | Frames that left a station history by eviction or because they were too big |
| `kirby_csms_events_dropped_total` | counter | Engine events the event log missed because it fell behind |
| `kirby_csms_stream_events_dropped_total` | counter | Events that event streams skipped because they fell behind the log |
| `kirby_csms_event_streams` | gauge | Open event streams |
| `kirby_csms_calls_received_total{action}` | counter | CALLs received from stations |
| `kirby_csms_calls_sent_total{action}` | counter | CALLs sent to stations |
| `kirby_csms_api_requests_total{class}` | counter | API responses by status class (`1xx` to `5xx`) |
| `kirby_csms_build_info{version}` | gauge | Always `1`, the version is the label |

- The `action` label takes only action names from the server's protocol tables (the actions a station sends and the ones the server can send); every other name is counted under `other`, so a station cannot grow the number of series. The station id is never a label.
- Counters count from the start of the API and reset on restart. `calls_*` count the CALL frames that crossed the wire; `api_requests_total` counts the responses of the router (a request that hyper rejects before it reaches the router, such as a malformed head, is not counted).
- Faults, rules, stations and streams are read when the endpoint is scraped.

```text
$ curl -s http://127.0.0.1:9100/v1/metrics | grep -v '^#'
kirby_csms_uptime_seconds 23
kirby_csms_stations_known 1
kirby_csms_stations_connected 1
...
kirby_csms_calls_received_total{action="BootNotification"} 1
kirby_csms_calls_received_total{action="StatusNotification"} 4
kirby_csms_calls_sent_total{action="RemoteStartTransaction"} 1
kirby_csms_api_requests_total{class="2xx"} 12
kirby_csms_api_requests_total{class="4xx"} 1
kirby_csms_build_info{version="0.10.0-dev"} 1
```

## Rules and faults

The same engine features as the stdin commands, the script steps `respond` and `inject_fault`, and the terminal UI. What rules and fault kinds do, and the order in which faults, validation, station rules and global rules apply to one CALL: [Response rules and fault injection](csms.md#response-rules-and-fault-injection). The endpoints under `/v1/rules` and `POST /v1/faults` without `station` apply to every station; the per-station endpoints and the optional `station` and `protocol` fields scope a rule or fault to one station, one protocol or both. A global rule with a protocol is set by `PUT /v1/rules/{action}?protocol=`, a `[[rule]]` block with `protocol`, stdin or a script.

```text
$ curl -s -X PUT http://127.0.0.1:9100/v1/rules/Heartbeat -d '{"currentTime":"2030-01-01T00:00:00Z"}'
{"action":"Heartbeat","set":true}
$ curl -s http://127.0.0.1:9100/v1/rules
{"protocol_rules":[],"rules":["Heartbeat"]}
$ curl -s -X DELETE http://127.0.0.1:9100/v1/rules/Heartbeat
{"action":"Heartbeat","cleared":true}

$ curl -s -X POST http://127.0.0.1:9100/v1/faults -d '{"action":"Heartbeat","kind":"call_error","times":2}'
{"id":"f1","injected":true,"remaining":2}
$ curl -s http://127.0.0.1:9100/v1/faults
{"faults":[{"action":"Heartbeat","id":"f1","kind":"call_error","protocol":null,"remaining":2,"scope":"global","station":null}],"remaining":2}
$ curl -s -X DELETE http://127.0.0.1:9100/v1/faults
```

Per station:

```text
$ curl -s -X PUT http://127.0.0.1:9100/v1/stations/CP-1/rules/Authorize -d '{"idTagInfo":{"status":"Blocked"}}'
{"action":"Authorize","protocol":null,"set":true,"station":"CP-1"}
$ curl -s http://127.0.0.1:9100/v1/stations/CP-1/rules
{"rules":[{"action":"Authorize","payload":{"idTagInfo":{"status":"Blocked"}},"protocol":null}],"station":"CP-1"}
$ curl -s -X DELETE http://127.0.0.1:9100/v1/stations/CP-1/rules/Authorize
{"action":"Authorize","cleared":true,"station":"CP-1"}

$ curl -s -X POST http://127.0.0.1:9100/v1/faults -d '{"action":"StartTransaction","kind":"silence","station":"CP-1","protocol":"ocpp1.6","times":3}'
{"id":"f2","injected":true,"remaining":3}
$ curl -s -X DELETE http://127.0.0.1:9100/v1/faults/f2
{"id":"f2","removed":true}
```

**Global rules.**

- `PUT /v1/rules/{action}`: `{action}` must be an action a charge point can send in the protocol of the engine's action table, today `ocpp1.6`, or in the `?protocol=` given (otherwise `400` `unsupported_action`; an unknown `protocol` is `400` `bad_request`; a request beyond the caps is `409`). The body must be a JSON object: the whole CALLRESULT payload, not checked against the schema.
- A global rule without a protocol is one per action and has no cap. A global rule with a protocol is one per action and protocol: rules for the same action with `ocpp1.6` and `ocpp2.0.1` both stay, setting one again replaces only that protocol's rule, and `DELETE /v1/rules/{action}?protocol=` removes only that protocol's rule.

**Station rules.**

- `PUT /v1/stations/{id}/rules/{action}`: the same checks as the global endpoint on `{action}` and the body. The optional query parameter `protocol` (at most once, no other parameter) limits the rule to stations that negotiated that subprotocol; it must be a protocol the server has an action table for (`ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`; `400` `bad_request` otherwise), and `{action}` must be an action a station of that protocol sends. Without it the rule applies whatever the protocol, and `{action}` must be an action of any known protocol. The answer repeats `station`, `action` and `protocol` (`null` when not given). A station rule is one per action: setting it again replaces it, with the new `protocol`. `{id}` is at most 128 bytes without control characters (`400` otherwise).
- `GET` and `DELETE` of one rule use the same `{id}` and `{action}` checks. A `GET` of a station or action without a rule is `404` `unknown_rule`; `DELETE` is idempotent (`cleared` tells whether a rule was removed) and takes no query parameter (`400`). `GET /v1/stations/{id}/rules` is `200` with `"rules":[]` for a station that has none or that was never seen.

**Faults.**

- `POST /v1/faults` body: `{"action","kind","payload"?,"times"?,"station"?,"protocol"?}`. Unknown fields are `400`.
  - `kind` is one of `call_error`, `silence`, `close`, `invalid_payload` or `result`. The last two require a non-null JSON `payload`. The HTTP endpoint sends it as the CALLRESULT without checking its response schema. Use `result` for a temporary regular answer such as one `Pending` boot reply. The faults list preserves the chosen kind.
  - `action` is 1 to 128 bytes without control characters (`400` otherwise); any other name is accepted, so faults can target actions the server does not know.
  - `times` defaults to 1 and must be 1 to 1000000 (`400` otherwise).
  - `station` is an exact station id, 1 to 128 bytes without control characters; `protocol` a protocol with an action table.
  - The answer carries the new `id` besides `injected` and `remaining`.
- `GET /v1/faults`: `remaining` is the sum of the occurrences left in every scope. `faults` lists the stored faults in injection order, each with `id`, `scope` (`"global"` or `"station"`), `station` (the id, `null` for a global fault), `protocol` (`null` when not limited), `action`, `kind` and `remaining` (occurrences left, 1 or more). A fault disappears from the list when its last occurrence is used.
- Fault ids are opaque strings (`f1`, `f2`, ...). An id stays valid until the fault is used up or removed, is never reused during one run and carries no meaning clients may rely on beyond equality. `DELETE /v1/faults/{id}` removes the fault with its remaining occurrences; an id that is not stored answers `200` with `"removed":false` (a fault can be used up between the list and the delete).

**Caps.** A request beyond them is `409` `conflict` with a JSON error and changes nothing; `DELETE /v1/faults` frees the fault caps. Scripts and stdin apply the same checks and caps (an `inject_fault` step fails the script when the store is full); the terminal UI fault form is bounded by the same `times` limit.

| Store | Caps |
| --- | --- |
| Faults | 1000 in all, 100 for one station, 8 MiB of action and payload text over all faults |
| Scoped rules (the per-station rules and the global rules that carry a protocol) | 1000 in all and 8 MiB of payload text over both kinds; 64 per-station rules for one station. A rule that replaces an existing one does not count as new |

## Command-line client

`kirby-csms ctl` calls the API from a shell script or a CI job. It sends the requests of the [OpenAPI document](kirby-csms-openapi.json), prints the JSON the API returns and reports the result in its exit code. It needs no server flags and starts no server. Every flag, environment variable and exit code: [configuration.md](configuration.md#kirby-csms-ctl).

```sh
export KIRBY_CSMS_API_URL=https://csms.example:9100   # default http://127.0.0.1:9100
export KIRBY_CSMS_API_TOKEN_FILE=api.token            # or KIRBY_CSMS_API_TOKEN; none for an open API
export KIRBY_CSMS_API_CA_FILE=ca.pem                  # when the API certificate has a private CA
```

The examples show the output as written to a pipe or a file; on a terminal the JSON is indented.

```text
$ kirby-csms ctl stations
{"stations":[{"active_transactions":[],"connected":true,"connectors":{"0":"Available","1":"Available"},"id":"CP-1","model":"kirby-ocpp","protocol":"ocpp1.6","received_calls":4,"remote_addr":"127.0.0.1:36514","security_events":1,"vendor":"archhaze24"}]}

$ kirby-csms ctl call CP-1 ChangeConfiguration --payload '{"key":"HeartbeatInterval","value":"60"}'
{"ok":true,"outcome":"result","result":{"status":"Accepted"}}

$ kirby-csms ctl call CP-1 NoSuchAction; echo "exit $?"
{"code":"NotImplemented","details":{},"error":"CALLERROR NotImplemented: NoSuchAction is not an OCPP 1.6J action","ok":false,"outcome":"call_error"}
exit 4

$ kirby-csms ctl bulk 'CP-*' Reset --payload '{"type":"Soft"}'
{"action":"Reset","results":[{"code":null,"details":null,"error":null,"ok":true,"outcome":"result","protocol":"ocpp1.6","result":{"status":"Accepted"},"station":"CP-1"}]}

$ kirby-csms ctl station nobody; echo "exit $?"
{"error":{"code":"unknown_station","message":"unknown station nobody"}}
exit 1

$ kirby-csms ctl export history CP-1 --as csv --kind call --output history.csv
$ kirby-csms ctl faults add Heartbeat --kind call_error --times 2
{"id":"f1","injected":true,"remaining":2}
$ kirby-csms ctl events --station CP-1 --with-id --count 2
{"id":"1794579973220481","event":"frame","data":{"action":"Heartbeat","direction":"in",...}}
```

Commands: `health`, `index`, `stations`, `station`, `forget`, `call`, `bulk`, `history`, `transactions`, `rules list|show|set|clear`, `faults list|add|remove|clear`, `metrics`, `events`, `export history|transactions` and `mcp` (see [MCP server](#mcp-server)). Each command uses the routes of the [endpoint table](#endpoints); the route of every command is in the [command table](configuration.md#ctl-commands).

| Exit code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | The API answered with an error status (the error body is on stderr) |
| 2 | Usage error |
| 3 | The API could not be reached or its answer is unusable (connection, TLS, timeout or protocol error) |
| 4 | A `call` or `bulk` reached the API but a station answered with a CALLERROR or not at all (`"ok":false`), or a `bulk` pattern matched no station (`no station matched the pattern` on stderr, the empty answer on stdout) |

So a script can tell a refused request from a failed call from a missing server.

- **Token.** It comes from `KIRBY_CSMS_API_TOKEN` or a token file; there is no token flag, since flag values are visible in `ps`. It is never printed, not even in error messages. `--payload` is visible in `ps` as well: use `--payload-file` (`-` reads stdin) for a payload that holds a secret.
- **Output.** JSON is printed on one line as the API sent it (indented with `--pretty` and on a terminal). Text that came from stations is untrusted: characters that could drive a terminal are written as escapes, in JSON as `\uXXXX`, so the output stays valid JSON. Station ids and filter values are percent-encoded in the request.
- **Following events.** `events` prints one JSON line per event and reconnects with `Last-Event-ID` when the stream ends. Once an event with an id has been printed (or `--last-event-id` was given), the reconnect resumes after it, so the tail has no gaps and no repeats within what the server holds (see [Resume](#resume)). Before that, the server has sent no id yet: a reconnect starts from the live stream, events sent while the connection was down are lost, and `events` prints a note on stderr. A `200` answer that is not an event stream (`Content-Type: text/event-stream`) is a transport error. To continue in a later run, print the ids with `--with-id` and pass the last one as `--last-event-id`. `--count N` ends the run after N events; `--once` disables reconnecting.
- **Limits.** One request per connection, like the server's own limit. An answer larger than 64 MiB is refused. Request bodies follow the limits of [Send a call](#send-a-call).

### MCP server

`kirby-csms ctl mcp` exposes the API as [Model Context Protocol](https://modelcontextprotocol.io) tools over stdin/stdout. It accepts individual JSON-RPC requests for protocol versions `2025-06-18` and `2024-11-05`. Use the connection options of `ctl` (`--url`, the token variables or `--token-file`, `--ca-file`, the client certificate, `--timeout`). A stdio server configuration looks like this.

```json
{"mcpServers": {"csms": {"command": "kirby-csms", "args": ["ctl", "mcp", "--url", "http://127.0.0.1:9100"]}}}
```

| Tool | Route |
| --- | --- |
| `list_stations`, `get_station`, `forget_station` | `GET /v1/stations`, `GET` / `DELETE /v1/stations/{id}` |
| `get_history` | `GET /v1/stations/{id}/history` (`limit`, `since`, `action`, `kind`, `direction`) |
| `list_transactions` | `GET /v1/transactions` |
| `list_actions` | `GET /v1/actions?protocol=` |
| `send_call`, `send_call_to_many` | `POST /v1/stations/{id}/calls`, `POST /v1/calls` |
| `list_rules`, `set_rule`, `clear_rule` | The rule routes, global or for one station |
| `list_faults`, `add_fault`, `remove_fault`, `clear_faults` | The fault routes |
| `wait_for_event` | `GET /v1/events`: the next event of the given `types` (and `station_id`) within `timeout_ms` (default 30000, at most 300000), or `{"timed_out": true}` |

- **Results.** A tool returns the API's JSON answer as text and as structured content. An API error or a failed request comes back as a tool error with the API's `{"error":{...}}` body (`{"error":{"code":"transport",...}}` when the API could not be reached). Arguments are checked against each tool's input schema first.
- **Concurrency.** Tool calls other than `wait_for_event` run one at a time in arrival order (at most 32 wait in line), while `wait_for_event` calls run beside them (at most 32 at a time). `ping` is answered at once, and `notifications/cancelled` ends a wait, the running call or a queued one without an answer. `--timeout` covers the start of the event stream, then `timeout_ms` applies.
- **Output.** stdout carries only protocol messages; the token never appears in any output except in request ids, which are echoed unchanged.
- **End of input** ends pending waits; the server answers the running and queued calls and exits with code 0.

Use [`kirby-ocpp ctl` or `kirby-ocpp ctl mcp`](emulator-api.md#mcp-server) for the emulator's live snapshot and station steps. On OCPP 2.x, the snapshot includes each EVSE's `pending_authorization` and the station's `master_pass_evses` for `present_master_pass` and `select_master_pass`. OCPP 2.1 also supports `power_off` and `power_on`, with `powered_off` in the snapshot.

## Errors and limits

Every error the API produces has the body `{"error":{"code":"<code>","message":"<text>"}}` and `Content-Type: application/json`. The `code` is stable (snake_case); the `message` is for people and may change. One exception: what hyper answers before the request reaches the router has an empty body and no `Content-Type`: `400` for a malformed request line or head (and for an invalid `Host` or header syntax hyper rejects), `431` for a head that is too large, and a connection closed without any answer when the head is not complete within the head timeout. Clients must not parse the body of those answers.

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Invalid JSON or fields, bad `timeout_ms`, bad `limit`, `since`, `action`, `kind`, `direction`, `state` or `format`, a malformed `last_event_id`, unknown or repeated query parameter, unsafe or over-long station id, more than one `Host` header, bad fault, an unknown `protocol`, a rule body that is not an object |
| 400 | `unsupported_action` | `PUT`/`DELETE` of `/v1/rules/{action}` or `/v1/stations/{id}/rules/{action}`, and `GET` of the latter, with an action that is not a known charge-point action for the protocol (`StartTransaction` with `?protocol=ocpp2.0.1`, for example) |
| 401 | `unauthorized` | Token configured and missing or wrong |
| 403 | `forbidden` | No token configured and the request has an `Origin` header (with `--web`: other than the page's own origin), `Sec-Fetch-Site: cross-site` or a non-loopback `Host` |
| 404 | `not_found` | Unknown route |
| 404 | `unknown_rule` | `GET /v1/stations/{id}/rules/{action}` for a station that has no rule for the action |
| 404 | `unknown_station` | The station id was never seen (or was forgotten) |
| 405 | `method_not_allowed` | Wrong method for the path |
| 408 | `request_timeout` | Request body not complete 10 s after the head |
| 409 | `station_not_connected` | A call to a station that is known but not connected |
| 409 | `conflict` | Forgetting a connected station; fault store or rule store full |
| 409 | `no_signing_ca` | `POST /v1/stations/{id}/certificates/sign` without `--signing-ca-cert` |
| 409 | `no_certificate_request` | `POST /v1/stations/{id}/certificates/sign` before the station sent a `SignCertificate` |
| 409 | `signing_failed` | `POST /v1/stations/{id}/certificates/sign` with a CSR that cannot be signed |
| 413 | `payload_too_large` | Request body over 1 MiB (also when chunked) |
| 429 | `too_many_requests` | Too many commands in flight, too much request data held by calls in flight, or 1024 calls already waiting for the station |
| 500 | `internal` | A call failed in a way that is neither a protocol outcome nor a request problem (for example an unexpected frame as the answer) |
| 503 | `too_many_streams` | Already 16 event streams open |

New codes may be added within `/v1`; clients must treat an unknown `code` by its status.

**Connection limits.**

- At most 512 connections at once; extra ones are closed immediately. That is more than the 256 command slots plus 16 streams, so `429` stays reachable.
- A client has 10 s to send the complete request head (hyper's `header_read_timeout`: it starts at connect, blank lines before the request line do not stop it, any line ending is accepted; the connection is cut otherwise) and 10 s to send the body (`408`).
- Every response produced by a route carries `Connection: close`, so a connection serves one request (hyper's own `400`/`431` answers and cuts by the head timeout do not carry the header).
- A call waits as long as its `timeout_ms`, which also counts the time it spends queued behind other calls of the same station. Once the answer is ready, writing it has a total limit of 60 s from the first byte (a client draining a byte at a time is cut), and a write that makes no progress for 30 s ends the connection. An event stream is exempt from the 60 s limit.
- After a response the server shuts down its side and reads, for up to 100 ms and 64 KiB, what the client is still sending. This lets an early `401`, `403` or `413` reach a client that is mid-upload.
- A request body is buffered in memory before the request is routed, up to 1 MiB per connection; with 512 connections open at once the API can hold up to 512 MiB of request bodies. The 32 MiB budget of [Send a call](#send-a-call) applies only to the payloads of calls in flight.
- More than one `Host` header is `400`.
- On shutdown the listener closes at once, open connections get 3 s, then every one is dropped (closed) and awaited: none outlives the API.

## Related pages

[CSMS](csms.md) · [Emulator HTTP API](emulator-api.md) · [Configuration](configuration.md) · [Security](security.md) · [Architecture](architecture.md) · [Docs index](README.md)
