# Emulator HTTP API

Control a running `kirby-ocpp` from a browser, a shell script, a CI job, another program or an LLM client: list stations, read their live state, run any scenario step and follow events. The API is JSON over plain HTTP or HTTPS and is off by default.

Contents: [Start](#start) · [Web UI](#web-ui) · [Command-line client](#command-line-client) · [MCP server](#mcp-server) · [Contract and auth](#contract-and-auth) · [Endpoints](#endpoints) · [Steps](#steps) · [Step catalog](#step-catalog) · [Log and events](#log-and-events) · [Errors](#errors) · [Related pages](#related-pages)

## Start

Start a station with the API (`--api-listen`) or with the API and the web UI (`--web`):

```text
$ kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --api-listen 127.0.0.1:9200
api listening on http://127.0.0.1:9200
```

Then drive it over HTTP:

```sh
curl -s http://127.0.0.1:9200/v1/stations
curl -s -X POST http://127.0.0.1:9200/v1/stations/CP-1/steps -d '{"action":"plug","connector":1}'
curl -s -X POST http://127.0.0.1:9200/v1/stations/CP-1/steps -d '{"action":"authorize","id_tag":"TAG1"}'
curl -N http://127.0.0.1:9200/v1/events?station=CP-1
```

| Client | Use it for |
| --- | --- |
| [Web UI](#web-ui) (`--web`) | Clicking through one station or a fleet in a browser |
| [`kirby-ocpp ctl`](#command-line-client) | Shell scripts and CI jobs: the exit code tells a refused step from a failed one |
| [`kirby-ocpp ctl mcp`](#mcp-server) | LLM clients, over the Model Context Protocol |
| [HTTP](#endpoints) | Any other program |

- The API runs beside the terminal UI, in headless mode and in a fleet (`--count`), and stops with the station.
- With `--json` the start line is the event `{"type":"api_listening","url":"http://127.0.0.1:9200"}`.
- Port `0` picks a free port.
- `run`, `replay`, `suite`, `check` and `state` refuse the API flags, `--web` included (exit 2).
- Flags and the `[api]` table: [configuration.md](configuration.md#api).

## Web UI

`--web` (env `OCPP_WEB`, key `web` in `[api]`) serves a browser UI on the API listener: on `127.0.0.1:9200` without `--api-listen`, on the `--api-listen` address otherwise.

```text
$ kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --web
api listening on http://127.0.0.1:9200
web UI on http://127.0.0.1:9200/
```

With `--json` the second line is the event `{"type":"web_ui","url":"http://127.0.0.1:9200/"}`. The page uses only the [endpoints](#endpoints) of the API.

| Part | What it shows and does |
| --- | --- |
| Stations | One station opens directly. A fleet (`--count`) is a list of compact cards, with the status of every connector or EVSE in the tooltip. A card names only what deviates from a connected, registered, idle station: offline, registration, faulted units, units in use by status, unavailable units, running transactions; only a fault is red. The CSMS URL is named once when every station shares it. Toggles show the stations that need attention, are offline, are in use or are idle, each with its count; from 9 stations on, a filter narrows the list by id, protocol or connection |
| Station header | Connection and registration, the CSMS URL, and one-click actions: Connect or Disconnect (one button that follows the connection), Reconnect, Boot and Heartbeat |
| Connector or EVSE cards | See below |
| Station details | Under the cards of a 2.x station, only for what it reports: the network profiles once the CSMS wrote one (slot in use, priority, URL, security profile and identity of each slot; never a password), the installed certificates with the pending certificate requests and the security events waiting for the CSMS, the DER controls with the alarm in force, the open event streams, the payments (open card payments, web payments, settlements waiting, the last receipt URL) and the battery swap state (batteries in the slots, the swap in progress). A 1.6 station, and a 2.x station without any of these, shows no such section |
| Step runner | Every step of the station's protocol ([1.6](scenarios.md#actions), [2.x](scenarios.md#ocpp-201-scenarios)) from a form or as raw JSON. The search box filters the list; the arrow keys pick a step and Enter moves to its form (on narrow screens one select replaces the list). A new form selects an EVSE that fits the action. For example, a transaction limit needs an active transaction. Live updates preserve your edits. The report of each step (status, message, duration, failure evidence, what a passed step answered, such as the URL of `web_payment_url`) shows beside the form, newest first; `Details` shows the step as sent and the whole API answer. `expect_call`, `expect_reply`, `manual_action`, `set_time` and `repeat` are not offered: they need a scenario |
| Log | See frames received from the CSMS (`In`) or sent to it (`Out`), log lines and notes. Filter by text, kind or direction. Pause the list, open a CALL beside its answer or copy the payload. On OCPP 2.1, SEND has no answer. CALLRESULTERROR links to the rejected result. The page resumes at the last event ID after a disconnect. If events are missing, it reloads the [log](#log-and-events). |
| State | The `state` object as a folding tree, with a copy button |

The same frame is `Out` in the sender's log and `In` in the receiver's log. If a result is missing, check the [recording](emulator.md#recording-and-replay) saved with `--record FILE` or the file you chose with `--log-file` for an earlier result with the same message ID in the other direction. Once an event leaves the log, you can only recover it from a saved copy.

Connector or EVSE cards:

- **Top:** status and cable. While a transaction runs, its id and token, its charging state when the status does not say it (a 2.x EVSE is `Occupied`), the energy and the battery lead the card, and Stop transaction is the emphasized action. Without the EV battery model (`--ev-battery-wh`) the energy rises only with meter samples, and the card says so.
- **Line of facts:** meter (while it differs from the transaction energy), offered power (2.x) or error code (1.6) and reservation. When the station reports them it adds the operation mode of the transaction (2.1), the exported energy, the answer to the EV's ISO 15118 charging needs, the battery in a battery swap slot, a card payment (PSP reference and reserved amount) and a web payment hold. The QR code URL of a web payment has a line of its own with a copy button.
- **Power:** a 2.x transaction shows its power while it draws or gives back energy (a 2.1 transaction always, with its operation mode); negative, with `Discharging to the grid`, while a V2X EV gives energy back.
- **Quick actions,** grouped by task: Plug in or Unplug (one button that follows the cable), a token with Present token, Stop transaction, Meter sample with the energy to add, and under "Status and faults" a status, a fault and Clear fault.
- On OCPP 2.x, **Refuse power** and **Accept power** change the EV's readiness. With `--detachable-cable`, the card shows the socket state and offers **Insert loose plug** or **Remove cable** as appropriate.
- On 2.x, the card shows the token waiting for an EV, the connection deadline if set and the remote start ID if the CSMS started the session. With `AuthCtrlr.MasterPassGroupId` configured and a transaction running, choose how to present the token. **Present token** stops all transactions if the CSMS recognizes a master pass. **Use as master pass** gives you 60 seconds to select one transaction, **Stop all** or **Cancel**.
- On 2.1, **Power on** restarts the simulated station after a `power_off` step. A disconnected station that still has power can reconnect without a restart. The EVSE card shows the limits in force, the limit reached, cost and tariff when available.
- Each action runs a scenario step. While it runs, the other actions on that station are disabled. Hover over a disabled button to see why. The result of each action shows in a dismissible toast unless the Results list is on screen; a passed one goes away by itself.

Light and dark theme, and a layout down to phone width.

**Auth** is the same as for the [`kirby-csms` web UI](api.md#web-ui). Without a token the API accepts requests from loopback only, and the page's own same-origin requests are accepted. With `--api-token` the page asks for the token, checks it before it closes the dialog (a wrong token is reported there) and keeps it for the browser tab.

**Build.** Release binaries include the UI. A build from source includes it after `trunk build --release` in `crates/kirby-ocpp-web` ([development.md](development.md#web-ui)); otherwise `/` shows how to build it.

## Command-line client

`kirby-ocpp ctl` calls the API from a shell script or a CI job. It sends the requests of the [OpenAPI document](kirby-ocpp-openapi.json), prints the JSON the API returns and reports the result in its exit code. It starts no station; the station flags, the `OCPP_*` variables and the configuration file do not apply. `ctl` must be the first argument. Every flag, environment variable and exit code: [configuration.md](configuration.md#kirby-ocpp-ctl).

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

Commands: `health`, `index`, `stations`, `station`, `step`, `log`, `steps`, `events` and `mcp` (the [MCP server](#mcp-server)). Each other command is one request of the [endpoint table](#endpoints).

| Exit code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | The API answered with an error status (`404` `unknown_station`, `409` `station_busy`, `400` `unsupported_step`, ...); the error body is on stderr |
| 2 | Usage error |
| 3 | The API could not be reached, or its answer is unusable |
| 4 | The step ran but did not pass (`"ok":false`); the report is on stdout |

A script can tell a refused step (1) from a failed one (4) from a missing emulator (3).

- **The step** is one JSON object, as the argument or from `--step-file` (`-` reads stdin). The argument is visible in `ps`; use the file for a step that holds a secret. Without `--timeout-ms` the API's 30 s apply, and the request may take that long plus 10 s whatever `--timeout` says.
- **The log.** `log CP-1 --limit 20` prints the 20 newest entries, oldest first; `--since ID` prints the entries after an id instead ([commands](configuration.md#kirby-ocpp-ctl-commands)).
- **Events.** `events --type frame --type log` leaves out `state_changed`; a `resync` or `note` (events were missed) is still printed. `events` resumes with `Last-Event-ID` after a lost connection; pass `latest` of `log` as `--last-event-id` to start from now.
- **Token, TLS and output** work as for [`kirby-csms ctl`](api.md#command-line-client): the token comes from `KIRBY_OCPP_API_TOKEN` or a token file and is never printed; `--ca-file` and `--client-cert`/`--client-key` reach an API with a private CA or mutual TLS; text from stations and the CSMS is escaped so it cannot drive a terminal.

## MCP server

`kirby-ocpp ctl mcp` lets an LLM client drive a running emulator. It serves the API as [Model Context Protocol](https://modelcontextprotocol.io) tools over stdin/stdout: JSON-RPC, protocol versions `2025-06-18` and `2024-11-05`, no batches. It takes the connection options of `ctl` (`--url`, the token variables or `--token-file`, `--ca-file`, the client certificate, `--timeout`). Register it as a stdio server:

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
- **Events without gaps.** `wait_for_event` answers `{"id","event","data","gap"}` or `{"timed_out":true}`. With `since` (an event id: `latest` or `next_cursor` of `get_log`, or the `id` of an earlier wait) it also matches events that arrived after that id, so nothing is missed between two calls; `gap` is `true` when the ring no longer held the events after `since`.
- **Frame filters.** `kind` is `call` for message type 2 and SEND (6), `result` for 3, `error` for 4 and 5; `direction` `in` is a message from the CSMS. `action`, `direction` and `kind` alone imply `types: ["frame"]`; with `types` that leave out `frame` they are an error.
- **Untrusted text.** Frames carry text that the CSMS chose, and the server's instructions tell the model to treat it as data. Keep that in mind when the CSMS under test is not your own.
- **Lifecycle.** stdout carries only protocol messages. The token never appears in any output except in request ids, which are echoed unchanged. End of input ends pending waits; the server answers the running reads, finishes the running and queued steps and exits with code 0.

## Contract and auth

The API follows the rules of the `kirby-csms` API, with the same implementation underneath:

- **Contract.** The `/v1` prefix and `api_version` 1; additive changes keep `/v1`. Error bodies are `{"error":{"code","message"}}`, and only the `code` is stable. A field that exists in a shape is always present (`null` when unknown). `OPTIONS`, `405` and `Allow` behave the same way. See [api.md](api.md#contract).
- **Auth.** Without a token the API listens on loopback only and refuses browsers. With `--api-token` or `--api-token-file` every request needs `Authorization: Bearer TOKEN`. A non-loopback `--api-listen` needs both a token and `--api-tls-cert`/`--api-tls-key`; `--api-tls-client-ca` adds mutual TLS. See [api.md](api.md#auth-model) and [api.md](api.md#tls).
- **Machine-readable description.** The [OpenAPI document](kirby-ocpp-openapi.json) lists every route and shape. It ships in release archives as `kirby-ocpp-openapi.json`, and a test ties it to the route table.
- **Secrets** (`AuthorizationKey`, secret device-model values, URL passwords) are redacted in every answer and event, also with `--show-secrets`.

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

A station object has these keys:

| Key | Value |
| --- | --- |
| `id` | Station id |
| `protocol` | `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1` |
| `connected` | Whether the WebSocket connection is open |
| `registration` | `Accepted`, `Pending` or `Rejected` from the last BootNotification answer, `null` before the first one |
| `url` | CSMS URL, password removed |
| `evse_count` | Connectors (1.6) or EVSEs (2.x) |
| `active_transactions` | Running transactions |

`state` in `GET /v1/stations/{id}` is the full live snapshot (connectors or EVSEs, transactions, configuration or device-model variables, ...). It follows the station's model and protocol, so the golden-shape rule does not cover it.

On OCPP 2.x each EVSE has an `ev_ready` boolean. Its connector reports `ev_connected` for the EV end and `socket_cable` for the station end. The latter is `null` for an attached cable or one of `empty`, `unlocked`, `locked`, `loose` and `lock_failed` for a socket. A plug in the socket can keep the connector occupied after the EV disconnects.

`pending_authorization` is `null` or an object with `id_token`, nullable `remote_start_id` and nullable `expires_at`. The deadline applies while the station waits for the EV to connect. `last_transaction` is `null` or an object with `transaction_id`, nullable `total_cost` and nullable `cost_currency`. The station keeps this result in memory until the next transaction on that EVSE. A running estimate never counts as a final price.

## Steps

`POST /v1/stations/{id}/steps` takes one scenario step ([1.6 actions](scenarios.md#actions), [2.x actions](scenarios.md#ocpp-201-scenarios)) as a JSON object. The keys are those of a TOML step in the station's protocol, and the same parser checks it:

```sh
curl -s -X POST localhost:9200/v1/stations/CP-1/steps -d '{"action":"plug","connector":1}'
curl -s -X POST localhost:9200/v1/stations/CP-1/steps -d '{"action":"send_raw","call":"Heartbeat","payload":{}}'
curl -s -X POST 'localhost:9200/v1/stations/CP-1/steps?timeout_ms=60000' -d '{"action":"wait_for","condition":{"kind":"tx_active","connector":1},"timeout_ms":50000}'
```

The step runs on the live station: its connection, transactions and state stay as they are, as if the next step of a scenario ran.

**Answer.** `200` with `{"ok":<bool>,"step":{...},"command":...,"answer":...}`:

| Key | Value |
| --- | --- |
| `ok` | `true` when the step passed. A step that fails on the protocol level (a rejected token, a CALLERROR, an expectation that does not hold) is still `200`, with `ok:false` |
| `step` | The step entry of a [run report](scenarios.md#reports): name, action, status, duration, message and failure evidence |
| `command` | What became of the station command the step sent: `"started"` when the station ran it (also when the step failed, or timed out after the command went out); `"withdrawn"` when the step ended before the command's turn came, so the station never ran it; `null` for steps that send no command (`sleep`, `wait_for`, or a step refused before it sent anything) |
| `answer` | What a passed step answered, the value a [`capture`](scenarios.md) reads: `{"url"}` of `web_payment_url`, `{"status","transaction_id","evse"}` of the token steps, `psp_ref` and `transaction_id` of `pay_by_card`, `request_id` of `battery_swap`, the stream `id` of `open_event_stream`, the CALLRESULT payload of `send_raw` and `data_transfer`. `null` for a step without an answer (`plug`, `sleep`, `wait_for`, ...) and for a failed step |

**Timeout.** `timeout_ms` (1 to 86400000, default 30000) bounds the whole step. A step still running then fails with `step timed out after N ms`, followed by what happened to its command:

- `; the command was withdrawn before it was sent` (`command:"withdrawn"`). A command whose answer waits on a CALL (`heartbeat`, `authorize`, `start_tx`, `send_raw`, ...) runs only when no other CALL is queued or waiting for an answer. Until then it can be withdrawn: no state change, no CALL, nothing recorded.
- `; the command was already sent and still runs, its answer applies` (`command:"started"`). Read the station or the log before you retry.

A client that closes its connection before the answer ends the step the same way: a command still waiting for its turn is withdrawn.

**Rules.**

- One step runs at a time per station; a second request meanwhile gets `409` `station_busy`. Different stations of a fleet run steps in parallel.
- Steps that only make sense inside a scenario get `400` `unsupported_step`: `expect_call`, `expect_reply`, `manual_action`, `set_time`, `check_subprotocol` and `repeat`.
- `reply` passes as soon as the reply is armed, and the reply stays armed until it has answered `times` CSMS CALLs. A scenario with `reply` steps that ends in the terminal UI disarms it too. `must_fire` needs a scenario (`400`).
- `${...}` variables are not available (`400`); put the value into the step.

## Step catalog

`GET /v1/steps?protocol=P` lists the steps of one protocol that `POST /v1/stations/{id}/steps` accepts, in menu order, with the keys of each and a minimal valid step. `protocol` is required, given once, and takes `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`; no other parameter is accepted. A missing, repeated or unknown value is `400` `bad_request`. `expect_call`, `expect_reply` and `repeat` are not listed (they need a scenario).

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

Every key is always present. New step keys and field types may be added within `/v1`. The keys and their rules are those of the [scenario reference](scenarios.md#actions); the catalog is a guide, and the step parser has the last word.

## Log and events

Every event of every station goes into one memory ring (1024 events, 8 MiB of text). Each entry has an id and holds the object that `--json` prints for the event, plus `station`: `frame` (with `payload`: of a CALL, a CALLRESULT or an OCPP 2.1 SEND), `log`, `state_changed` (with `ts`, the time it was recorded), and `note` when events were dropped.

`GET /v1/stations/{id}/log?limit=&since=` reads the ring for one station:

```json
{"station":"CP-1","entries":[{"id":"1794161964006231","event":"frame","data":{...}}],"next_cursor":"1794161964006231","gap":false,"latest":"1794161964006240"}
```

| Parameter or key | Meaning |
| --- | --- |
| `limit` | 1 to 1000, default 100 |
| `since` | An event id. The answer holds the entries after it; without `since` it starts at the oldest entry still held |
| `next_cursor` | The id of the last entry (`null` for an empty page); pass it as the next `since` |
| `gap` | `true` when entries after `since` were already dropped from the ring |
| `latest` | The id of the station's newest entry still held; when the ring holds none of the station (a quiet station in a busy fleet), the newest event id of the API. Never `null`. Pass it as `since`, or as `Last-Event-ID` of the event stream, to see only what happens from now on without paging through the ring |

`GET /v1/events` streams the same entries as Server-Sent Events and behaves like the stream of `kirby-csms`: `id:` lines, resume with `Last-Event-ID` or `last_event_id`, `resync` and `note` events, keep-alives, at most 16 streams and a maximum age of 1 hour. See [api.md](api.md#event-stream).

## Errors

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Body that is not a JSON object, an invalid step (the scenario parser's message), JSON `null` in a step, `${...}`, `must_fire` on `reply`, a bad `timeout_ms`, `limit` or `since`, a missing or unknown `protocol` of `/v1/steps`, an unknown or repeated query parameter |
| 400 | `unsupported_step` | `expect_call`, `expect_reply`, `manual_action`, `set_time`, `check_subprotocol`, `repeat` |
| 401 | `unauthorized` | Token set and missing or wrong |
| 403 | `forbidden` | Browser request or non-loopback `Host` without a token |
| 404 | `unknown_station` | No station with this id |
| 404 | `not_found` | Unknown route |
| 409 | `station_busy` | Another step runs on this station |
| 503 | `too_many_streams` | Already 16 event streams open |

The request limits, the shared rules on bodies, heads and connections, and the answers produced before routing are those of [api.md](api.md#errors-and-limits).

## Related pages

- [api.md](api.md): the `kirby-csms` API, with the shared contract, auth and event stream rules in full
- [scenarios.md](scenarios.md#actions): every step and its keys
- [configuration.md](configuration.md#api): the `--api-*` flags and the `[api]` table; [`kirby-ocpp ctl`](configuration.md#kirby-ocpp-ctl): its options, commands and exit codes
- [emulator.md](emulator.md): the emulator itself
