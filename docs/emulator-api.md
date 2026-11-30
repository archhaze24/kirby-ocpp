# Emulator HTTP API

Drive a running `kirby-ocpp` from scripts, CI or another program: list stations, read their live state, run any scenario step, follow events. JSON over plain HTTP or HTTPS, off by default.

Contents: [Start](#start) · [Contract and auth](#contract-and-auth) · [Endpoints](#endpoints) · [Steps](#steps) · [Log and events](#log-and-events) · [Errors](#errors) · [Web UI](#web-ui) · [Related pages](#related-pages)

## Start

```text
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --api-listen 127.0.0.1:9200
api listening on http://127.0.0.1:9200
```

```sh
curl -s http://127.0.0.1:9200/v1/stations
curl -s -X POST http://127.0.0.1:9200/v1/stations/CP-1/steps -d '{"action":"plug","connector":1}'
curl -s -X POST http://127.0.0.1:9200/v1/stations/CP-1/steps -d '{"action":"authorize","id_tag":"TAG1"}'
curl -N http://127.0.0.1:9200/v1/events?station=CP-1
```

The API runs beside the terminal UI, in headless mode and in a fleet (`--count`), and stops with the station. With `--json` the start line is the event `{"type":"api_listening","url":"http://127.0.0.1:9200"}`. Port `0` picks a free port. `run`, `replay`, `suite`, `check` and `state` refuse the API flags (exit 2). Flags: [configuration.md](configuration.md#api).

## Contract and auth

The API follows the rules of the `kirby-csms` API, with the same implementation underneath:

- **Contract.** It has the `/v1` prefix and `api_version` 1. Additive changes keep `/v1`. Error bodies are `{"error":{"code","message"}}`, and only the `code` is stable. A field that exists in a shape is always present (`null` when unknown). `OPTIONS`, `405` and `Allow` behave the same way. See [api.md](api.md#contract).
- **Auth.** Without a token the API listens on loopback only and refuses browsers. With `--api-token` or `--api-token-file` every request needs `Authorization: Bearer TOKEN`. A non-loopback `--api-listen` needs both a token and `--api-tls-cert`/`--api-tls-key`, and `--api-tls-client-ca` adds mutual TLS. See [api.md](api.md#auth-model) and [api.md](api.md#tls).
- **Machine-readable description.** The [OpenAPI document](kirby-ocpp-openapi.json) lists every route and shape. It ships in release archives as `kirby-ocpp-openapi.json`, and a test ties it to the route table.

Secrets (`AuthorizationKey`, secret device-model values, URL passwords) are redacted in every answer and event, also with `--show-secrets`.

## Endpoints

| Method and path | Answer |
| --- | --- |
| `GET /v1` | Index: `api_version`, `version`, `resources` (each `path`, `methods`) |
| `GET /v1/health` | `{"ok":true,"api_version":1,"version":"0.9.0","stations":1}` |
| `GET /v1/stations` | `{"stations":[...]}`, in start order |
| `GET /v1/stations/{id}` | The station object plus `state` |
| `POST /v1/stations/{id}/steps` | Runs one scenario step, see [Steps](#steps) |
| `GET /v1/stations/{id}/log` | Recent events of the station, see [Log and events](#log-and-events) |
| `GET /v1/events` | Server-Sent Events of all stations, `?station=ID` for one |

A station object has the keys:

| Key | Value |
| --- | --- |
| `id` | Station id |
| `protocol` | `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1` |
| `connected` | Whether the WebSocket connection is open |
| `registration` | `Accepted`, `Pending` or `Rejected` from the last BootNotification answer, `null` before the first one |
| `url` | CSMS URL, password removed |
| `evse_count` | Connectors (1.6) or EVSEs (2.x) |
| `active_transactions` | Running transactions |

`state` in `GET /v1/stations/{id}` is the full live snapshot (connectors or EVSEs, transactions, configuration or device-model variables, ...). It follows the station's model and protocol, so it is not covered by the golden-shape rule.

## Steps

`POST /v1/stations/{id}/steps` takes one scenario step ([1.6 actions](scenarios.md#actions), [2.x actions](scenarios.md#ocpp-201-scenarios)) as a JSON object. The keys are those of a TOML step in the station's protocol, and it is checked by the same parser:

```sh
curl -s -X POST localhost:9200/v1/stations/CP-1/steps -d '{"action":"plug","connector":1}'
curl -s -X POST localhost:9200/v1/stations/CP-1/steps -d '{"action":"send_raw","call":"Heartbeat","payload":{}}'
curl -s -X POST 'localhost:9200/v1/stations/CP-1/steps?timeout_ms=60000' -d '{"action":"wait_for","condition":{"kind":"tx_active","connector":1},"timeout_ms":50000}'
```

- The step runs on the live station. Its connection, transactions and state stay as they are, exactly as if the next step of a scenario ran.
- The answer is `200` with `{"ok":<bool>,"step":{...}}`. `step` is the step entry of a [run report](scenarios.md#reports): name, action, status, duration, message and failure evidence. `ok` is `true` when the step passed.
- A step that fails on the protocol level is still `200`, with `ok:false`. Examples: a rejected token, a CALLERROR, an expectation that does not hold.
- `timeout_ms` (1 to 86400000, default 30000) bounds the whole step. A step still running then fails with `step timed out after N ms`. A command the step already gave the station is not withdrawn: a CALL still waiting behind another one goes out later and its answer applies, so read the station or the log before you retry.
- One step runs at a time per station. A second request meanwhile gets `409` `station_busy`. Different stations of a fleet run steps in parallel.
- Steps that only make sense inside a scenario get `400` `unsupported_step`: `expect_call`, `expect_reply` and `repeat`.
- `reply` passes as soon as the reply is armed, and the reply stays armed until it has answered `times` CSMS CALLs. A scenario with `reply` steps that ends in the terminal UI disarms it too. `must_fire` needs a scenario (`400`).
- `${...}` variables are not available here (`400`); put the value into the step.

## Log and events

Every event of every station goes into one memory ring (1024 events, 8 MiB of text). Each entry has an id and holds the object that `--json` prints for the event, plus `station`: `frame` (with `payload`), `log`, `state_changed`, and `note` when events were dropped.

`GET /v1/stations/{id}/log?limit=&since=` reads the ring for one station:

```json
{"station":"CP-1","entries":[{"id":"1794161964006231","event":"frame","data":{...}}],"next_cursor":"1794161964006231","gap":false}
```

- `limit`: 1 to 1000, default 100.
- `since`: an event id. The answer holds the entries after it; without `since` it starts at the oldest entry still held.
- Pass `next_cursor` (the id of the last entry, `null` for an empty page) as the next `since`.
- `gap` is `true` when entries after `since` were already dropped from the ring.

`GET /v1/events` streams the same entries as Server-Sent Events. It behaves exactly like the stream of `kirby-csms`: `id:` lines, resume with `Last-Event-ID` or `last_event_id`, `resync` and `note` events, keep-alives, at most 16 streams and a maximum age of 1 hour. See [api.md](api.md#event-stream).

## Errors

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Body that is not a JSON object, an invalid step (the scenario parser's message), JSON `null` in a step, `${...}`, `must_fire` on `reply`, a bad `timeout_ms`, `limit` or `since`, an unknown or repeated query parameter |
| 400 | `unsupported_step` | `expect_call`, `expect_reply`, `repeat` |
| 401 | `unauthorized` | Token set and missing or wrong |
| 403 | `forbidden` | Browser request or non-loopback `Host` without a token |
| 404 | `unknown_station` | No station with this id |
| 404 | `not_found` | Unknown route |
| 409 | `station_busy` | Another step runs on this station |
| 503 | `too_many_streams` | Already 16 event streams open |

The request limits, the shared rules on bodies, heads and connections, and the answers produced before routing are those of [api.md](api.md#errors-and-limits).

## Web UI

`--web` (env `OCPP_WEB`, key `web` in `[api]`) serves a browser UI on the API listener. Without `--api-listen` it listens on `127.0.0.1:9200`; with `--api-listen` it uses that address.

```text
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --web
api listening on http://127.0.0.1:9200
web UI on http://127.0.0.1:9200/
```

With `--json` the second line is the event `{"type":"web_ui","url":"http://127.0.0.1:9200/"}`. `run`, `replay`, `suite`, `check` and `state` refuse `--web` like the other API flags (exit 2).

The page drives the station through the endpoints above, nothing else:

- **Stations.** With one station the page opens it; with a fleet (`--count`) it lists them with connection, registration, the status of each connector or EVSE and running transactions. From 9 stations on, a filter narrows the list by id, protocol or connection.
- **Station header.** Connection and registration, the CSMS URL, and one-click actions: Connect or Disconnect (one button that follows the connection), Reconnect, Boot and Heartbeat.
- **Connector or EVSE cards.** Status, transaction (id, token, energy), meter and battery, with quick actions grouped by task: Plug in or Unplug (one button that follows the cable), a token with Present token, Stop transaction, Meter sample with the energy to add, and under "Status and faults" a status, a fault and Clear fault. Every action is one scenario step; a button that cannot work now is off and its tooltip says why. The result of each action shows in a toast that can be dismissed; a passed one goes away by itself.
- **Step runner.** Every step of the station's protocol ([1.6](scenarios.md#actions), [2.x](scenarios.md#ocpp-201-scenarios)) from a form, or as raw JSON. The search box filters the list; the arrow keys pick a step and Enter moves to its form. The report of each step (status, message, duration, evidence of a failure) shows beside the form, newest first. `expect_call`, `expect_reply` and `repeat` are not offered: they need a scenario.
- **Log.** Frames and log lines live, with `in`/`out` direction chips, a CALL beside its answer, filters, pause and a copy button. Log lines that only repeat an accepted answer (`StatusNotification accepted`) are dimmed. The page resumes from the last event id when the stream drops and reads the log again after a `resync`.
- **State.** The `state` object as a tree that folds, with a copy button.

Light and dark theme, and a layout down to phone width. Auth is the same as for the [`kirby-csms` UI](api.md#web-ui): without a token the API only accepts requests from loopback, and the page's own requests (same origin) are accepted; with `--api-token` the page asks for the token, checks it before it closes the dialog (a wrong token is reported there) and keeps it for the browser tab. Release binaries include the UI; a build from source includes it after `trunk build --release` in `crates/kirby-ocpp-web` ([development.md](development.md#web-ui)), otherwise `/` shows how to build it.

## Related pages

- [api.md](api.md): the `kirby-csms` API, with the shared contract, auth and event stream rules in full
- [scenarios.md](scenarios.md#actions): every step and its keys
- [configuration.md](configuration.md#api): the `--api-*` flags and the `[api]` table
- [emulator.md](emulator.md): the emulator itself
