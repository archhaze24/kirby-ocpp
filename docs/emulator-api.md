# Emulator HTTP API

Drive a running `kirby-ocpp` from scripts, CI or another program: list stations, read their live state, run any scenario step, follow events. JSON over plain HTTP or HTTPS, off by default.

Contents: [Start](#start) · [Contract and auth](#contract-and-auth) · [Endpoints](#endpoints) · [Steps](#steps) · [Step catalog](#step-catalog) · [Log and events](#log-and-events) · [Errors](#errors) · [Command-line client](#command-line-client) · [MCP server](#mcp-server) · [Web UI](#web-ui) · [Related pages](#related-pages)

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
| `GET /v1/steps?protocol=P` | The steps a station of protocol `P` accepts, with their keys, see [Step catalog](#step-catalog) |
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
- The answer is `200` with `{"ok":<bool>,"step":{...},"command":...,"answer":...}`. `step` is the step entry of a [run report](scenarios.md#reports): name, action, status, duration, message and failure evidence. `ok` is `true` when the step passed.
- `answer` is what a passed step answered, the value a [`capture`](scenarios.md) reads: `{"url"}` of `web_payment_url`, `{"status","transaction_id","evse"}` of the token steps, `psp_ref` and `transaction_id` of `pay_by_card`, `request_id` of `battery_swap`, the stream `id` of `open_event_stream`, the CALLRESULT payload of `send_raw` and `data_transfer`. It is `null` for a step without an answer (`plug`, `sleep`, `wait_for`, ...) and for a failed step.
- `command` tells what became of the station command the step sent: `"started"` when the station ran it (also when the step failed, or timed out after the command went out), `"withdrawn"` when the step ended before the command's turn came, so the station never ran it, and `null` for steps that send no command (`sleep`, `wait_for`, or a step refused before it sent anything).
- A step that fails on the protocol level is still `200`, with `ok:false`. Examples: a rejected token, a CALLERROR, an expectation that does not hold.
- `timeout_ms` (1 to 86400000, default 30000) bounds the whole step. A step still running then fails with `step timed out after N ms`, followed by what happened to its command:
  - `; the command was withdrawn before it was sent` (`command:"withdrawn"`). A command whose answer waits on a CALL (`heartbeat`, `authorize`, `start_tx`, `send_raw`, ...) runs only when no other CALL is queued or waiting for an answer. Until then it can be withdrawn: no state change, no CALL, nothing recorded.
  - `; the command was already sent and still runs, its answer applies` (`command:"started"`). Read the station or the log before you retry.
- A client that closes its connection before the answer ends the step the same way: a command still waiting for its turn is withdrawn.
- One step runs at a time per station. A second request meanwhile gets `409` `station_busy`. Different stations of a fleet run steps in parallel.
- Steps that only make sense inside a scenario get `400` `unsupported_step`: `expect_call`, `expect_reply`, `manual_action` and `repeat`.
- `reply` passes as soon as the reply is armed, and the reply stays armed until it has answered `times` CSMS CALLs. A scenario with `reply` steps that ends in the terminal UI disarms it too. `must_fire` needs a scenario (`400`).
- `${...}` variables are not available here (`400`); put the value into the step.

## Step catalog

`GET /v1/steps?protocol=P` lists the steps of one protocol that `POST /v1/stations/{id}/steps` accepts, in menu order, with the keys of each and a minimal valid step. `protocol` is required and takes `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`; it must be given once, no other parameter is accepted, and a missing, repeated or unknown value is `400` `bad_request`. `expect_call`, `expect_reply` and `repeat` are not listed (they need a scenario).

```json
{"protocol":"ocpp2.0.1","steps":[{"name":"plug","title":"Plug in","summary":"The EV plugs in","group":"Charging","fields":[{"name":"evse","label":"EVSE","type":"integer","choices":[],"default":1,"required":true,"hint":""}],"template":{"action":"plug","evse":1}}]}
```

| Step key | Value |
| --- | --- |
| `name` | The `action` of the step |
| `title`, `summary` | The menu title and the one-line description |
| `group` | `Connection`, `Charging`, `Messages`, `Waiting` or `Scripted answers` |
| `fields` | The keys of the step besides `action`, in form order |
| `template` | A minimal valid step: send it as it is, or change its values |

| Field key | Value |
| --- | --- |
| `name` | The key in the step object |
| `label`, `hint` | The form label and a short note (`""` when none) |
| `type` | `text`, `integer`, `choice`, `json` (any JSON value), `object` or `boolean` |
| `choices` | The allowed values of a `choice` field, `[]` otherwise |
| `default` | The initial value in the field's type (a number for `integer`, `true`/`false` for `boolean`, a JSON value for `json` and `object`, a string otherwise), `null` when there is none |
| `required` | Whether the step is invalid without the key |

Every key is always present. New step keys and field types may be added within `/v1`. The keys and their rules are those of the [scenario reference](scenarios.md#actions); the catalog is a guide, the step parser has the last word.

## Log and events

Every event of every station goes into one memory ring (1024 events, 8 MiB of text). Each entry has an id and holds the object that `--json` prints for the event, plus `station`: `frame` (with `payload`: of a CALL, a CALLRESULT or an OCPP 2.1 SEND), `log`, `state_changed` (with `ts`, the time it was recorded), and `note` when events were dropped.

`GET /v1/stations/{id}/log?limit=&since=` reads the ring for one station:

```json
{"station":"CP-1","entries":[{"id":"1794161964006231","event":"frame","data":{...}}],"next_cursor":"1794161964006231","gap":false,"latest":"1794161964006240"}
```

- `limit`: 1 to 1000, default 100.
- `since`: an event id. The answer holds the entries after it; without `since` it starts at the oldest entry still held.
- Pass `next_cursor` (the id of the last entry, `null` for an empty page) as the next `since`.
- `gap` is `true` when entries after `since` were already dropped from the ring.
- `latest` is the id of the station's newest entry still held; when the ring holds none of the station (a quiet station in a busy fleet), it is the newest event id of the API. It is never `null`. Pass it as `since`, or as `Last-Event-ID` of the event stream, to see only what happens from now on without paging through the ring.

`GET /v1/events` streams the same entries as Server-Sent Events. It behaves exactly like the stream of `kirby-csms`: `id:` lines, resume with `Last-Event-ID` or `last_event_id`, `resync` and `note` events, keep-alives, at most 16 streams and a maximum age of 1 hour. See [api.md](api.md#event-stream).

## Errors

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Body that is not a JSON object, an invalid step (the scenario parser's message), JSON `null` in a step, `${...}`, `must_fire` on `reply`, a bad `timeout_ms`, `limit` or `since`, a missing or unknown `protocol` of `/v1/steps`, an unknown or repeated query parameter |
| 400 | `unsupported_step` | `expect_call`, `expect_reply`, `manual_action`, `repeat` |
| 401 | `unauthorized` | Token set and missing or wrong |
| 403 | `forbidden` | Browser request or non-loopback `Host` without a token |
| 404 | `unknown_station` | No station with this id |
| 404 | `not_found` | Unknown route |
| 409 | `station_busy` | Another step runs on this station |
| 503 | `too_many_streams` | Already 16 event streams open |

The request limits, the shared rules on bodies, heads and connections, and the answers produced before routing are those of [api.md](api.md#errors-and-limits).

## Command-line client

`kirby-ocpp ctl` calls the API from a shell script or a CI job: it sends the requests of the [OpenAPI document](kirby-ocpp-openapi.json), prints the JSON the API returns and reports the result in its exit code. It starts no station, and the station flags, the `OCPP_*` variables and the configuration file do not apply to it. It must be the first argument. Every flag, environment variable and exit code: [configuration.md](configuration.md#kirby-ocpp-ctl).

```sh
export KIRBY_OCPP_API_URL=http://127.0.0.1:9200   # the default, the address of --web
export KIRBY_OCPP_API_TOKEN_FILE=api.token        # or KIRBY_OCPP_API_TOKEN; none for an open API
```

The examples show the output as written to a pipe or a file; on a terminal the JSON is indented.

```text
$ kirby-ocpp ctl stations
{"stations":[{"active_transactions":0,"connected":true,"evse_count":1,"id":"CP-1","protocol":"ocpp1.6","registration":"Accepted","url":"ws://127.0.0.1:9000/ocpp"}]}

$ kirby-ocpp ctl step CP-1 '{"action":"plug","connector":1}'
{"answer":null,"command":"started","ok":true,"step":{"action":"plug","actual":null,"duration_ms":0,"expected":null,"index":0,"label":"plug c1","name":"plug","params":null,"reason":null,"status":"passed"}}

$ kirby-ocpp ctl step CP-1 '{"action":"authorize","id_tag":"BLOCKED"}' >/dev/null; echo "exit $?"
exit 4

$ kirby-ocpp ctl step CP-1 --step-file start.json --timeout-ms 60000
$ kirby-ocpp ctl log CP-1 --limit 20
$ kirby-ocpp ctl steps ocpp2.0.1
$ kirby-ocpp ctl events --station CP-1 --with-id --count 2
{"id":"1794579973220481","event":"frame","data":{"action":"Heartbeat","direction":"out",...}}
```

Commands: `health`, `index`, `stations`, `station`, `step`, `log`, `steps`, `events` and `mcp` (see [MCP server](#mcp-server)); each other command is one request of the [endpoint table](#endpoints).

- **Exit codes.** `0` success, `1` the API answered with an error status (`404` `unknown_station`, `409` `station_busy`, `400` `unsupported_step`, ...; the error body is on stderr), `2` usage error, `3` the API could not be reached or its answer is unusable, `4` the step ran but did not pass (`"ok":false`; the report is on stdout). A script can tell a refused step from a failed one from a missing emulator.
- **The log.** `log CP-1 --limit 20` prints the 20 newest entries, oldest first; `--since ID` prints the entries after an id instead (see [configuration](configuration.md#kirby-ocpp-ctl-commands)). `events --type frame --type log` leaves out `state_changed`; a `resync` or `note` (events were missed) is still printed.
- **The step.** One JSON object, as the argument or from `--step-file` (`-` reads stdin). The argument is visible in `ps`; use the file for a step that holds a secret. Without `--timeout-ms` the API's 30 s apply, and the request may take that long plus 10 s whatever `--timeout` says.
- **Token, TLS, output and events** work as for [`kirby-csms ctl`](api.md#command-line-client): the token comes from `KIRBY_OCPP_API_TOKEN` or a token file and is never printed; `--ca-file` and `--client-cert`/`--client-key` reach an API with a private CA or mutual TLS; text from stations and the CSMS is escaped so it cannot drive a terminal; `events` resumes with `Last-Event-ID` after a lost connection (pass `latest` of `log` as `--last-event-id` to start from now).

## MCP server

`kirby-ocpp ctl mcp` lets an LLM client drive a running emulator: it serves the API as [Model Context Protocol](https://modelcontextprotocol.io) tools over stdin/stdout (JSON-RPC, protocol versions `2025-06-18` and `2024-11-05`; batches are not accepted). It takes the connection options of `ctl` (`--url`, the token variables or `--token-file`, `--ca-file`, client certificate, `--timeout`). Register it as a stdio server, for example:

```json
{"mcpServers": {"emulator": {"command": "kirby-ocpp", "args": ["ctl", "mcp", "--url", "http://127.0.0.1:9200"], "env": {"KIRBY_OCPP_API_TOKEN_FILE": "api.token"}}}}
```

| Tool | Route | Runs |
| --- | --- | --- |
| `list_stations`, `get_station` | `GET /v1/stations`, `GET /v1/stations/{id}` | beside the others |
| `list_steps` | `GET /v1/steps?protocol=` | beside the others |
| `run_step` | `POST /v1/stations/{id}/steps?timeout_ms=` (`step`, `timeout_ms` default 30000) | one at a time, in order |
| `get_log` | `GET /v1/stations/{id}/log` (`limit`, `since`) | beside the others |
| `wait_for_event` | `GET /v1/events`: the next event of the given `types`, `station_id` and, for frames, `action`, `direction` and `kind`, within `timeout_ms` (default 30000, at most 300000) | beside the others |

- **Answers.** A tool returns the API's JSON answer as text and as structured content. A step that fails on the protocol level (a rejected token, a CALLERROR, a step timeout) is a normal answer with `"ok":false`. An API error or a failed request is a tool error with the API's `{"error":{...}}` body (`{"error":{"code":"transport",...}}` when the API could not be reached). Arguments are checked against each tool's input schema first (`-32602` otherwise).
- **Order.** `run_step` calls run one at a time in arrival order (at most 32 wait in line), so two steps sent together never meet `409` `station_busy` from each other; another client's step still can. The reads and `wait_for_event` run beside them (at most 32 at a time), so `get_station` and `get_log` answer while a long `wait_for` step runs. `ping` is answered at once.
- **Cancel.** `notifications/cancelled` ends a wait, a read or a queued step without an answer. A step the station has already started keeps running until it ends or its `timeout_ms` passes, and holds the station meanwhile; so does a step whose request ran out of `--timeout`.
- **Events without gaps.** `wait_for_event` answers `{"id","event","data","gap"}` or `{"timed_out":true}`. With `since` (an event id: `latest` or `next_cursor` of `get_log`, or the `id` of an earlier wait) it also matches events that arrived after that id, so nothing is missed between two calls; `gap` is `true` when the ring no longer held the events after `since`. `kind` is `call` for message type 2 and SEND (6), `result` for 3, `error` for 4 and 5; `direction` `in` is a message from the CSMS. `action`, `direction` and `kind` alone imply `types: ["frame"]`; with `types` that leave out `frame` they are an error.
- **Untrusted text.** Frames carry text that the CSMS chose, and the server's instructions tell the model to treat it as data. Keep that in mind when the CSMS under test is not your own.
- **Lifecycle.** stdout carries only protocol messages; the token never appears in any output except in request ids, which are echoed unchanged. End of input ends pending waits; the server answers the running reads, finishes the running and queued steps and exits with code 0.

## Web UI

`--web` (env `OCPP_WEB`, key `web` in `[api]`) serves a browser UI on the API listener. Without `--api-listen` it listens on `127.0.0.1:9200`; with `--api-listen` it uses that address.

```text
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --web
api listening on http://127.0.0.1:9200
web UI on http://127.0.0.1:9200/
```

With `--json` the second line is the event `{"type":"web_ui","url":"http://127.0.0.1:9200/"}`. `run`, `replay`, `suite`, `check` and `state` refuse `--web` like the other API flags (exit 2).

The page drives the station through the endpoints above, nothing else:

- **Stations.** With one station the page opens it; with a fleet (`--count`) it lists them as compact cards (the status of every connector or EVSE in the tooltip). A card names only what deviates from a connected, registered, idle station: offline, registration, faulted units, units in use by status, unavailable units, running transactions; only a fault is red. The CSMS URL is named once when every station shares it. Toggles show only the stations that need attention, are offline, are in use or are idle, each with its count; from 9 stations on, a filter also narrows the list by id, protocol or connection.
- **Station header.** Connection and registration, the CSMS URL, and one-click actions: Connect or Disconnect (one button that follows the connection), Reconnect, Boot and Heartbeat.
- **Connector or EVSE cards.** Status and cable. While a transaction runs, its id and token, its charging state when the status does not say it (a 2.x EVSE is `Occupied`), the energy and the battery lead the card, and Stop transaction is the emphasized action; without the EV battery model (`--ev-battery-wh`) the energy rises only with meter samples, and the card says so. Meter (while it differs from the transaction energy), offered power (2.x) or error code (1.6) and reservation follow in a smaller line, with quick actions grouped by task: Plug in or Unplug (one button that follows the cable), a token with Present token, Stop transaction, Meter sample with the energy to add, and under "Status and faults" a status, a fault and Clear fault. A 2.x transaction also shows its power while it draws or gives back energy (a 2.1 transaction always, with its operation mode): negative, with `Discharging to the grid`, while a V2X EV gives energy back. When the station reports them, the line of facts adds the operation mode of the transaction (2.1), the exported energy, the answer to the EV's ISO 15118 charging needs, the battery in a battery swap slot, a card payment (PSP reference and reserved amount) and a web payment hold; the QR code URL of a web payment has a line of its own with a copy button. Every action is one scenario step; a button that cannot work now is off and its tooltip says why. The result of each action shows in a toast that can be dismissed, unless the Results list is on screen; a passed one goes away by itself.
- **Station details.** Under the cards of a 2.x station, only for what it reports: the network profiles when the CSMS wrote one (slot in use, priority, URL, security profile and identity of each slot; never a password), the installed certificates with the pending certificate requests and the security events waiting for the CSMS, the DER controls with the alarm in force, the open event streams, the payments (open card payments, web payments, settlements waiting, the last receipt URL) and the battery swap state (batteries in the slots, the swap in progress). A 1.6 station and a 2.x station without any of these show no such section.
- **Step runner.** Every step of the station's protocol ([1.6](scenarios.md#actions), [2.x](scenarios.md#ocpp-201-scenarios)) from a form, or as raw JSON. The search box filters the list; the arrow keys pick a step and Enter moves to its form (on narrow screens one select replaces the list). A new form starts on the first free connector or EVSE. The report of each step (status, message, duration, evidence of a failure, what a passed step answered, such as the URL of `web_payment_url`) shows beside the form, newest first; `Details` shows the step as sent and the whole API answer. `expect_call`, `expect_reply`, `manual_action` and `repeat` are not offered: they need a scenario.
- **Log.** Frames and log lines live, with `In`/`Out` direction tags, a CALL beside its answer, filters (text, kind, direction), pause and a copy button; log lines and notes share one quiet style. The page resumes from the last event id when the stream drops and reads the log again after a `resync`.
- **State.** The `state` object as a tree that folds, with a copy button.

Light and dark theme, and a layout down to phone width. Auth is the same as for the [`kirby-csms` UI](api.md#web-ui): without a token the API only accepts requests from loopback, and the page's own requests (same origin) are accepted; with `--api-token` the page asks for the token, checks it before it closes the dialog (a wrong token is reported there) and keeps it for the browser tab. Release binaries include the UI; a build from source includes it after `trunk build --release` in `crates/kirby-ocpp-web` ([development.md](development.md#web-ui)), otherwise `/` shows how to build it.

## Related pages

- [api.md](api.md): the `kirby-csms` API, with the shared contract, auth and event stream rules in full
- [scenarios.md](scenarios.md#actions): every step and its keys
- [configuration.md](configuration.md#api): the `--api-*` flags and the `[api]` table; [`kirby-ocpp ctl`](configuration.md#kirby-ocpp-ctl): its options, commands and exit codes
- [emulator.md](emulator.md): the emulator itself
